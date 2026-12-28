//! Page, runtime and input operations on one Firefox tab.

use super::protocol_error;
use super::remote_value;
use crate::backend::error::BackendError;
use crate::handler::cdp_domains::input::click_element::ClickOptions;
use crate::handler::cdp_domains::input::drag::DRAG_STEP_PAUSE;
use crate::handler::cdp_domains::input::fill_input::inserted_as_text;
use crate::handler::cdp_domains::input::keys;
use crate::handler::cdp_domains::page::navigate::HistoryStep;
use crate::handler::cdp_domains::page::wait_for::CheckError;
use crate::handler::evaluation::{self, Evaluation, Reading};
use crate::handler::interruption::{Blockable, Interruption};
use crate::handler::navigation::{LOAD_TIMEOUT, NOT_LOADED_NOTE, NavigationOutcome, load_before};
use crate::handler::page_wait;
use bidi_browser_lite::bidi_lite::error::codes;
use bidi_browser_lite::{BidiError, ReadinessState, Tab};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::Instant;

/// Sends a command on the tab's session, mapping errors. A prompt the page
/// opens meanwhile fails the command at once (see [`unless_prompt`]).
pub(crate) async fn command(tab: &Tab, method: &str, params: Value) -> Result<Value, BackendError> {
    let send = tab.send_raw_command(method, params);
    let reply = if method == "browsingContext.handleUserPrompt" {
        send.await
    } else {
        unless_prompt(tab, method, send).await?
    };
    reply
        .map(|reply| reply.result.unwrap_or(Value::Null))
        .map_err(|e| protocol_error(method, &e))
}

/// Runs `command` unless the tab opens a JavaScript dialog first: the
/// command that opened it (an `alert()` in a script, a click) would only
/// answer once it is closed, so it fails at once quoting the dialog.
pub(crate) async fn unless_prompt<T>(
    tab: &Tab,
    method: &str,
    command: impl std::future::Future<Output = T>,
) -> Result<T, BackendError> {
    race_prompt(tab, command)
        .await
        .map_err(|dialog| BackendError::InvalidArgument(dialog.during(method)))
}

/// Runs `command` unless the tab opens a JavaScript dialog first: then the
/// dialog, for input actions whose effect happened anyway. A dialog one of
/// the tab's frames opens counts too: Firefox names that frame's context
/// in the event, not the tab's, and the command waited for its timeout
/// (#250).
async fn race_prompt<T>(
    tab: &Tab,
    command: impl std::future::Future<Output = T>,
) -> Result<T, Interruption> {
    let opened = |event: &bidi_browser_lite::BidiResult<bidi_browser_lite::WsResponse>| match event
    {
        Ok(event) if event.method.as_deref() == Some("browsingContext.userPromptOpened") => {
            event.params.clone()
        }
        _ => None,
    };
    let mut events = tab.client().on_module("browsingContext");
    let mut command = std::pin::pin!(command);
    loop {
        let raced = crate::handler::dialogs::unless_blocked(&mut command, &mut events, opened);
        let params = match raced.await {
            Ok(out) => return Ok(out),
            Err(params) => params,
        };
        if opens_in(tab, &params).await {
            let dialog = crate::handler::dialogs::OpenDialog::from_firefox(&params);
            return Err(Interruption::Dialog(dialog));
        }
    }
}

/// Whether the dialog `params` announce opened in `tab` or in one of its
/// frames (another tab's goes on without it).
async fn opens_in(tab: &Tab, params: &Value) -> bool {
    let Some(context) = params.get("context").and_then(Value::as_str) else {
        return false;
    };
    if context == tab.context_id() {
        return true;
    }
    // Sent as is: `command` races a prompt itself.
    let tree = json!({"root": tab.context_id()});
    let tree = tab.send_raw_command("browsingContext.getTree", tree).await;
    tree.ok()
        .and_then(|reply| reply.result)
        .is_some_and(|tree| lists_context(&tree, context))
}

/// Whether a `browsingContext.getTree` result lists `context`, at any depth.
fn lists_context(tree: &Value, context: &str) -> bool {
    tree.get("context").and_then(Value::as_str) == Some(context)
        || ["contexts", "children"]
            .iter()
            .filter_map(|key| tree.get(key).and_then(Value::as_array))
            .flatten()
            .any(|child| lists_context(child, context))
}

/// `browsingContext.navigate` waiting for `load` (spike H2). A network
/// error is a navigation error with Firefox's code (`NS_ERROR_UNKNOWN_HOST`).
/// With `local` (the server runs with `--local`), a navigation that ends,
/// after redirects, on an address that is not local fails and the tab is
/// sent back to about:blank ([`crate::handler::navigation::LEFT_LOCAL`]).
pub(crate) async fn navigate(
    tab: &Tab,
    url: &str,
    local: bool,
) -> Result<NavigationOutcome, BackendError> {
    let loaded = load(tab, url).await;
    stay_local_after(tab, local, loaded).await
}

/// `navigated`, the outcome of a navigation (a URL, a history move, a
/// reload), once [`stay_local`] checked where the tab ended, also when it
/// failed: a page that is not local opening a prompt while loading (a
/// redirect's target) failed it quoting the prompt, and `handle_dialog`
/// then let the page load (#117). Then the prompt is dismissed and the tab
/// sent back to about:blank, and the error is the `--local` one.
pub(crate) async fn stay_local_after(
    tab: &Tab,
    local: bool,
    navigated: Result<NavigationOutcome, BackendError>,
) -> Result<NavigationOutcome, BackendError> {
    let landed = match &navigated {
        Ok(outcome) => outcome.url.clone(),
        Err(_) if local => landed(tab).await,
        Err(_) => return navigated,
    };
    if navigated.is_err() && crate::handler::navigation::left_local(local, &landed) {
        dismiss_prompt(tab).await;
    }
    stay_local(tab, local, &landed).await?;
    navigated
}

/// With `local` (the server runs with `--local`), fails when the tab ended
/// on `landed`, an address that is not local, after sending it back to
/// about:blank and waiting for it, so the next tool never reads the page
/// ([`crate::handler::navigation::LEFT_LOCAL`]).
pub(crate) async fn stay_local(tab: &Tab, local: bool, landed: &str) -> Result<(), BackendError> {
    if !crate::handler::navigation::left_local(local, landed) {
        return Ok(());
    }
    let blanked = blank(tab).await;
    Err(crate::handler::navigation::left_local_error(
        landed, blanked,
    ))
}

/// Dismisses the dialog `tab` shows. Best effort: there may be none.
pub(crate) async fn dismiss_prompt(tab: &Tab) {
    let dismiss = json!({"context": tab.context_id(), "accept": false});
    let _ = command(tab, "browsingContext.handleUserPrompt", dismiss).await;
}

/// Sends `tab` to about:blank and waits for it; whether it got there.
pub(crate) async fn blank(tab: &Tab) -> bool {
    tab.navigate("about:blank", ReadinessState::Complete)
        .await
        .is_ok()
}

/// The URL `tab` shows now (where a navigation that did not finish left
/// it), from the browsing context tree: no script runs in the page.
pub(crate) async fn landed(tab: &Tab) -> String {
    settled(tab, json!({}), "").await.url
}

/// [`navigate`] without the `--local` check.
async fn load(tab: &Tab, url: &str) -> Result<NavigationOutcome, BackendError> {
    let method = "browsingContext.navigate";
    let wait = tab.navigate(url, ReadinessState::Complete);
    let Some(reply) = outlasting_timeout(tab, method, wait).await? else {
        return Ok(not_loaded(tab, url).await);
    };
    let reply = reply.map_err(|e| navigation_error(method, url, &e))?;
    Ok(settled(tab, reply.result.unwrap_or_else(|| json!({})), url).await)
}

/// Runs a navigation command waiting for `load` (failing at once on a
/// dialog). When it outlasts the BiDi command timeout the navigation goes
/// on: `None` once `load` did not come within [`LOAD_TIMEOUT`] of the start,
/// else the command's reply (an empty success when `load` came late).
async fn outlasting_timeout(
    tab: &Tab,
    method: &str,
    command: impl std::future::Future<Output = Result<bidi_browser_lite::WsResponse, BidiError>>,
) -> Result<Option<Result<bidi_browser_lite::WsResponse, BidiError>>, BackendError> {
    // Subscribed first: `load` may come right after the timeout.
    let mut events = tab.on_module("browsingContext");
    let deadline = tokio::time::Instant::now() + LOAD_TIMEOUT;
    match unless_prompt(tab, method, command).await? {
        Err(BidiError::Timeout { .. }) => {
            let is_load = |event: &bidi_browser_lite::BidiResult<bidi_browser_lite::WsResponse>| {
                event
                    .as_ref()
                    .is_ok_and(|e| e.method.as_deref() == Some("browsingContext.load"))
            };
            let loaded = load_before(&mut events, deadline, is_load).await;
            Ok(loaded.then(|| Ok(bidi_browser_lite::WsResponse::default())))
        }
        other => Ok(Some(other)),
    }
}

/// The outcome of a navigation that did not fire `load` in time.
async fn not_loaded(tab: &Tab, requested: &str) -> NavigationOutcome {
    let mut outcome = settled(tab, json!({}), requested).await;
    outcome.notes.push(NOT_LOADED_NOTE.to_string());
    outcome
}

/// `browsingContext.traverseHistory` one entry `step`, then waits (within
/// [`LOAD_TIMEOUT`]) for the document to finish loading: Firefox answers
/// once the entry is committed, before `load`, and a page restored from
/// the back-forward cache fires none.
pub(crate) async fn traverse(
    tab: &Tab,
    step: HistoryStep,
) -> Result<NavigationOutcome, BackendError> {
    let deadline = tokio::time::Instant::now() + LOAD_TIMEOUT;
    // Subscribed first: Firefox answers once the entry is committed.
    let mut events = tab.on_module("browsingContext");
    let mut requests = tab.on_module("network");
    let method = "browsingContext.traverseHistory";
    let params = json!({"context": tab.context_id(), "delta": step.delta()});
    unless_prompt(tab, method, tab.send_raw_command(method, params))
        .await?
        .map_err(|e| match e {
            BidiError::ProtocolError { error, .. } if error == "no such history entry" => {
                BackendError::InvalidArgument(step.missing())
            }
            other => protocol_error(method, &other),
        })?;
    if let Some(failed) = document_failed(&mut requests).await {
        return Err(failed);
    }
    let read = async || evaluate(tab, crate::util::js::LOADED).await.ok();
    let loaded = page_wait::holds_before(deadline, read).await;
    // Its id names the document's request, whose status the reply gives (#253).
    let browser = match navigation_seen(&mut events).await {
        Some(navigation) => json!({"navigation": navigation}),
        None => json!({}),
    };
    let mut outcome = settled(tab, browser, "").await;
    if !loaded {
        outcome.notes.push(NOT_LOADED_NOTE.to_string());
    }
    Ok(outcome)
}

/// The failure of a navigation's document request among the `network`
/// events `events` already received (Firefox sends `network.fetchError`
/// before it commits its error page, and answers the move after that): a
/// move onto the entry of a navigation whose server does not answer
/// committed the error page, whose `load` the move then waited 10 s for,
/// and said "Went forward" (measured on Firefox 162).
async fn document_failed(
    events: &mut (
             impl tokio_stream::Stream<
        Item = bidi_browser_lite::BidiResult<bidi_browser_lite::WsResponse>,
    > + Unpin
         ),
) -> Option<BackendError> {
    use tokio_stream::StreamExt;
    let mut failed = None;
    while let Ok(Some(event)) = tokio::time::timeout(std::time::Duration::ZERO, events.next()).await
    {
        let Ok(event) = event else { continue };
        let Some(params) = event
            .params
            .filter(|_| event.method.as_deref() == Some("network.fetchError"))
        else {
            continue;
        };
        if params.get("navigation").is_some_and(Value::is_string) {
            failed = Some(BackendError::Navigation {
                reason: params["errorText"]
                    .as_str()
                    .unwrap_or("network error")
                    .to_string(),
                url: params["request"]["url"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
            });
        }
    }
    failed
}

/// The id of the last navigation `events` (the tab's `browsingContext`
/// events) already announced, by the time the move loaded: `None` for an
/// entry of the same document (`pushState`, a fragment), which starts none.
async fn navigation_seen(
    events: &mut (
             impl tokio_stream::Stream<
        Item = bidi_browser_lite::BidiResult<bidi_browser_lite::WsResponse>,
    > + Unpin
         ),
) -> Option<String> {
    use tokio_stream::StreamExt;
    let mut seen = None;
    // Only what came already: a later navigation is not this move's.
    while let Ok(Some(event)) = tokio::time::timeout(std::time::Duration::ZERO, events.next()).await
    {
        let Ok(event) = event else { continue };
        let started = matches!(
            event.method.as_deref(),
            Some("browsingContext.navigationStarted" | "browsingContext.navigationCommitted")
        );
        if let (true, Some(params)) = (started, event.params.as_ref())
            && let Some(navigation) = params.get("navigation").and_then(Value::as_str)
        {
            seen = Some(navigation.to_string());
        }
    }
    seen
}

/// The HTTP status of the document the tab shows at `url`, as its
/// navigation timing entry gives it: for a history move within the same
/// document, whose request was logged under a navigation id the move does
/// not name. `None` for a URL that is not http(s), or a page that tells
/// none.
pub(crate) async fn document_status(tab: &Tab, url: &str) -> Option<i64> {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return None;
    }
    let status = evaluate(tab, crate::util::js::DOCUMENT_STATUS).await.ok()?;
    status.as_i64().filter(|status| *status > 0)
}

/// How long to wait before retrying a reload Firefox aborted with
/// `NS_BINDING_ABORTED` (a page still settling after `load`).
const ABORTED_RETRY: std::time::Duration = std::time::Duration::from_millis(50);

/// `browsingContext.reload` waiting for `load`. Firefox aborts the command
/// with `NS_BINDING_ABORTED` when a page is still mounting frames right
/// after `load` (as MDN does); retry that once, briefly.
pub(crate) async fn reload(tab: &Tab) -> Result<NavigationOutcome, BackendError> {
    let method = "browsingContext.reload";
    let aborted = |error: &BackendError| matches!(error, BackendError::Navigation { reason, .. } if reason.contains("NS_BINDING_ABORTED"));
    let once = || async {
        let Some(reply) =
            outlasting_timeout(tab, method, tab.reload(ReadinessState::Complete)).await?
        else {
            return Ok(None);
        };
        match reply {
            Ok(reply) => Ok::<_, BackendError>(Some(reply)),
            Err(e) => Err(with_tab_url(tab, navigation_error(method, "", &e)).await),
        }
    };
    let reply = match once().await {
        Ok(Some(reply)) => reply,
        Ok(None) => return Ok(not_loaded(tab, "").await),
        Err(error) if aborted(&error) => {
            tokio::time::sleep(ABORTED_RETRY).await;
            match once().await {
                Ok(Some(reply)) => reply,
                Ok(None) => return Ok(not_loaded(tab, "").await),
                Err(error) => return Err(error),
            }
        }
        Err(error) => return Err(error),
    };
    let browser = reply.result.unwrap_or_else(|| json!({}));
    let requested = browser
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    Ok(settled(tab, browser, &requested).await)
}

/// `failure` naming the URL of `tab` when it names none: a reload's
/// command gives no URL (it failed with "()", measured on Firefox 162).
async fn with_tab_url(tab: &Tab, failure: BackendError) -> BackendError {
    match failure {
        BackendError::Navigation { reason, url } if url.is_empty() => BackendError::Navigation {
            reason,
            url: url_now(tab).await.unwrap_or_default(),
        },
        other => other,
    }
}

/// A failed navigation: Firefox reports network errors as `unknown error`
/// with `Error: <code>` (captured from Firefox 157); anything else stays a
/// protocol error.
fn navigation_error(method: &str, url: &str, error: &BidiError) -> BackendError {
    match error {
        BidiError::ProtocolError { error, message, .. } if error == "unknown error" => {
            BackendError::Navigation {
                reason: message.trim_start_matches("Error: ").to_string(),
                url: url.to_string(),
            }
        }
        // about:config, chrome:// and the like (ISSUE-103).
        BidiError::ProtocolError { error, message, .. }
            if error == codes::UNSUPPORTED_OPERATION =>
        {
            BackendError::Navigation {
                reason: format!("Firefox does not let automation open it ({message})"),
                url: url.to_string(),
            }
        }
        other => protocol_error(method, other),
    }
}

/// The outcome of a finished navigation: the committed URL of the tab
/// (after redirects; BiDi's reply carries the requested one) and the BiDi
/// ids of the reply.
async fn settled(tab: &Tab, browser: Value, requested: &str) -> NavigationOutcome {
    let url = url_now(tab).await.unwrap_or_else(|| requested.to_string());
    NavigationOutcome {
        url,
        browser,
        notes: Vec::new(),
        status: None,
    }
}

/// The URL of the document `tab` shows (`browsingContext.getTree`), if
/// Firefox tells it.
pub(crate) async fn url_now(tab: &Tab) -> Option<String> {
    let params = json!({"root": tab.context_id(), "maxDepth": 0});
    let tree = command(tab, "browsingContext.getTree", params).await.ok()?;
    let url = tree.pointer("/contexts/0/url")?.as_str()?;
    Some(url.to_string())
}

/// How often [`moved_from`] reads the tab's URL.
const MOVE_POLL: std::time::Duration = std::time::Duration::from_millis(100);

/// How long the tab must show about:blank for [`moved_from`] to take it as
/// where it went: Firefox shows it for a moment while a navigation to
/// another site changes the tab's process, before it commits (a poll met it
/// in half the tries, Firefox 162).
const BLANK_HOLD: std::time::Duration = std::time::Duration::from_secs(2);

/// The URL `tab` shows once it is another than `before`: pending for ever
/// while it is not (or without a `before` to compare with). A history move
/// a `beforeunload` held commits without `navigationCommitted` once the
/// dialog is accepted (#293). about:blank counts once it lasts
/// ([`BLANK_HOLD`]): it was taken for the page a slow redirect reached, and
/// with `--local` that page then went unchecked (#360).
pub(crate) async fn moved_from(tab: &Tab, before: Option<&str>) -> String {
    let Some(before) = before else {
        return std::future::pending().await;
    };
    let mut blank_since = None;
    loop {
        tokio::time::sleep(MOVE_POLL).await;
        let Some(url) = url_now(tab).await.filter(|url| url != before) else {
            blank_since = None;
            continue;
        };
        let held = |since: Instant| since.elapsed() >= BLANK_HOLD;
        if url != "about:blank" || held(*blank_since.get_or_insert_with(Instant::now)) {
            return url;
        }
    }
}

/// `script.evaluate`'s params for `expression` in the tab.
fn evaluate_params(tab: &Tab, expression: &str, ownership: &str) -> Value {
    json!({
        "expression": expression,
        "target": tab.script_target(),
        "awaitPromise": true,
        "resultOwnership": ownership,
    })
}

/// Raw `script.evaluate` reply (`type` success or exception).
async fn evaluate_raw(tab: &Tab, expression: &str, ownership: &str) -> Result<Value, BackendError> {
    let params = evaluate_params(tab, expression, ownership);
    command(tab, "script.evaluate", params).await
}

/// [`run_snippet`] for a step of an input action, unless the tab opens a
/// JavaScript dialog before it answers: then the dialog. The snippet runs
/// to its end once the dialog closes.
pub(crate) async fn run_snippet_unless_blocked(
    tab: &Tab,
    expression: &str,
) -> Result<Blockable<Value>, BackendError> {
    let method = "script.evaluate";
    let send = tab.send_raw_command(method, evaluate_params(tab, expression, "none"));
    let reply = match race_prompt(tab, send).await {
        Ok(reply) => reply.map_err(|e| protocol_error(method, &e))?,
        Err(blocked) => return Ok(Err(blocked)),
    };
    outcome(&reply.result.unwrap_or(Value::Null)).map(Ok)
}

/// Evaluates `expression`, returning its value as plain JSON; a thrown
/// exception is an error with its text (spike H4).
pub(crate) async fn evaluate(tab: &Tab, expression: &str) -> Result<Value, BackendError> {
    let reply = evaluate_raw(tab, expression, "none").await?;
    outcome(&reply)
}

/// How `evaluate_js` runs the agent's code.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Run {
    /// With user activation, as after a click (#121).
    pub(crate) user_gesture: bool,
    /// How long to wait for the promise the code returns: the command
    /// awaits it when one command's wait covers it
    /// ([`evaluation::EVAL_WAIT`]), else it is awaited after
    /// ([`awaited_after`]).
    pub(crate) wait: Duration,
}

/// `evaluate_js`: [`evaluate_once`], as an async function
/// ([`crate::util::js::async_form`]) when the expression uses `await` at
/// its top level, which `script.evaluate` refuses or reads as a call (#135;
/// Chrome does the same), or only runs as a function body (a top-level
/// `return`, `let`, `const` or `class`). Code not parsed (too long, or not
/// JavaScript) runs once, as written (#188).
pub(crate) async fn evaluate_js(
    tab: &Tab,
    expression: &str,
    run: Run,
) -> Result<Evaluation, BackendError> {
    let form = crate::util::js::async_form(expression);
    let code = match form.runs_wrapped() {
        true => Code {
            text: form.wrapped.as_str(),
            prologue: 0,
        },
        false => Code {
            text: expression,
            prologue: form.prologue,
        },
    };
    let outcome = evaluate_once(tab, code, run).await;
    outcome.map_err(|error| match error {
        BackendError::InvalidArgument(text) => {
            BackendError::InvalidArgument(evaluation::error_text(&text, expression))
        }
        other => other,
    })
}

/// One `script.evaluate`: the result in the shared shape, or the exception
/// as an error worded as on Chrome. An object is held by reference (a
/// handle, without its contents) and read in the page
/// ([`evaluation::READ`]): its JSON form crosses the connection as one
/// string, and only when it fits. With `run.user_gesture` the page gets
/// user activation, as after a click (`userActivation`; Firefox 160+ no
/// longer clears an earlier one when it is false); the server's own
/// evaluations never ask for it.
async fn evaluate_once(tab: &Tab, code: Code<'_>, run: Run) -> Result<Evaluation, BackendError> {
    let reply = evaluated(tab, code, run).await?;
    let outcome = match thrown(&reply) {
        Ok(()) => measured(tab, &reply["result"]).await,
        // The code reached another document than the one it was sent to.
        Err(BackendError::InvalidArgument(text)) if text.contains(OTHER_DOCUMENT) => {
            Err(BackendError::InvalidArgument(evaluation::NAVIGATED.into()))
        }
        Err(error) => Err(error),
    };
    disown(tab, &reply).await;
    outcome
}

/// Releases the handles an evaluation `reply` holds (its result's and its
/// exception's). Best effort: the handles also go with the page's realm.
async fn disown(tab: &Tab, reply: &Value) {
    let handles: Vec<&Value> = [&reply["result"], &reply["exceptionDetails"]["exception"]]
        .into_iter()
        .filter_map(|remote| remote.get("handle"))
        .collect();
    if !handles.is_empty() {
        let release = json!({"handles": handles, "target": tab.script_target()});
        let _ = command(tab, "script.disown", release).await;
    }
}

/// [`evaluated_in_document`], the code only running in the document the
/// tab shows ([`guarded`]), unless the tab leaves that document first
/// ([`unless_left`]). Only the tab's own context counts
/// (`Tab::on_module`): a frame's document is not the code's.
async fn evaluated(tab: &Tab, code: Code<'_>, run: Run) -> Result<Value, BackendError> {
    // Subscribed first: the code may navigate at once.
    let events = tab.on_module("browsingContext");
    let started = Instant::now();
    // A page a script keeps busy answers neither command.
    let stamp = tokio::time::timeout(run.wait, document_stamp(tab))
        .await
        .map_err(|_| not_finished(run.wait))?;
    let expression = match &stamp {
        Some(stamp) => guarded(code, stamp),
        None => code.text.to_string(),
    };
    let running = evaluated_in_document(tab, expression, (started, run));
    unless_left(events, replaced(tab, stamp.as_deref()), running).await
}

/// `running` (an evaluation), unless the tab leaves the code's document
/// first: `events` (the tab's `browsingContext` events) tell that it
/// committed a new one, or, once they tell a navigation started,
/// `replaced` ends. The code's realm is then gone or frozen, and Firefox
/// does not always fail the command (#276: after a form's `submit()` it
/// left `script.evaluate` awaiting the promise unanswered until the
/// timeout; #281: `history.back()` to a page kept in its back-forward
/// cache starts a navigation that commits nothing). A reply that came
/// first wins.
async fn unless_left<T>(
    mut events: impl tokio_stream::Stream<
        Item = bidi_browser_lite::BidiResult<bidi_browser_lite::WsResponse>,
    > + Unpin,
    replaced: impl std::future::Future<Output = ()>,
    running: impl std::future::Future<Output = Result<T, BackendError>>,
) -> Result<T, BackendError> {
    use tokio_stream::StreamExt;
    let started = tokio::sync::Notify::new();
    let committed = async {
        while let Some(event) = events.next().await {
            let method = event.ok().and_then(|event| event.method);
            match method.as_deref() {
                Some("browsingContext.navigationCommitted") => return,
                Some("browsingContext.navigationStarted") => started.notify_one(),
                _ => {}
            }
        }
        std::future::pending::<()>().await;
    };
    let replaced = async {
        started.notified().await;
        replaced.await;
    };
    tokio::select! {
        biased;
        outcome = running => outcome,
        () = committed => Err(BackendError::InvalidArgument(evaluation::NAVIGATED.into())),
        () = replaced => Err(BackendError::InvalidArgument(evaluation::NAVIGATED.into())),
    }
}

/// How long [`replaced`] waits between reads at most.
const REPLACED_POLL_MAX: Duration = Duration::from_millis(500);

/// Ends once the document `tab` shows is not the one stamped `stamp`
/// ([`READ_STAMP`]), read after 50 ms, then at doubling intervals up to
/// [`REPLACED_POLL_MAX`]; a read that fails is tried again. Never ends
/// without a stamp. Started once a navigation starts: until the next
/// document commits, the old one answers.
async fn replaced(tab: &Tab, stamp: Option<&str>) {
    let Some(stamp) = stamp else {
        return std::future::pending().await;
    };
    let mut wait = Duration::from_millis(50);
    loop {
        tokio::time::sleep(wait).await;
        if let Ok(now) = evaluate(tab, READ_STAMP).await
            && now.as_str() != Some(stamp)
        {
            return;
        }
        wait = (wait * 2).min(REPLACED_POLL_MAX);
    }
}

/// The `script.evaluate` reply of `expression` (the agent's code), its
/// promise awaited for up to `run.wait` from `started`: by the command
/// when one command's wait covers it (the wait bounds the command), else
/// after it ([`awaited_after`]).
async fn evaluated_in_document(
    tab: &Tab,
    expression: String,
    (started, run): (Instant, Run),
) -> Result<Value, BackendError> {
    let in_command = run.wait <= evaluation::EVAL_WAIT;
    let mut params = json!({
        "expression": expression,
        "target": tab.script_target(),
        "awaitPromise": in_command,
        "resultOwnership": "root",
        "serializationOptions": {"maxObjectDepth": 0},
    });
    if run.user_gesture {
        params["userActivation"] = json!(true);
    }
    let send = evaluation_command(tab, "script.evaluate", params);
    let reply = match in_command {
        true => tokio::time::timeout(run.wait.saturating_sub(started.elapsed()), send)
            .await
            .map_err(|_| not_finished(run.wait))??,
        false => send.await?,
    };
    match in_command {
        true => Ok(reply),
        false => awaited_after(tab, reply, (started, run.wait)).await,
    }
}

/// The agent's code as `evaluate_js` sends it: its text, and the length of
/// its directive prologue
/// ([`AsyncForm::prologue`](crate::util::top_level_await::AsyncForm::prologue)).
#[derive(Debug, Clone, Copy)]
struct Code<'a> {
    text: &'a str,
    prologue: usize,
}

/// What [`guarded`] code throws in a document it was not sent to.
const OTHER_DOCUMENT: &str = "browser-control-mcp: not the document the code was sent to";

/// The property of `document` that keeps the document's stamp
/// ([`STAMP`]). The guard reads it through `document`, which a script
/// cannot redeclare, by a name no declaration can take: read through
/// globals (`String(performance.timeOrigin)`), it read the agent's own
/// function declarations of those names, which a script sets up before
/// its first statement runs (#280).
const STAMP_KEY: &str = "browser-control-mcp document";

/// Stamps the document the tab shows, once, with its
/// `performance.timeOrigin` as text (the same double reads back as the
/// same text in the page; a number crossing JSON might not), in a property
/// of `document` that is not enumerable ([`STAMP_KEY`]), and gives the
/// stamp. Each document has its own: a page restored from the
/// back-forward cache keeps the one it had.
pub(crate) const STAMP: &str = "(() => { const d = document, k = 'browser-control-mcp document'; \
    if (!Object.prototype.hasOwnProperty.call(d, k)) \
    Object.defineProperty(d, k, { value: String(performance.timeOrigin) }); return d[k]; })()";

/// Reads the stamp of the document the tab shows, without stamping it.
const READ_STAMP: &str = "document['browser-control-mcp document']";

/// The [`STAMP`] of the document `tab` shows, or `None` when the page
/// gives none (a privileged page refuses the evaluation).
async fn document_stamp(tab: &Tab) -> Option<String> {
    let stamp = evaluate(tab, STAMP).await.ok()?;
    let stamp = stamp.as_str()?;
    let number = |c: char| c.is_ascii_digit() || matches!(c, '.' | 'e' | '+' | '-');
    (!stamp.is_empty() && stamp.chars().all(number)).then(|| stamp.to_string())
}

/// `code` that only runs in the document whose [`STAMP`] is `stamp`: a
/// guard after its head (a hashbang line and the directive prologue,
/// which only count first) throws [`OTHER_DOCUMENT`] in any other. It
/// names no global the code could declare. Firefox retries a command a
/// navigation interrupted (`remote.retry-on-abort`, on by default since
/// Firefox 132, up to 10 times), and the code ran again in each next
/// document (#276: a form submitted again, a later navigation taken away).
/// Sent to the document's realm instead, the retry failed, but Firefox
/// finds a realm by asking every tab, and a privileged one (`about:home`)
/// failed every evaluation ("realm is null").
fn guarded(code: Code<'_>, stamp: &str) -> String {
    let (head, tail) = code
        .text
        .split_at_checked(code.prologue)
        .unwrap_or(("", code.text));
    let guard = format!("if (document['{STAMP_KEY}'] !== '{stamp}') throw '{OTHER_DOCUMENT}';");
    match head.is_empty() {
        true => format!("{guard}\n{tail}"),
        false => format!("{head}\n{guard}\n{tail}"),
    }
}

/// One evaluation command (`script.evaluate`, `script.callFunction`) of the
/// agent's code: its reply, or why it has none ([`evaluation_error`]).
async fn evaluation_command(tab: &Tab, method: &str, params: Value) -> Result<Value, BackendError> {
    unless_prompt(tab, method, tab.send_raw_command(method, params))
        .await?
        .map(|reply| reply.result.unwrap_or(Value::Null))
        .map_err(|e| evaluation_error(&e))
}

/// `reply`, whose promise the command did not await, with the promise
/// awaited until `limit` from `started` passed: called on to hand itself
/// back, awaited, in waits of at most [`evaluation::WAIT_STEP`]. Only a
/// promise is awaited, as Firefox's own `awaitPromise` does (a thenable is
/// a value). The promise's handle is released.
async fn awaited_after(
    tab: &Tab,
    reply: Value,
    (started, limit): (Instant, Duration),
) -> Result<Value, BackendError> {
    let remote = &reply["result"];
    let Some(handle) = remote.get("handle").filter(|_| remote["type"] == "promise") else {
        return Ok(reply);
    };
    let params = json!({
        "functionDeclaration": RETURN_THIS,
        "this": {"handle": handle},
        "target": tab.script_target(),
        "awaitPromise": true,
        "resultOwnership": "root",
        "serializationOptions": {"maxObjectDepth": 0},
    });
    let once = || evaluation_command(tab, "script.callFunction", params.clone());
    let answer = evaluation::until_settled(started, limit, once).await;
    disown(tab, &reply).await;
    answer.unwrap_or_else(|| Err(not_finished(limit)))
}

/// What a script still running means on Firefox, which cannot stop one.
const FROZEN: &str = "A script still running freezes the tab, and Firefox cannot stop it from outside: if the tab no longer answers, close it with close_tab.";

/// The error of an evaluation without a value after `waited`.
fn not_finished(waited: Duration) -> BackendError {
    BackendError::InvalidArgument(format!("{} {FROZEN}", evaluation::unfinished(waited)))
}

/// The BiDi error of a handle whose realm is gone (bidi-lite names no
/// constant for it).
const NO_SUCH_HANDLE: &str = "no such handle";

/// What `evaluate_js` answers when the code gave an invalid `Date`.
const INVALID_DATE: &str = "the expression returned or threw an invalid Date, which Firefox cannot hand over (it fails to serialise one: 'RangeError: invalid date'); the code ran. Return it as text or as a number instead, e.g. String(date) or date.getTime()";

/// A failed `script.evaluate` as the agent should read it: without a
/// result in time a script may still run, and Firefox offers no way to stop
/// it from outside (Chrome stops it). Firefox 161 fails the command itself
/// when the value to hand over, returned or thrown, is an invalid `Date`
/// (its serialiser calls `toISOString`): the raw protocol error read as a
/// `RangeError` of the agent's code, which reports one as an exception.
fn evaluation_error(error: &BidiError) -> BackendError {
    match error {
        BidiError::Timeout { timeout, .. } => not_finished(*timeout),
        // The page went away while the code ran: its context ("no such
        // frame"), or, awaited after the command, its promise's realm
        // ("no such handle").
        BidiError::ProtocolError { error, .. }
            if error == codes::NO_SUCH_FRAME || error == NO_SUCH_HANDLE =>
        {
            BackendError::InvalidArgument(evaluation::NAVIGATED.into())
        }
        BidiError::ProtocolError { error, message, .. }
            if error == codes::UNKNOWN_ERROR && message.contains("RangeError: invalid date") =>
        {
            BackendError::InvalidArgument(INVALID_DATE.into())
        }
        BidiError::ProtocolError { error, message, .. }
            if error == codes::UNKNOWN_ERROR && is_script_error(message) =>
        {
            BackendError::InvalidArgument(format!(
                "Firefox could not hand over the value the expression returned or threw (its serialiser failed: '{message}'); the code ran. Return a part of it, or text, instead"
            ))
        }
        other => protocol_error("script.evaluate", other),
    }
}

/// Whether a protocol error's `message` is a JavaScript error Firefox's
/// own serialiser threw handing a value over (`TypeError: illegal operation
/// attempted on a revoked proxy`, #257), which reads as the agent's code
/// failing in a raw protocol error otherwise.
fn is_script_error(message: &str) -> bool {
    message.split_once(": ").is_some_and(|(name, _)| {
        name.ends_with("Error") && name.chars().all(|c| c.is_ascii_alphabetic())
    })
}

/// Reads a value held by a handle as it is (for those without a JSON form:
/// maps, sets, nodes, errors...).
const RETURN_THIS: &str = "function () { return this; }";

/// The text of a symbol held by a handle (`Symbol(x)`, as Chrome describes it).
const DESCRIBE_SYMBOL: &str = "function () { return this.toString(); }";

/// The source of a function held by a handle, at most 1000 characters (as
/// Chrome describes a function; Firefox's said `function`, ISSUE-88).
pub(crate) const DESCRIBE_FUNCTION: &str = concat!(
    "function () { ",
    crate::util::js::slice_text!(),
    " const s = Function.prototype.toString.call(this); return s.length > 1000 ? bcmSlice(s, 0, 999) + '…' : s; }"
);

/// Chrome's `subtype` of an object of BiDi type `kind`: `None` for a plain
/// object or a class instance, and for a type the two browsers do not
/// share a name for. A list of nodes is an `array` on Chrome.
fn subtype_of(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "array" | "nodelist" | "htmlcollection" => "array",
        "date" => "date",
        "proxy" => "proxy",
        "map" => "map",
        "set" => "set",
        "typedarray" => "typedarray",
        "error" => "error",
        "regexp" => "regexp",
        "promise" => "promise",
        "weakmap" => "weakmap",
        "weakset" => "weakset",
        "iterator" => "iterator",
        "generator" => "generator",
        "arraybuffer" => "arraybuffer",
        "node" => "node",
        _ => return None,
    })
}

/// How the value of BiDi type `kind` held by a handle is read: an object
/// as Chrome reads one of its subtype ([`evaluation::reading`]: the two
/// browsers follow one rule), a window and what is no object as it is.
fn reading_of(kind: &str) -> Reading {
    match kind {
        "window" | "symbol" | "function" => Reading::Described,
        _ => evaluation::reading(subtype_of(kind)),
    }
}

/// The shared result for `remote`, read in the page when it is held by a
/// handle: an object through [`evaluation::READ`] (its JSON form or what
/// it is, as on Chrome), anything else as it is.
async fn measured(tab: &Tab, remote: &Value) -> Result<Evaluation, BackendError> {
    let Some(handle) = remote.get("handle") else {
        return Ok(remote_value::evaluation(remote));
    };
    let kind = remote.get("type").and_then(Value::as_str);
    let reading = kind.map_or(Reading::Described, reading_of);
    let subtype = kind.and_then(subtype_of);
    // `this` boxes a symbol into an object: its text describes it instead.
    let declaration = match (reading, kind) {
        (Reading::Page, _) => evaluation::READ,
        (Reading::Described, Some("symbol")) => DESCRIBE_SYMBOL,
        (Reading::Described, Some("function")) => DESCRIBE_FUNCTION,
        (Reading::Described, _) => RETURN_THIS,
    };
    let subtype_argument = match subtype {
        Some(subtype) => json!({"type": "string", "value": subtype}),
        None => json!({"type": "null"}),
    };
    let params = json!({
        "functionDeclaration": declaration,
        "this": {"handle": handle},
        "arguments": [{"type": "number", "value": evaluation::EVAL_MAX_CHARS}, subtype_argument],
        "target": tab.script_target(),
        "awaitPromise": false,
        "resultOwnership": "none",
    });
    let reply = command(tab, "script.callFunction", params).await?;
    if is_exception(&reply) {
        return Ok(unread(kind.unwrap_or("object")));
    }
    let read = &reply["result"];
    if let Some(described @ ("symbol" | "function")) = kind {
        let text = read["value"].as_str().unwrap_or(described);
        return Ok(Evaluation::described(described, None, text));
    }
    let answer = read["value"].as_str().filter(|_| reading == Reading::Page);
    let evaluation = answer.and_then(|answer| evaluation::from_read("object", subtype, answer));
    Ok(evaluation.unwrap_or_else(|| remote_value::evaluation(read)))
}

/// What stands for an object of BiDi type `kind` whose read in the page
/// threw: a read that throws is the server's, not the agent's code, so the
/// value is described, as on Chrome (#258), by its kind alone (its length,
/// unread, is unknown).
fn unread(kind: &str) -> Evaluation {
    let name = match kind {
        "typedarray" => "TypedArray".to_string(),
        other => remote_value::capitalised(other),
    };
    Evaluation::described("object", subtype_of(kind), &name)
}

/// The value of a `script.evaluate` reply, or its exception as an error.
/// The browsing context of the window `expression` evaluates to (an
/// iframe's `contentWindow`: BiDi serializes a window as its context), or
/// `None` when it is no window.
pub(crate) async fn window_context(
    tab: &Tab,
    expression: &str,
) -> Result<Option<String>, BackendError> {
    let reply = evaluate_raw(tab, expression, "none").await?;
    thrown(&reply)?;
    let window = &reply["result"];
    Ok((window["type"] == "window")
        .then(|| window.pointer("/value/context").and_then(Value::as_str))
        .flatten()
        .map(str::to_string))
}

/// The frame of another origin `expression` ([`crate::util::js::frame_at`])
/// found under a point of `tab`: its browsing context (BiDi serializes a
/// window as its context) and the point in its viewport; `None` when the
/// point is in `tab`'s document.
pub(crate) async fn frame_at(
    tab: &Tab,
    expression: &str,
) -> Result<Option<(String, (f64, f64))>, BackendError> {
    let reply = evaluate_raw(tab, expression, "none").await?;
    thrown(&reply)?;
    let found = &reply["result"]["value"];
    let context = (reply["result"]["type"] == "array" && found[0]["type"] == "window")
        .then(|| found[0].pointer("/value/context").and_then(Value::as_str))
        .flatten();
    let (x, y) = (found[1]["value"].as_f64(), found[2]["value"].as_f64());
    Ok(match (context, x, y) {
        (Some(context), Some(x), Some(y)) => Some((context.to_string(), (x, y))),
        _ => None,
    })
}

pub(crate) fn outcome(reply: &Value) -> Result<Value, BackendError> {
    thrown(reply)?;
    Ok(remote_value::to_json(&reply["result"]))
}

/// The exception of a `script.evaluate` reply as an error: what was
/// thrown, as Firefox puts it in `text`.
fn thrown(reply: &Value) -> Result<(), BackendError> {
    if !is_exception(reply) {
        return Ok(());
    }
    let details = &reply["exceptionDetails"];
    let text = details["text"].as_str().unwrap_or("exception");
    Err(BackendError::InvalidArgument(text.to_string()))
}

/// Whether a `script.evaluate` reply is an exception the code threw.
fn is_exception(reply: &Value) -> bool {
    reply.get("type").and_then(Value::as_str) == Some("exception")
}

/// `input.setFiles` on the element `selector` names, or on the file input
/// of the `<label>` it names (BiDi takes the element's shared reference).
pub(crate) async fn set_files(
    tab: &Tab,
    selector: &str,
    files: Vec<String>,
) -> Result<(), BackendError> {
    let input = crate::util::js::file_input_element(selector);
    let element = evaluate_raw(tab, &input, "none").await?;
    let shared = element
        .pointer("/result/sharedId")
        .cloned()
        .ok_or_else(|| BackendError::InvalidArgument("The file input disappeared.".into()))?;
    let params =
        json!({"context": tab.context_id(), "element": {"sharedId": shared}, "files": files});
    command(tab, "input.setFiles", params).await.map(|_| ())
}

/// One check of a wait (a `util::js` snippet): a failed command is retried
/// (a navigation replaced the realm), the page's exception ends the wait.
/// So do a dropped connection, which only the next tool call reconnects,
/// and [`GONE_AFTER`] "no such frame" answers since the last check that
/// answered (`gone` counts them): a fallback for a closed tab, which
/// [`destroyed`] reports first (ISSUE-107). No dialog race per check: the
/// caller races the whole wait.
pub(crate) async fn poll_snippet(
    tab: &Tab,
    expression: &str,
    gone: &std::sync::atomic::AtomicU32,
) -> Result<Value, CheckError> {
    let params = json!({
        "expression": expression,
        "target": tab.script_target(),
        "awaitPromise": false,
        "resultOwnership": "none",
    });
    let method = "script.evaluate";
    let stop = |message: String| {
        CheckError::Stop(rust_mcp_sdk::schema::CallToolError::from_message(message))
    };
    let relaxed = std::sync::atomic::Ordering::Relaxed;
    let reply = match tab.send_raw_command(method, params).await {
        Ok(reply) => reply,
        // Only the next tool call reconnects: checking again cannot succeed.
        Err(BidiError::Disconnected) => return Err(stop(DROPPED_DURING_WAIT.to_string())),
        Err(e @ BidiError::ProtocolError { .. }) if is_no_such_frame(&e) => {
            if gone.fetch_add(1, relaxed) + 1 >= GONE_AFTER {
                return Err(stop(Interruption::Closed.during("wait_for")));
            }
            return Err(CheckError::Retry(protocol_error(method, &e).to_string()));
        }
        Err(e) => return Err(CheckError::Retry(protocol_error(method, &e).to_string())),
    };
    gone.store(0, relaxed);
    outcome(&reply.result.unwrap_or(Value::Null)).map_err(|e| CheckError::Stop(e.into()))
}

/// "No such frame" answers since the last check that answered after which
/// [`poll_snippet`] takes the tab as closed (ISSUE-107): Firefox may give
/// one for a moment while a navigation replaces the tab's document.
const GONE_AFTER: u32 = 3;

/// Why `wait_for` ends when the connection to Firefox drops (ISSUE-107:
/// it checked again until its timeout).
const DROPPED_DURING_WAIT: &str = "The connection to Firefox dropped while running wait_for: the instance was closed or Firefox stopped (or a reply over 256 MB closed it). If the instance is still listed (list_instances), the next call reconnects and tab ids are re-assigned (call list_tabs).";

/// Resolves once Firefox destroys `tab`'s browsing context
/// (`browsingContext.contextDestroyed`: the tab closed), never on a
/// navigation, which keeps the context. Subscribed when called, so the
/// event cannot pass before it is listened for.
pub(crate) fn destroyed(tab: &Tab) -> impl std::future::Future<Output = ()> + use<> {
    let mut events = tab.on_module("browsingContext");
    async move {
        use tokio_stream::StreamExt;
        while let Some(event) = events.next().await {
            let is_destroyed = event
                .as_ref()
                .is_ok_and(|e| e.method.as_deref() == Some("browsingContext.contextDestroyed"));
            if is_destroyed {
                return;
            }
        }
        // The stream ended (the connection dropped): the checks say so.
        std::future::pending::<()>().await;
    }
}

fn is_no_such_frame(error: &BidiError) -> bool {
    matches!(error, BidiError::ProtocolError { error, .. } if error == codes::NO_SUCH_FRAME)
}

/// `true`/`false`/value of a snippet built by `util::js`.
pub(crate) async fn run_snippet(tab: &Tab, expression: &str) -> Result<Value, BackendError> {
    evaluate(tab, expression).await
}

/// What `running`, a snippet that waits for the page of `tab`, gives
/// ([`page_wait::ticking`]).
pub(crate) async fn ticking<T>(tab: &Tab, running: impl Future<Output = T>) -> T {
    let run = async |tick| {
        let _ = run_snippet(tab, tick).await;
    };
    page_wait::ticking(running, run).await
}

/// The viewport point `(x, y)` as BiDi wants it (whole CSS pixels: the
/// click snippet returns those).
fn viewport_move((x, y): (f64, f64)) -> Value {
    json!({"type": "pointerMove", "x": x.round() as i64, "y": y.round() as i64, "origin": "viewport"})
}

/// A pointer source with `actions`, after `pauses` (while held keys go down).
fn mouse(pauses: usize, actions: Vec<Value>) -> Value {
    let mut all: Vec<Value> = std::iter::repeat_n(json!({"type": "pause"}), pauses).collect();
    all.extend(actions);
    json!({"type": "pointer", "id": "mouse", "parameters": {"pointerType": "mouse"}, "actions": all})
}

/// Clicks the viewport point `point` with real pointer input (spike H6),
/// as `options` say (button, clicks in a row, held modifiers); the dialog
/// the click opened, if any (the click happened).
pub(crate) async fn click_at(
    tab: &Tab,
    point: (f64, f64),
    options: &ClickOptions,
) -> Result<Option<Interruption>, BackendError> {
    let button = options.button.webdriver();
    let mut pointer = vec![viewport_move(point)];
    for _ in 0..options.count {
        pointer.push(json!({"type": "pointerDown", "button": button}));
        pointer.push(json!({"type": "pointerUp", "button": button}));
    }
    let held = &options.modifiers;
    let keys = keys::held_keys(held, pointer.len());
    let mut sources = vec![mouse(held.len(), pointer)];
    if !held.is_empty() {
        sources.push(json!({"type": "key", "id": "keyboard", "actions": keys}));
    }
    perform(tab, Value::Array(sources)).await
}

/// Presses the left button at the viewport point `start` and moves it,
/// held, through `path` (`drag`): the button stays down for
/// [`drag_release`].
pub(crate) async fn drag_press(
    tab: &Tab,
    start: (f64, f64),
    path: &[(f64, f64)],
) -> Result<Option<Interruption>, BackendError> {
    let mut pointer = vec![
        viewport_move(start),
        json!({"type": "pointerDown", "button": 0}),
    ];
    pointer.extend(held_moves(path));
    perform_then(tab, json!([mouse(0, pointer)]), false).await
}

/// Moves the held button through `path`, then releases it (`drag`).
pub(crate) async fn drag_release(
    tab: &Tab,
    path: &[(f64, f64)],
) -> Result<Option<Interruption>, BackendError> {
    let mut pointer = held_moves(path);
    pointer.push(json!({"type": "pause", "duration": DRAG_STEP_PAUSE.as_millis()}));
    pointer.push(json!({"type": "pointerUp", "button": 0}));
    perform(tab, json!([mouse(0, pointer)])).await
}

/// Pointer moves through `path`, each after a [`DRAG_STEP_PAUSE`].
fn held_moves(path: &[(f64, f64)]) -> Vec<Value> {
    let pause = json!({"type": "pause", "duration": DRAG_STEP_PAUSE.as_millis()});
    path.iter()
        .flat_map(|&point| [pause.clone(), viewport_move(point)])
        .collect()
}

/// Moves the mouse to the viewport point `point` (hover); the dialog the
/// page opened as it arrived (a hover handler's), if any.
pub(crate) async fn hover_at(
    tab: &Tab,
    point: (f64, f64),
) -> Result<Option<Interruption>, BackendError> {
    let actions = json!([mouse(0, vec![viewport_move(point)])]);
    perform(tab, actions).await
}

/// Turns the mouse wheel by `(dx, dy)` pixels at `point` (a BiDi `wheel`
/// input source, ISSUE-81).
pub(crate) async fn wheel_at(
    tab: &Tab,
    (x, y): (f64, f64),
    (dx, dy): (i32, i32),
) -> Result<(), BackendError> {
    // BiDi wants whole viewport pixels.
    let (x, y) = (x.round() as i64, y.round() as i64);
    let turn =
        json!({"type": "scroll", "x": x, "y": y, "deltaX": dx, "deltaY": dy, "origin": "viewport"});
    let actions = json!([{"type": "wheel", "id": "wheel", "actions": [turn]}]);
    perform(tab, actions).await.map(|_| ())
}

/// Presses `key` with `held` down in the focused element; the dialog it
/// opened, if any (the key was pressed).
pub(crate) async fn press_key(
    tab: &Tab,
    key: &keys::Key,
    held: &[keys::Modifier],
) -> Result<Option<Interruption>, BackendError> {
    perform(tab, key.bidi_actions(held)).await
}

/// `input.performActions` with `actions`; the dialog they opened, if any
/// (they happened). The input state is released even when they fail or a
/// dialog opened, so a later action does not start with a button or a key
/// held: then in the background, so the call does not wait for the dialog.
async fn perform(tab: &Tab, actions: Value) -> Result<Option<Interruption>, BackendError> {
    perform_then(tab, actions, true).await
}

/// [`perform`], keeping the input state (a held button) when the actions
/// succeed and `release` is false: a drag goes on in a later call.
async fn perform_then(
    tab: &Tab,
    actions: Value,
    release: bool,
) -> Result<Option<Interruption>, BackendError> {
    let context = tab.context_id();
    let method = "input.performActions";
    let sent = tab.send_raw_command(method, json!({"context": context, "actions": actions}));
    let performed = match race_prompt(tab, sent).await {
        Ok(reply) => reply.map(|_| None).map_err(|e| protocol_error(method, &e)),
        Err(dialog) => Ok(Some(dialog)),
    };
    if !matches!(performed, Ok(None)) {
        release_later(tab);
        return performed;
    }
    if !release {
        return Ok(None);
    }
    let method = "input.releaseActions";
    let send = tab.send_raw_command(method, json!({"context": context}));
    after_release(method, race_prompt(tab, send).await)
}

/// Releases the tab's input state (held keys and buttons) in the
/// background: after actions a dialog or an error stopped, Firefox
/// answers it once the page runs again.
pub(crate) fn release_later(tab: &Tab) {
    let tab = tab.clone();
    let releasing = json!({"context": tab.context_id()});
    tokio::spawn(async move {
        let _ = tab
            .send_raw_command("input.releaseActions", releasing)
            .await;
    });
}

/// What releasing the input state (`method`) after actions that happened
/// says of them: the dialog they opened meanwhile (a link's navigation
/// meets a `beforeunload` as the button is released), or nothing.
fn after_release(
    method: &str,
    released: Result<bidi_browser_lite::BidiResult<bidi_browser_lite::WsResponse>, Interruption>,
) -> Result<Option<Interruption>, BackendError> {
    match released {
        Err(dialog) => Ok(Some(dialog)),
        Ok(Ok(_)) => Ok(None),
        // The actions closed their own tab (a click handler calling
        // `window.close()`): they happened, and there is no input state
        // left to release (ISSUE-90).
        Ok(Err(BidiError::ProtocolError { error, .. })) if error == codes::NO_SUCH_FRAME => {
            Ok(None)
        }
        Ok(Err(error)) => Err(protocol_error(method, &error)),
    }
}

/// The WebDriver key value typing `c`: a newline, typed as a key only in
/// a textarea or contenteditable, is the Enter key (ISSUE-81: Firefox sent
/// a key named `"\n"`).
pub(crate) fn key_value(c: char) -> String {
    match c {
        '\n' => "\u{E007}".to_string(),
        _ => c.to_string(),
    }
}

/// Characters typed per `input.performActions`: Firefox types about a
/// thousand a second, and one command must end within the command timeout
/// (20 000 characters at once timed out half typed).
pub(crate) const KEYS_PER_ACTION: usize = 500;

/// Types `text` into the focused element (spike H8): key by key, in
/// batches of [`KEYS_PER_ACTION`] characters (see [`key_value`]), except
/// the characters every browser inserts as text ([`inserted_as_text`],
/// which states the rule: a tab, a newline in a one-line field). BiDi has
/// no command that inserts text, and a key action pressed a key named
/// `"\t"` (#216): each run of them is inserted from script
/// ([`crate::util::js::insert_text`]), between the keys around it. What
/// blocked the page meanwhile (a dialog), if anything: the commands after
/// it are not sent, and how many keys of the one it interrupted reach the
/// page is not known (Firefox types the rest once a dialog a key's handler
/// opened is closed, and drops the keys it sends while one a timer opened
/// is open: measured on Firefox 162).
pub(crate) async fn type_text(
    tab: &Tab,
    text: &str,
    multiline: bool,
) -> Result<Option<Interruption>, BackendError> {
    let chars: Vec<char> = text.chars().collect();
    let inserted = |c: &char| inserted_as_text(*c, multiline);
    let mut pressed = false;
    for run in chars.chunk_by(|a, b| inserted(a) == inserted(b)) {
        if run.first().is_some_and(inserted) {
            let run: String = run.iter().collect();
            let insert = crate::util::js::insert_text(&run);
            if let Err(blocked) = run_snippet_unless_blocked(tab, &insert).await? {
                if pressed {
                    release_later(tab);
                }
                return Ok(Some(blocked));
            }
            continue;
        }
        pressed = true;
        for batch in run.chunks(KEYS_PER_ACTION) {
            if let Some(blocked) = press_keys(tab, batch).await? {
                return Ok(Some(blocked));
            }
        }
    }
    if pressed {
        let params = json!({"context": tab.context_id()});
        command(tab, "input.releaseActions", params).await?;
    }
    Ok(None)
}

/// One `input.performActions` pressing and releasing the key of each of
/// `chars` in turn; the dialog the page opened meanwhile, if any (the
/// input state is then released).
async fn press_keys(tab: &Tab, chars: &[char]) -> Result<Option<Interruption>, BackendError> {
    let keys: Vec<Value> = chars
        .iter()
        .flat_map(|c| {
            let value = key_value(*c);
            [
                json!({"type": "keyDown", "value": value}),
                json!({"type": "keyUp", "value": value}),
            ]
        })
        .collect();
    let actions = json!([{"type": "key", "id": "keyboard", "actions": keys}]);
    perform_then(tab, actions, false).await
}

/// What `capture_screenshot` asks for.
pub(crate) struct ShotRequest<'a> {
    /// `png` or `jpeg`.
    pub(crate) format: &'a str,
    /// 0–100, JPEG only.
    pub(crate) quality: Option<u32>,
    /// The whole document instead of the viewport.
    pub(crate) full_page: bool,
    /// The document box `(x, y, width, height)` to capture: one element, or
    /// the top left of a document too large to capture whole.
    pub(crate) clip: Option<crate::handler::cdp_domains::page::capture_screenshot::Clip>,
}

/// `browsingContext.captureScreenshot` params for a request (spike H7).
pub(crate) fn screenshot_params(context: &str, req: &ShotRequest<'_>) -> Value {
    let mut format = json!({"type": format!("image/{}", req.format)});
    if let (Some(q), Some(map)) = (req.quality, format.as_object_mut()) {
        map.insert("quality".into(), json!(f64::from(q.min(100)) / 100.0));
    }
    let origin = if req.full_page {
        "document"
    } else {
        "viewport"
    };
    let mut params = json!({"context": context, "origin": origin, "format": format});
    if let (Some((x, y, width, height)), Some(map)) = (req.clip, params.as_object_mut()) {
        let clip = json!({"type": "box", "x": x, "y": y, "width": width, "height": height});
        map.insert("clip".into(), clip);
    }
    params
}

/// Base64 image data of the tab.
pub(crate) async fn screenshot(tab: &Tab, req: &ShotRequest<'_>) -> Result<String, BackendError> {
    let reply = command(
        tab,
        "browsingContext.captureScreenshot",
        screenshot_params(tab.context_id(), req),
    )
    .await?;
    reply["data"].as_str().map(str::to_string).ok_or_else(|| {
        BackendError::InvalidArgument(
            "No data returned from browsingContext.captureScreenshot".into(),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// tests/differential/leave_matrix.py (Firefox): a link's navigation
    /// meets a `beforeunload` as the click releases the input state: the
    /// click happened, and the dialog it opened is noted, as one opened
    /// while the actions run ("while running input.releaseActions" failed
    /// the click). A tab the actions closed is no error either (ISSUE-90).
    #[test]
    fn a_dialog_while_releasing_the_input_is_noted() {
        let method = "input.releaseActions";
        let open = json!({"type": "beforeunload", "message": "Leave?"});
        let dialog = Interruption::Dialog(crate::handler::dialogs::OpenDialog::from_firefox(&open));
        let noted = after_release(method, Err(dialog.clone()));
        assert!(matches!(noted, Ok(Some(d)) if d == dialog));
        let gone = BidiError::ProtocolError {
            error: codes::NO_SUCH_FRAME.into(),
            message: "Browsing Context with id ctx-0 not found".into(),
            stacktrace: None,
        };
        assert!(matches!(after_release(method, Ok(Err(gone))), Ok(None)));
        let other = BidiError::ProtocolError {
            error: "unknown error".into(),
            message: "boom".into(),
            stacktrace: None,
        };
        assert!(after_release(method, Ok(Err(other))).is_err());
    }

    /// ISSUE-103: a URL Firefox lets no automation open (about:config,
    /// chrome://) is worded for the agent, not as a raw protocol error.
    #[test]
    fn forbidden_urls_are_worded() {
        // Given Firefox refusing a privileged page
        let error = BidiError::ProtocolError {
            error: "unsupported operation".into(),
            message: "Navigation to \"about:config\" is not allowed in this context".into(),
            stacktrace: None,
        };
        // When it is worded
        let text = navigation_error("browsingContext.navigate", "about:config", &error).to_string();
        assert!(
            text.contains("Firefox does not let automation open it"),
            "{text}"
        );
        assert!(!text.contains("protocol error"), "{text}");
    }

    /// Firefox 161 fails `script.evaluate` itself for an invalid `Date`,
    /// returned or thrown: the error says so and what to return instead,
    /// not `protocol error ... RangeError: invalid date`.
    #[test]
    fn an_invalid_date_firefox_cannot_hand_over_is_worded() {
        // Given what Firefox answers `new Date(NaN)` with
        let error = BidiError::ProtocolError {
            error: "unknown error".into(),
            message: "RangeError: invalid date".into(),
            stacktrace: None,
        };
        // When it is worded
        let text = evaluation_error(&error).to_string();
        // Then it names the invalid Date and a way around it
        assert!(
            text.contains("an invalid Date, which Firefox cannot hand over"),
            "{text}"
        );
        assert!(text.contains("date.getTime()"), "{text}");
        assert!(!text.contains("protocol error"), "{text}");
        // And another failure of the command stays a protocol error
        let other = BidiError::ProtocolError {
            error: "unknown error".into(),
            message: "something else".into(),
            stacktrace: None,
        };
        assert!(
            evaluation_error(&other)
                .to_string()
                .contains("protocol error")
        );
    }

    /// #257 (Firefox): a value Firefox's serialiser throws on (a revoked
    /// Proxy) fails saying the value could not be handed over and the code
    /// ran, with the serialiser's error, not as a raw protocol error.
    #[test]
    fn a_value_firefox_cannot_hand_over_is_worded() {
        let error = BidiError::ProtocolError {
            error: "unknown error".into(),
            message: "TypeError: illegal operation attempted on a revoked proxy".into(),
            stacktrace: None,
        };
        let text = evaluation_error(&error).to_string();
        assert!(
            text.starts_with("Firefox could not hand over the value the expression returned or threw (its serialiser failed: 'TypeError: illegal operation attempted on a revoked proxy'); the code ran."),
            "{text}"
        );
        assert!(!is_script_error("something else: Error"));
        assert!(!is_script_error("Browser Error: x"));
    }

    /// AUD-EV-26 (Firefox): code that navigates the page while it awaits
    /// fails saying so (Firefox's "no such frame", or "no such handle"
    /// for a promise awaited after the command).
    #[test]
    fn a_page_navigated_meanwhile_is_said() {
        let error = BidiError::ProtocolError {
            error: "no such frame".into(),
            message: "DiscardedBrowsingContextError: Actor 'MessageHandlerFrame' destroyed before query 'MessageHandlerFrameParent:sendCommand' was resolved".into(),
            stacktrace: None,
        };
        assert_eq!(evaluation_error(&error).to_string(), evaluation::NAVIGATED);
        // And awaited after the command, its promise's realm is gone
        let gone = BidiError::ProtocolError {
            error: "no such handle".into(),
            message: "Unable to find an object reference for \"handle\" fe24".into(),
            stacktrace: None,
        };
        assert_eq!(evaluation_error(&gone).to_string(), evaluation::NAVIGATED);
    }

    /// ISSUE-81 (Firefox): a newline typed as a key (in a textarea or
    /// contenteditable) is the Enter key.
    #[test]
    fn newlines_are_enter_in_multiline_fields() {
        assert_eq!(key_value('\n'), "\u{E007}");
        assert_eq!(key_value('a'), "a");
    }

    /// BID-15 / EVL-04: A script exception is a tool error with what
    /// Firefox reported (1.1.0: without a line and column).
    #[test]
    fn script_exception_is_tool_error() {
        let reply: Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/bidi/script-evaluate-exception.json"
        ))
        .unwrap();
        let err = outcome(&reply["result"]).unwrap_err().to_string();
        assert_eq!(err, "ReferenceError: x_not_defined is not defined");
        let string: Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/bidi/script-evaluate-throw-string.json"
        ))
        .unwrap();
        let err = outcome(&string["result"]).unwrap_err().to_string();
        assert_eq!(err, "boom");
    }

    /// ISSUE-43 (Firefox): a symbol is described (`this` of a function
    /// boxed it into an object, read as `{}`); an expression awaiting at
    /// its top level runs as an async function. #188: one too long to be
    /// parsed runs once, as written, and Firefox's error comes back with a
    /// note on the limit.
    #[tokio::test]
    async fn symbols_and_top_level_await() {
        use super::super::test_support::{self as ts, evaluate_success};
        let mock = bidi_browser_lite::test_support::MockFirefox::start(false)
            .await
            .unwrap();
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = calls.clone();
        mock.bidi().respond_with("script.evaluate", move |params| {
            let wrapped = params["expression"].as_str().unwrap_or_default().starts_with("(async () =>");
            // The agent's code, not the document's stamp read before it
            if params["expression"] != STAMP {
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            if params["expression"] == "Symbol('x')" {
                return evaluate_success(json!({"type": "symbol", "handle": "h1"}));
            }
            match wrapped {
                true => evaluate_success(json!({"type": "number", "value": 42})),
                false => json!({"type": "success", "result": {"type": "exception", "realm": "r1",
                    "exceptionDetails": {"text": "SyntaxError: await is only valid in async functions, async generators and modules",
                    "lineNumber": 0, "columnNumber": 0, "exception": {"type": "error"}, "stackTrace": {"callFrames": []}}}}),
            }
        });
        mock.bidi().respond_with("script.callFunction", |_| {
            evaluate_success(json!({"type": "string", "value": "Symbol(x)"}))
        });
        let handler = ts::handler(&mock);
        let evaluate = |expression: &str| {
            let call = ts::call("evaluate_js", json!({"expression": expression}));
            crate::backend::bidi::tools::evaluate_js(call, &handler)
        };
        let symbol: Value =
            serde_json::from_str(&ts::text(&evaluate("Symbol('x')").await.unwrap())).unwrap();
        assert_eq!(
            (symbol["type"].as_str(), symbol["description"].as_str()),
            (Some("symbol"), Some("Symbol(x)"))
        );
        let awaited: Value =
            serde_json::from_str(&ts::text(&evaluate("await f()").await.unwrap())).unwrap();
        assert_eq!(awaited["value"], 42);
        let padding = " ".repeat(crate::util::top_level_await::MAX_PARSED_LEN);
        let before = calls.load(std::sync::atomic::Ordering::SeqCst);
        let error = evaluate(&format!("{padding} await f()")).await.unwrap_err();
        let error = error.to_string();
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst) - before, 1);
        assert!(
            error.contains("await is only valid") && error.contains("over 64 KB"),
            "{error}"
        );
        ts::stop(&handler).await;
    }

    /// AUD-EV-25 (Firefox): code with a top-level `return` (or a `let`,
    /// `const` or `class`) runs as a function: as a script Firefox refused
    /// it ("return not in function").
    #[tokio::test]
    async fn top_level_returns_run_as_a_function() {
        use super::super::test_support::{self as ts, evaluate_success};
        // Given a page answering wrapped code with 10, anything else with
        // the error a script's `return` gives
        let mock = bidi_browser_lite::test_support::MockFirefox::start(false)
            .await
            .unwrap();
        mock.bidi().respond_with("script.evaluate", |params| {
            match params["expression"].as_str().unwrap_or_default().starts_with("(async () =>") {
                true => evaluate_success(json!({"type": "number", "value": 10})),
                false => json!({"type": "success", "result": {"type": "exception", "realm": "r1",
                    "exceptionDetails": {"text": "SyntaxError: return not in function",
                    "lineNumber": 0, "columnNumber": 0, "exception": {"type": "error"}, "stackTrace": {"callFrames": []}}}}),
            }
        });
        let handler = ts::handler(&mock);
        // When code returning from a block runs
        let args = json!({"expression": "{ const a = 5; return a * 2 }"});
        let call = ts::call("evaluate_js", args);
        let reply = crate::backend::bidi::tools::evaluate_js(call, &handler).await;
        // Then it answers its value
        assert_eq!(ts::json_of(&reply.unwrap())["value"], 10);
        ts::stop(&handler).await;
    }

    /// AUD-EV-24 (Firefox): with a timeout_ms past what one command waits,
    /// the command does not await the promise: it is awaited after, called
    /// on to hand itself back, and its handle is released.
    #[tokio::test]
    async fn a_long_timeout_awaits_the_promise_after_the_command() {
        use super::super::test_support::{self as ts, evaluate_success};
        // Given a page where the code returns a promise that settles to 7
        let mock = bidi_browser_lite::test_support::MockFirefox::start(false)
            .await
            .unwrap();
        let promise = json!({"type": "promise", "handle": "p1"});
        mock.bidi().respond_with("script.evaluate", move |_| {
            evaluate_success(promise.clone())
        });
        mock.bidi().respond_with("script.callFunction", |_| {
            evaluate_success(json!({"type": "number", "value": 7}))
        });
        let handler = ts::handler(&mock);
        // When evaluate_js runs it with 20 s to wait
        let args = json!({"expression": "slow()", "timeout_ms": 20_000});
        let call = ts::call("evaluate_js", args);
        let reply = crate::backend::bidi::tools::evaluate_js(call, &handler).await;
        // Then the reply is the settled value
        assert_eq!(ts::json_of(&reply.unwrap())["value"], 7);
        // And the command did not await it: the promise was awaited after
        let sent = |method: &str| mock.bidi().commands_named(method);
        let evaluated = sent("script.evaluate");
        assert_eq!(evaluated.last().unwrap().params["awaitPromise"], false);
        let awaited = sent("script.callFunction");
        let awaited = &awaited.last().unwrap().params;
        assert_eq!(awaited["this"], json!({"handle": "p1"}));
        assert_eq!(awaited["awaitPromise"], true);
        // And the promise's handle was released
        let disowned = sent("script.disown");
        assert!(
            disowned
                .iter()
                .any(|c| c.params["handles"] == json!(["p1"]))
        );
        ts::stop(&handler).await;
    }

    /// AUD-EV-24 (Firefox): a timeout_ms shorter than one command's wait
    /// bounds the command, and the error says how long it waited.
    #[tokio::test]
    async fn a_short_timeout_bounds_the_command() {
        use super::super::test_support::{self as ts, evaluate_success};
        // Given a page that answers the code after 1 s
        let start = || async {
            let started = bidi_browser_lite::test_support::MockFirefox::start(false).await;
            started.unwrap()
        };
        let mock = crate::handler::cdp_domains::tests::on_own_runtime(start);
        mock.bidi().respond_with("script.evaluate", |params| {
            if params["expression"] == "slow()" {
                std::thread::sleep(Duration::from_secs(1));
            }
            evaluate_success(json!({"type": "number", "value": 1}))
        });
        let handler = ts::handler(mock);
        // When evaluate_js waits 100 ms for it
        let args = json!({"expression": "slow()", "timeout_ms": 100});
        let call = ts::call("evaluate_js", args);
        let error = crate::backend::bidi::tools::evaluate_js(call, &handler).await;
        // Then it fails saying how long it waited, and how to free the tab
        let error = error.unwrap_err().to_string();
        assert!(error.starts_with("no result after 100 ms: "), "{error}");
        assert!(error.contains("close_tab"), "{error}");
        ts::stop(&handler).await;
    }

    /// Firefox: a move whose document request failed (`network.fetchError`
    /// of a navigation, before the move answered) fails with its error and
    /// URL; a failed request of the page's own (no navigation), or none,
    /// is no failure of the move.
    #[tokio::test]
    async fn a_moves_failed_document_is_its_failure() {
        let fetch_error = |navigation: Value| {
            let params = json!({"navigation": navigation, "errorText": "NS_ERROR_CONNECTION_REFUSED", "request": {"request": "1", "url": "http://127.0.0.1:9/"}});
            Ok(bidi_browser_lite::WsResponse {
                method: Some("network.fetchError".into()),
                params: Some(params),
                ..Default::default()
            })
        };
        let failed = |events: Vec<_>| async move {
            let mut events =
                tokio_stream::StreamExt::chain(tokio_stream::iter(events), tokio_stream::pending());
            document_failed(&mut events).await.map(|e| e.to_string())
        };
        assert_eq!(
            failed(vec![fetch_error(json!("nav-1"))]).await.as_deref(),
            Some("Navigation failed: NS_ERROR_CONNECTION_REFUSED (http://127.0.0.1:9/)")
        );
        assert_eq!(failed(vec![fetch_error(Value::Null)]).await, None);
        assert_eq!(failed(Vec::new()).await, None);
    }

    /// #276 (Firefox): code that navigates the page while the command
    /// awaits its promise fails saying so as the tab's new document
    /// commits: after a form's submit() Firefox left `script.evaluate`
    /// unanswered, and the call said after the timeout that the code had
    /// not finished. A move within the document does not count (a frame's
    /// events are not the tab's: `Tab::on_module`).
    #[tokio::test]
    async fn a_document_committed_while_awaiting_is_said() {
        use tokio_stream::StreamExt;
        let event = |method: &str| {
            Ok(bidi_browser_lite::WsResponse {
                method: Some(method.into()),
                ..Default::default()
            })
        };
        let events = |methods: &[&str]| {
            let listed: Vec<_> = methods.iter().map(|m| event(m)).collect();
            tokio_stream::iter(listed).chain(tokio_stream::pending())
        };
        let stuck = std::future::pending::<Result<i32, BackendError>>;
        let kept = std::future::pending::<()>;
        // Given code that never answers, When the tab's document commits
        let committed = [
            "browsingContext.navigationStarted",
            "browsingContext.navigationCommitted",
        ];
        let outcome = unless_left(events(&committed), kept(), stuck()).await;
        // Then it fails saying the page navigated
        assert_eq!(outcome.unwrap_err().to_string(), evaluation::NAVIGATED);
        // And a move within the document, or a load, does not end it
        let same = [
            "browsingContext.historyUpdated",
            "browsingContext.fragmentNavigated",
            "browsingContext.load",
        ];
        let waiting = unless_left(events(&same), kept(), stuck());
        assert!(
            tokio::time::timeout(Duration::from_millis(50), waiting)
                .await
                .is_err()
        );
        // And a reply that came first wins
        let answered = unless_left(events(&committed), kept(), async { Ok(1) }).await;
        assert_eq!(answered.unwrap(), 1);
    }

    /// #281 (Firefox): `history.back()` to a page kept in the back-forward
    /// cache starts a navigation that commits nothing: once a navigation
    /// started, the call also ends when the tab's document is no longer
    /// the code's, and only then.
    #[tokio::test]
    async fn a_document_replaced_without_a_commit_is_said() {
        use tokio_stream::StreamExt;
        let started = || {
            let event = bidi_browser_lite::WsResponse {
                method: Some("browsingContext.navigationStarted".into()),
                ..Default::default()
            };
            tokio_stream::iter([Ok(event)]).chain(tokio_stream::pending())
        };
        let stuck = std::future::pending::<Result<i32, BackendError>>;
        // Given code that never answers, When a navigation starts and the
        // document is replaced
        let outcome = unless_left(started(), std::future::ready(()), stuck()).await;
        // Then it fails saying the page navigated
        assert_eq!(outcome.unwrap_err().to_string(), evaluation::NAVIGATED);
        // And while the document stays, the call waits
        let kept = unless_left(started(), std::future::pending(), stuck());
        let waited = tokio::time::timeout(Duration::from_millis(50), kept).await;
        assert!(waited.is_err());
        // And without a navigation, the document is not looked at
        let quiet = tokio_stream::pending();
        let unasked = unless_left(quiet, std::future::ready(()), stuck());
        let waited = tokio::time::timeout(Duration::from_millis(50), unasked).await;
        assert!(waited.is_err());
    }

    /// #281 (Firefox): a document is replaced once the tab's document has
    /// another stamp (or none); never without a stamp to compare.
    #[tokio::test]
    async fn a_replaced_document_has_another_stamp() {
        use super::super::test_support::evaluate_success;
        // Given a tab whose document reads stamp 2
        let mock = bidi_browser_lite::test_support::MockFirefox::start(false)
            .await
            .unwrap();
        mock.bidi().respond_with("script.evaluate", |params| {
            match params["expression"].as_str() {
                Some(READ_STAMP) => evaluate_success(json!({"type": "string", "value": "2"})),
                _ => evaluate_success(json!({"type": "undefined"})),
            }
        });
        let handler = super::super::test_support::handler(&mock);
        let session = handler.firefox(None).await.unwrap();
        let tab = session.tab(None).await.unwrap().1.tab;
        let bounded = |future| tokio::time::timeout(Duration::from_millis(300), future);
        // When the code's document was stamped 1, Then it was replaced
        assert!(bounded(replaced(&tab, Some("1"))).await.is_ok());
        // And when it was stamped 2, or not at all, it was not
        assert!(bounded(replaced(&tab, Some("2"))).await.is_err());
        assert!(bounded(replaced(&tab, None)).await.is_err());
        super::super::test_support::stop(&handler).await;
    }

    /// A `script.evaluate` responder for a document stamped 1765.5, whose
    /// other evaluations get `answer`.
    fn stamped(answer: Value) -> impl Fn(&Value) -> Value + Send + Sync + 'static {
        use super::super::test_support::evaluate_success;
        move |params| match params["expression"].as_str() {
            Some(STAMP) => evaluate_success(json!({"type": "string", "value": "1765.5"})),
            _ => answer.clone(),
        }
    }

    /// #276 (Firefox): the agent's code only runs in the document the tab
    /// showed when it was sent: a guard after its head (a hashbang line,
    /// the directive prologue: #280) compares the document's stamp with
    /// the one read just before, so Firefox's retry of a command a
    /// navigation interrupted (`remote.retry-on-abort`) throws instead of
    /// running the code again in the next document; the guard's error is a
    /// navigation. Without a stamp (a privileged page) the code runs as
    /// written.
    #[tokio::test]
    async fn the_code_only_runs_in_the_document_it_was_sent_to() {
        use super::super::test_support::{self as ts, evaluate_success};
        // Given a page whose document is stamped 1765.5
        let mock = bidi_browser_lite::test_support::MockFirefox::start(false)
            .await
            .unwrap();
        let code_answers = evaluate_success(json!({"type": "number", "value": 1}));
        mock.bidi()
            .respond_with("script.evaluate", stamped(code_answers));
        let handler = ts::handler(&mock);
        let sent = |code: &str| {
            let call = ts::call("evaluate_js", json!({"expression": code}));
            let mock = &mock;
            let handler = &handler;
            async move {
                let outcome = crate::backend::bidi::tools::evaluate_js(call, handler).await;
                let last = mock
                    .bidi()
                    .commands_named("script.evaluate")
                    .last()
                    .unwrap()
                    .params
                    .clone();
                (outcome.map(|_| ()).map_err(|e| e.to_string()), last)
            }
        };
        let guard = format!("if (document['{STAMP_KEY}'] !== '1765.5') throw '{OTHER_DOCUMENT}';");
        // When evaluate_js runs code, with and without a head
        let (outcome, plain) = sent("1").await;
        assert!(outcome.is_ok(), "{outcome:?}");
        let (_, strict) = sent("'use strict'; x = 1").await;
        // Then the guard comes first, or after the head, in the tab
        assert_eq!(plain["expression"], format!("{guard}\n1"));
        assert_eq!(plain["target"], json!({"context": "ctx-0"}));
        assert_eq!(
            strict["expression"],
            format!("'use strict';\n{guard}\n x = 1")
        );
        // And the guard's error, in another document, is a navigation
        let thrown = json!({"type": "success", "result": {"type": "exception", "realm": "r2",
            "exceptionDetails": {"text": OTHER_DOCUMENT, "lineNumber": 0,
            "columnNumber": 0, "exception": {"type": "string", "value": OTHER_DOCUMENT},
            "stackTrace": {"callFrames": []}}}});
        mock.bidi().respond_with("script.evaluate", stamped(thrown));
        let (outcome, _) = sent("1").await;
        assert_eq!(outcome.unwrap_err(), evaluation::NAVIGATED);
        // And without a stamp the code runs as written
        mock.bidi().respond_with("script.evaluate", |_| {
            evaluate_success(json!({"type": "number", "value": 1}))
        });
        let (_, unstamped) = sent("1").await;
        assert_eq!(unstamped["expression"], "1");
        ts::stop(&handler).await;
    }

    /// #280 (Firefox): the guard reads the stamp through `document`, which
    /// a script cannot redeclare, by a name no declaration can take, and
    /// throws a string: code declaring a function named `performance`,
    /// `String` or `Error` replaced what the guard used before its first
    /// statement ran. It goes after a hashbang line, which only counts
    /// first.
    #[test]
    fn the_guard_reads_nothing_the_code_can_declare() {
        // Given code opening with a hashbang line
        let text = "#!/usr/bin/env node\n40 + 2";
        let prologue = crate::util::js::async_form(text).prologue;
        // When it is guarded
        let guarded = guarded(Code { text, prologue }, "1765.5");
        // Then the hashbang line stays first, the guard after it
        let guard = format!("if (document['{STAMP_KEY}'] !== '1765.5') throw '{OTHER_DOCUMENT}';");
        assert_eq!(guarded, format!("#!/usr/bin/env node\n{guard}\n\n40 + 2"));
        // And the guard and the stamp keep the stamp under the same key
        for read in [guard.as_str(), STAMP, READ_STAMP] {
            assert!(read.contains(&format!("'{STAMP_KEY}'")), "{read}");
        }
        // And the guard names no other global
        for global in ["performance", "String", "Error"] {
            assert!(!guard.contains(global), "{guard}");
        }
    }

    /// AUD-EV-06 (Firefox): an evaluation without a result in time says
    /// what may be going on and how to get the tab back.
    #[test]
    fn evaluation_timeout_is_explained() {
        let error = evaluation_error(&BidiError::Timeout {
            method: "script.evaluate".into(),
            timeout: std::time::Duration::from_secs(10),
        })
        .to_string();
        assert!(error.contains("no result after 10 s"), "{error}");
        assert!(error.contains("close_tab"), "{error}");
        let other = evaluation_error(&BidiError::Disconnected).to_string();
        assert!(other.contains("connection to Firefox dropped"), "{other}");
    }

    /// #360 (Firefox): about:blank, which the tab shows for a moment as a
    /// navigation to another site changes its process, is not where it
    /// went: the page reached after it is.
    #[tokio::test]
    async fn a_moment_on_about_blank_is_not_where_the_tab_went() {
        use super::super::test_support as ts;
        use std::sync::atomic::{AtomicUsize, Ordering};
        // Given a tab that shows about:blank for three polls, then a page
        let mock = bidi_browser_lite::test_support::MockFirefox::start(false)
            .await
            .unwrap();
        let polls = AtomicUsize::new(0);
        let handler = ts::handler(&mock);
        let session = handler.firefox(None).await.unwrap();
        let (_, tab) = session.tab(None).await.unwrap();
        mock.bidi()
            .respond_with("browsingContext.getTree", move |_| {
                let url = match polls.fetch_add(1, Ordering::SeqCst) {
                    0..3 => "about:blank",
                    _ => "http://b/next",
                };
                json!({"contexts": [{"context": "ctx-0", "url": url, "children": null}]})
            });
        // When it is watched from the page it leaves
        let reached = moved_from(&tab.tab, Some("http://a/leaving")).await;
        // Then the page is where it went
        assert_eq!(reached, "http://b/next");
        ts::stop(&handler).await;
    }

    /// BID-18: capture_screenshot maps format, quality and origin.
    #[test]
    fn screenshot_maps_format_and_origin() {
        let png = screenshot_params(
            "C",
            &ShotRequest {
                format: "png",
                quality: None,
                full_page: false,
                clip: None,
            },
        );
        assert_eq!(
            png,
            json!({"context": "C", "origin": "viewport", "format": {"type": "image/png"}})
        );
        let jpeg = screenshot_params(
            "C",
            &ShotRequest {
                format: "jpeg",
                quality: Some(80),
                full_page: true,
                clip: Some((0.0, 0.0, 800.0, 16384.0)),
            },
        );
        assert_eq!(jpeg["origin"], "document");
        assert_eq!(
            jpeg["clip"],
            json!({"type": "box", "x": 0.0, "y": 0.0, "width": 800.0, "height": 16384.0})
        );
        assert_eq!(
            jpeg["format"],
            json!({"type": "image/jpeg", "quality": 0.8})
        );
    }

    /// #250 (Firefox): a dialog one of the tab's frames opens ends the
    /// race at once (Firefox names the frame's context in the event, not
    /// the tab's); another tab's dialog does not.
    #[tokio::test]
    async fn a_dialog_of_a_frame_ends_the_race() {
        use super::super::test_support as ts;
        // Given a tab holding a frame, and another tab
        let mock = bidi_browser_lite::test_support::MockFirefox::start(false)
            .await
            .unwrap();
        mock.bidi().respond_with("browsingContext.getTree", |_| {
            json!({"contexts": [{"context": "ctx-0", "children": [{"context": "frame-1", "children": []}]}]})
        });
        let handler = ts::handler(&mock);
        let session = handler.firefox(None).await.unwrap();
        let (_, tab) = session.tab(None).await.unwrap();
        let alert = |context: &str| json!({"context": context, "type": "alert", "message": "hi", "handler": "ignore"});
        for (context, ends) in [("frame-1", true), ("other-tab", false)] {
            // When a command that never answers races a dialog of that context
            let opening = async {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                mock.bidi()
                    .emit("browsingContext.userPromptOpened", alert(context));
            };
            let raced = race_prompt(&tab.tab, std::future::pending::<()>());
            let raced = tokio::time::timeout(std::time::Duration::from_millis(500), raced);
            let (raced, ()) = tokio::join!(raced, opening);
            // Then the frame's dialog ends it, and the other tab's does not
            match raced {
                Ok(Err(Interruption::Dialog(dialog))) => {
                    assert!(ends, "{context}");
                    assert_eq!(dialog.message, "hi");
                }
                Err(_) => assert!(!ends, "{context}: not ended by the dialog"),
                Ok(_) => panic!("{context}: the command answered"),
            }
        }
        ts::stop(&handler).await;
    }

    /// #253 (Firefox): a history move names the navigation Firefox
    /// announced for it (whose request holds the document's status), the
    /// last one when a redirect started another; an entry of the same
    /// document announces none.
    #[tokio::test]
    async fn a_history_move_names_its_navigation() {
        let event = |method: &str, navigation: &str| {
            Ok(bidi_browser_lite::WsResponse {
                method: Some(method.to_string()),
                params: Some(
                    json!({"context": "ctx-0", "navigation": navigation, "url": "http://a/"}),
                ),
                ..Default::default()
            })
        };
        // Given the events of a move, of a redirected one, and of a same-document one
        let moved = vec![
            event("browsingContext.navigationStarted", "n1"),
            event("browsingContext.navigationCommitted", "n1"),
            event("browsingContext.load", "n1"),
        ];
        let redirected = vec![
            event("browsingContext.navigationStarted", "n1"),
            event("browsingContext.navigationStarted", "n2"),
        ];
        let same_document = vec![event("browsingContext.historyUpdated", "n9")];
        // When the navigation each announced is read
        let seen = async |events: Vec<_>| navigation_seen(&mut tokio_stream::iter(events)).await;
        // Then it is its last one, and none for the same document
        assert_eq!(seen(moved).await.as_deref(), Some("n1"));
        assert_eq!(seen(redirected).await.as_deref(), Some("n2"));
        assert_eq!(seen(same_document).await, None);
        // And the page tells the status of a same-document move
        assert!(crate::util::js::DOCUMENT_STATUS.contains("responseStatus"));
    }
}
