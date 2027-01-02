//! The Firefox implementation of the tools. Each function parses the same
//! arguments as the Chrome tool (one schema per tool) and answers in the same
//! shape where the protocols allow it.

use super::debugger::{
    self, Replacing, race_held, race_input, unless_held, unless_paused, unless_paused_replacing,
};
use super::page;
use super::session::FirefoxSession;
use crate::backend::BackendError;
use crate::backend::BrowserKind;
use crate::handler::audit::AuditPageTool;
use crate::handler::cdp_domains::custom::get_custom_events::GetCustomEventsTool;
use crate::handler::cdp_domains::input::click_element::{
    Acted, ClickElementTool, ClickOptions, PointCheck, Reached, clicked_reply, ready_point,
};
use crate::handler::cdp_domains::input::drag::{
    DRAG_STEP_PAUSE, DragBlocked, DragTool, Dragged, drag_path, dragged_reply, past_threshold,
};
use crate::handler::cdp_domains::input::fill_form::{FillFormTool, FormOps};
use crate::handler::cdp_domains::input::fill_input::{FillInputTool, FillOps, Filled, fill_with};
use crate::handler::cdp_domains::input::gesture::unless_missed;
use crate::handler::cdp_domains::input::hover::{HoverTool, hovered_reply};
use crate::handler::cdp_domains::input::keys::{Key, Modifier};
use crate::handler::cdp_domains::input::point::{self, Aim};
use crate::handler::cdp_domains::input::press_key::{
    NO_KEY_PRESSED, PressKeyTool, focused, nothing_pressed, pressed_reply,
};
use crate::handler::cdp_domains::input::upload_file::UploadFileTool;
use crate::handler::cdp_domains::log::get_console_logs::GetConsoleLogsTool;
use crate::handler::cdp_domains::network::get_network_logs::{self, GetNetworkLogsTool};
use crate::handler::cdp_domains::page::capture_screenshot::{self, CaptureScreenshotTool};
use crate::handler::cdp_domains::page::emulate::EmulateTool;
use crate::handler::cdp_domains::page::navigate::{Destination, HistoryStep, NavigateTool};
use crate::handler::cdp_domains::page::reload::ReloadTool;
use crate::handler::cdp_domains::page::save_pdf::{SavePdfTool, printed_pages};
use crate::handler::cdp_domains::page::scroll::ScrollTool;
use crate::handler::cdp_domains::page::wait_for::{WaitForTool, checked};
use crate::handler::cdp_domains::runtime::evaluate_js::EvaluateJsTool;
use crate::handler::cdp_domains::runtime::find_in_snapshot::FindInSnapshotTool;
use crate::handler::cdp_domains::runtime::inspect_dom::InspectDomTool;
use crate::handler::cdp_domains::runtime::snapshot::SnapshotTool;
use crate::handler::chrome_instance::registry::AnySession;
use crate::handler::chrome_instance::tab_registry::NewTab;
use crate::handler::chrome_instance::{
    close_instance, list_tabs, open_instance, open_tab, switch_tab,
};
use crate::handler::interruption::{Blockable, Interruption};
use crate::handler::navigation::{LoginAnswer, NavigationOutcome, document_response};
use crate::handler::{McpHandler, NetworkRequest, TargetArgs, debugging, evaluation, parse_args};
use crate::util::charset;
use crate::util::js::FillMode;
use crate::util::sync::{read, write};
use bidi_browser_lite::Tab;
use rust_mcp_sdk::schema::{CallToolError, CallToolRequestParams, CallToolResult};
use serde_json::{Value, json};
use std::sync::Arc;

type ToolResult = Result<CallToolResult, CallToolError>;

fn text(value: impl Into<String>) -> CallToolResult {
    CallToolResult::text_content(vec![value.into().into()])
}

/// The session and tab a call addresses, refused while a JavaScript dialog
/// is open on the tab (as on Chrome).
pub(crate) async fn target(
    handler: &McpHandler,
    ids: &TargetArgs,
) -> Result<(Arc<FirefoxSession>, String, super::session::FirefoxTab), CallToolError> {
    let session = handler.firefox(ids.instance_id.as_deref()).await?;
    let (id, tab) = session.tab(ids.tab_id.as_deref()).await?;
    let open = tab.dialog.lock().await.open.clone();
    if let Some(dialog) = open {
        return Err(CallToolError::from_message(dialog.blocking()));
    }
    Ok((session, id, tab))
}

/// [`target`] acting on the element `at` names: in the frame of another
/// origin it is inside (`f2e5`, `f2 >>> css`), if any (see
/// `handler::frames`). A bare frame (`f2`) is no element.
pub(crate) async fn target_at(
    handler: &McpHandler,
    ids: &TargetArgs,
    at: Option<&str>,
) -> Result<(Arc<FirefoxSession>, String, super::session::FirefoxTab), CallToolError> {
    let inside = at.and_then(crate::handler::frames::in_frame);
    if let (Some(inside), Some(selector)) = (&inside, at) {
        inside.element(selector)?;
    }
    let (session, id, tab) = target(handler, ids).await?;
    let Some(inside) = inside else {
        return Ok((session, id, tab));
    };
    let tab = super::frames::enter_frame(tab, &session.frames, &id, inside.frame).await?;
    Ok((session, id, tab))
}

/// `handle_dialog`: `browsingContext.handleUserPrompt` on the tab.
pub(crate) async fn handle_dialog(
    params: CallToolRequestParams,
    handler: &McpHandler,
) -> ToolResult {
    use crate::handler::cdp_domains::page::handle_dialog::HandleDialogTool;
    let args: HandleDialogTool = parse_args(params)?;
    let session = handler.firefox(args.instance_id.as_deref()).await?;
    let (id, tab) = session.tab(args.tab_id.as_deref()).await?;
    // Read first: closing it makes Firefox announce it closed.
    let asked = crate::handler::dialogs::Asked::read(&tab.dialog).await;
    let dialog = asked.dialog.clone();
    let prompt = prompt_params(&tab.tab, &args, dialog.as_ref());
    let leaving = crate::handler::dialogs::leaving(args.accept, dialog.as_ref());
    let before = match leaving {
        true => page::url_now(&tab.tab).await,
        false => None,
    };
    // Subscribed first: the navigation can commit before the reply is read.
    let events = tab.tab.on_module("browsingContext");
    let reply = page::command(&tab.tab, "browsingContext.handleUserPrompt", prompt).await;
    asked.forget(&tab.dialog).await;
    if let Err(e) = reply {
        return Err(prompt_refused(e));
    }
    let on = Replacing {
        id: &id,
        tab: &tab.tab,
        local: handler.flags.local,
    };
    let left = match leaving {
        true => Some(left(&session, on, events, before.as_deref()).await?),
        false => None,
    };
    let next = next_dialog(&session, &id, &tab).await;
    let named = (dialog.as_ref(), next.as_ref());
    Ok(match left {
        Some((reached, wait)) => {
            crate::handler::dialogs::handled_leaving(named, reached.as_deref(), wait)
        }
        None => crate::handler::dialogs::handled(args.accept, named),
    })
}

/// Where tab `on`, at URL `before`, ended once an accepted `beforeunload`
/// let it go ([`left_to`], [`arrived`]), and the wait for it. The tab is
/// followed from then on.
async fn left(
    session: &FirefoxSession,
    on: Replacing<'_>,
    events: impl tokio_stream::Stream<
        Item = bidi_browser_lite::BidiResult<bidi_browser_lite::WsResponse>,
    > + Unpin,
    before: Option<&str>,
) -> Result<(Option<String>, std::time::Duration), BackendError> {
    let wait = crate::handler::dialogs::leave_wait(on.local);
    let reached = left_to(on.tab, events, before, wait).await;
    arrived(session, on, reached.as_deref()).await?;
    session.followed(on.id).begin().await;
    Ok((reached, wait))
}

/// The dialog `tab` (its MCP `id`) opened as the one before it closed, if
/// any (`dialogs::opened_next`). A handler paused in the debugger goes no
/// further: it is not waited for.
async fn next_dialog(
    session: &FirefoxSession,
    id: &str,
    tab: &super::session::FirefoxTab,
) -> Option<crate::handler::dialogs::OpenDialog> {
    let page = crate::handler::settle::Page::Firefox(tab.tab.clone());
    let free = async {
        tokio::select! {
            () = page.answers() => {}
            () = super::debugger::until_paused(session, id) => {}
        }
    };
    crate::handler::dialogs::opened_next(&tab.dialog, free).await
}

/// Why Firefox refused `browsingContext.handleUserPrompt`.
fn prompt_refused(error: BackendError) -> CallToolError {
    if error.to_string().contains("no such alert") {
        return CallToolError::from_message(crate::handler::dialogs::NO_DIALOG);
    }
    error.into()
}

/// Lists tab `on` at the URL `reached` once an accepted `beforeunload` let
/// it go (a history move announces no URL: `list_tabs` gave the page
/// left), and with `--local` fails when that is no local address, the tab
/// sent back to about:blank: the call the dialog held (`navigate`,
/// `reload`) ended without checking it (#360).
async fn arrived(
    session: &FirefoxSession,
    on: Replacing<'_>,
    reached: Option<&str>,
) -> Result<(), BackendError> {
    let Some(landed) = reached else {
        return Ok(());
    };
    if let Some(tab) = write(&session.tabs).tabs.get_mut(on.id) {
        tab.url = landed.to_string();
    }
    if crate::handler::navigation::left_local(on.local, landed) {
        return Err(super::debugger::sent_back(session, on, landed).await);
    }
    Ok(())
}

/// `browsingContext.handleUserPrompt`'s parameters answering `dialog` on
/// `tab` as `args` say.
fn prompt_params(
    tab: &bidi_browser_lite::Tab,
    args: &crate::handler::cdp_domains::page::handle_dialog::HandleDialogTool,
    dialog: Option<&crate::handler::dialogs::OpenDialog>,
) -> Value {
    let mut prompt = json!({"context": tab.context_id(), "accept": args.accept});
    let text = args.prompt_text.as_deref();
    if let Some(text) = crate::handler::dialogs::prompt_answer(args.accept, text, dialog) {
        prompt["userText"] = json!(text);
    }
    prompt
}

/// The URL `tab` reached once an accepted `beforeunload` let it go (at
/// URL `before`), within `wait` (`dialogs::leave_wait`): Firefox answers before
/// the navigation commits, and a navigation started meanwhile would
/// cancel it (ISSUE-76). A history move commits announcing nothing
/// (`events`): its URL tells (#293).
async fn left_to(
    tab: &bidi_browser_lite::Tab,
    events: impl tokio_stream::Stream<
        Item = bidi_browser_lite::BidiResult<bidi_browser_lite::WsResponse>,
    > + Unpin,
    before: Option<&str>,
    wait: std::time::Duration,
) -> Option<String> {
    tokio::select! {
        reached = crate::handler::dialogs::left_to(events, committed_url, wait) => reached,
        moved = page::moved_from(tab, before) => Some(moved),
    }
}

/// The URL a `browsingContext.navigationCommitted` commits to.
fn committed_url(
    event: bidi_browser_lite::BidiResult<bidi_browser_lite::WsResponse>,
) -> Option<String> {
    let event = event.ok()?;
    (event.method.as_deref() == Some("browsingContext.navigationCommitted"))
        .then(|| event.params?["url"].as_str().map(str::to_string))
        .flatten()
}

pub(crate) fn ids(instance_id: &Option<String>, tab_id: &Option<String>) -> TargetArgs {
    TargetArgs {
        instance_id: instance_id.clone(),
        tab_id: tab_id.clone(),
    }
}

fn check_local(handler: &McpHandler, url: &str) -> Result<(), CallToolError> {
    if handler.flags.local && !crate::handler::is_local_address(url) {
        return Err(CallToolError::from_message(format!(
            "Navigation to '{url}' is blocked. This MCP server is running with --local, which restricts navigation to local addresses only (localhost, 127.0.0.1, 192.168.x.x, or *.local)."
        )));
    }
    Ok(())
}

// ---- page, runtime, input ----

/// `navigate`.
pub(crate) async fn navigate(params: CallToolRequestParams, handler: &McpHandler) -> ToolResult {
    let args: NavigateTool = parse_args(params)?;
    // Bound first: the call's error is not Send, so it must not live across an await.
    let destination = args.destination()?;
    let url = match destination {
        Destination::History(step) => return traverse_history(handler, &args, step).await,
        Destination::Url(url) => url.to_string(),
    };
    check_local(handler, &url)?;
    let (session, id, tab) = target(handler, &ids(&args.instance_id, &args.tab_id)).await?;
    let script = args.init_script.as_deref();
    super::init_script::set(&tab, script).await?;
    let local = handler.flags.local;
    // One that leaves the page as it is forgets nothing that is paused there.
    let navigation = Box::pin(async {
        let outcome = unless_auth(&tab, page::navigate(&tab.tab, &url, local)).await?;
        unless_download(&tab, outcome, &url).await
    });
    let on = Replacing {
        id: &id,
        tab: &tab.tab,
        local,
    };
    let call = ("navigate", Some(&*url));
    let outcome = unless_paused_replacing(&session, on, call, navigation).await?;
    let status = document_status(&tab, &outcome).await;
    let outcome = outcome.with_status(status);
    let outcome = outcome.noting(tab.init_script.lock().await.note(script));
    Ok(outcome.reply(&format!("Navigated to {}.", outcome.url), Some(&id)))
}

/// `outcome`, of a navigation of `tab` to `url`, with the HTTP status of its
/// page. A URL Firefox downloads has none, and fails ([`unless_download`]).
pub(super) async fn with_page(
    tab: &super::session::FirefoxTab,
    outcome: NavigationOutcome,
    url: &str,
) -> Result<NavigationOutcome, BackendError> {
    let outcome = unless_download(tab, outcome, url).await?;
    let status = document_status(tab, &outcome).await;
    Ok(outcome.with_status(status))
}

/// `outcome`, of a navigation of `tab` to `url`, which fails when Firefox
/// downloads that: a page that is shown is no download, though it may start
/// one.
async fn unless_download(
    tab: &super::session::FirefoxTab,
    outcome: NavigationOutcome,
    url: &str,
) -> Result<NavigationOutcome, BackendError> {
    if outcome.document.is_none() && became_download(tab, &outcome, url).await {
        return Err(BackendError::Navigation {
            reason: crate::handler::navigation::DOWNLOAD.to_string(),
            url: url.to_string(),
        });
    }
    Ok(outcome)
}

/// `navigate` with `history`: one entry back or forward, reported like a
/// URL navigation.
async fn traverse_history(
    handler: &McpHandler,
    args: &NavigateTool,
    step: HistoryStep,
) -> ToolResult {
    let (session, id, tab) = target(handler, &ids(&args.instance_id, &args.tab_id)).await?;
    let script = args.init_script.as_deref();
    super::init_script::set(&tab, script).await?;
    // The entry may be one a redirect left on a remote address.
    let local = handler.flags.local;
    // A page that now asks for HTTP authentication fails it (#295).
    let traversal = unless_auth(&tab, page::traverse(&tab.tab, step));
    let traversal = page::stay_local_after(&tab.tab, local, traversal);
    let on = Replacing {
        id: &id,
        tab: &tab.tab,
        local,
    };
    let call = ("navigate", None);
    let outcome = unless_paused_replacing(&session, on, call, traversal).await?;
    let status = document_status(&tab, &outcome).await;
    let outcome = outcome.with_status(status);
    let outcome = outcome.noting(tab.init_script.lock().await.note(script));
    Ok(outcome.reply(&format!("{} {}.", step.went(), outcome.url), Some(&id)))
}

/// How often a navigation checks whether its page asked for HTTP
/// authentication ([`unless_auth`]).
const AUTH_POLL: std::time::Duration = std::time::Duration::from_millis(25);

/// How long a navigation whose login prompt the server closed has to end,
/// on the page that asked for it, before it fails ([`unless_auth`]).
const CLOSED_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// Runs `navigation` on `tab` unless its page, or the proxy, asks for a
/// login first: Firefox then shows its prompt and the navigation waits for
/// it (30 s, then "Navigated to" the previous page); it fails at once
/// instead, with the challenge and the URL of the request that met it
/// (`network.authRequired`, noted by the pump), as on Chrome. A headless
/// Firefox's prompt is closed (`login_prompt.rs`): the navigation ends first,
/// so the next call finds the tab on the page that asked. A proxy's that
/// `enable_proxy_auth` answers lets it go on, and fails it once it ended if
/// the proxy rejected the credentials: Firefox then shows the proxy's page,
/// or an error of its own for an https URL (#387).
pub(crate) async fn unless_auth<T>(
    tab: &super::session::FirefoxTab,
    navigation: impl std::future::Future<Output = Result<T, BackendError>>,
) -> Result<T, BackendError> {
    let before = tab.network.lock().await.auth_asked();
    let asked = async {
        loop {
            tokio::time::sleep(AUTH_POLL).await;
            let (answer, failure) = match tab.network.lock().await.auth_asked_since(before) {
                Some((asked, request)) => (asked.answer, login_failure(request)),
                None => continue,
            };
            match answer {
                LoginAnswer::ProxyAuth => {}
                LoginAnswer::Prompt => return failure,
                LoginAnswer::Closed => {
                    tokio::time::sleep(CLOSED_WAIT).await;
                    return failure;
                }
            }
        }
    };
    let outcome = tokio::select! {
        biased;
        outcome = navigation => outcome,
        error = asked => return Err(error),
    };
    match tab.network.lock().await.auth_asked_since(before) {
        Some((asked, request)) if asked.fails() => Err(login_failure(request)),
        _ => outcome,
    }
}

/// The failure of the navigation of `request`, which asks for a login.
fn login_failure(request: &NetworkRequest) -> BackendError {
    BackendError::Navigation {
        reason: crate::handler::navigation::login_required(Some(request)),
        url: request.url.clone(),
    }
}

/// How long a navigation that did not reach its URL waits for Firefox to
/// say it became a download.
const DOWNLOAD_WAIT: std::time::Duration = std::time::Duration::from_millis(300);

/// Whether Firefox turned the navigation into a download: its document's
/// response says so, or (a type it saves, with or without
/// Content-Disposition) its `downloadWillBegin` names the navigation.
/// Waited for a moment only when the tab is not on `url`, or its document
/// has no response yet.
async fn became_download(
    tab: &super::session::FirefoxTab,
    outcome: &NavigationOutcome,
    url: &str,
) -> bool {
    let Some(navigation) = outcome.browser.get("navigation").and_then(Value::as_str) else {
        return false;
    };
    let deadline = tokio::time::Instant::now() + DOWNLOAD_WAIT;
    loop {
        let (download, answered) = {
            let network = tab.network.lock().await;
            let document = network.document(navigation);
            let attachment = document.is_some_and(NetworkRequest::is_attachment);
            let answered = document.is_none_or(|d| d.response_status.is_some());
            (attachment || network.is_download(navigation), answered)
        };
        let there = outcome.url == url && answered;
        if download || there || tokio::time::Instant::now() >= deadline {
            return download;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
}

/// The HTTP status of the page `outcome` names: its request's, or the one the
/// page itself tells when the log has no request of it: the navigation loaded
/// none, or the page asked for more since than the log keeps (#469).
pub(super) async fn document_status(
    tab: &super::session::FirefoxTab,
    outcome: &NavigationOutcome,
) -> Option<i64> {
    let request = outcome.document.as_deref();
    let logged = match request {
        Some(request) => tab.network.lock().await.document(request).is_some(),
        None => false,
    };
    if !logged && let Some(status) = page::document_status(&tab.tab, &outcome.url).await {
        return Some(status);
    }
    let document = document_response(&tab.network, request, &outcome.url).await;
    document?.response_status
}

/// `reload`.
pub(crate) async fn reload(params: CallToolRequestParams, handler: &McpHandler) -> ToolResult {
    let args: ReloadTool = parse_args(params)?;
    let (session, id, tab) = target(handler, &ids(&args.instance_id, &args.tab_id)).await?;
    let script = args.init_script.as_deref();
    super::init_script::set(&tab, script).await?;
    // The page's server may now redirect elsewhere.
    let local = handler.flags.local;
    let reload = unless_auth(&tab, page::reload(&tab.tab));
    let reload = page::stay_local_after(&tab.tab, local, reload);
    let on = Replacing {
        id: &id,
        tab: &tab.tab,
        local,
    };
    let outcome = unless_paused_replacing(&session, on, ("reload", None), reload).await?;
    let status = document_status(&tab, &outcome).await;
    let outcome = outcome.with_status(status);
    let outcome = outcome.noting(tab.init_script.lock().await.note(script));
    Ok(outcome.reply("Page reloaded.", Some(&id)))
}

/// Runs tool `name`, which runs page code on the tab `ids` address, failing
/// at once if the page pauses in the debugger meanwhile (`unless_paused`).
async fn on_page(
    handler: &McpHandler,
    (ids, at): (&TargetArgs, Option<&str>),
    name: &str,
    call: impl AsyncFnOnce(&Tab) -> ToolResult,
) -> ToolResult {
    let (session, id, tab) = target_at(handler, ids, at).await?;
    unless_paused(&session, &id, name, call(&tab.tab)).await
}

/// `evaluate_js`: the result in the shared shape.
pub(crate) async fn evaluate_js(params: CallToolRequestParams, handler: &McpHandler) -> ToolResult {
    let args: EvaluateJsTool = parse_args(params)?;
    let wait = args.wait()?;
    let ids = ids(&args.instance_id, &args.tab_id);
    let (session, id, tab) = target(handler, &ids).await?;
    let run = page::Run {
        user_gesture: args.user_gesture == Some(true),
        wait,
    };
    let call = async {
        let error = match page::evaluate_js(&tab.tab, &args.expression, run).await {
            Ok(evaluation) => return Ok(evaluation.reply()),
            Err(error) => error,
        };
        let unfinished = evaluation::is_unfinished(&error.to_string());
        // On the heap, as few calls ask.
        match Box::pin(debugger::paused_here(&session, (&id, &tab.tab))).await {
            Some(paused) if unfinished => Err(CallToolError::from_message(
                evaluation::unfinished_while_paused(wait, &paused),
            )),
            _ => Err(error.into()),
        }
    };
    unless_paused(&session, &id, "evaluate_js", call).await
}

/// `inspect_dom`: same text as on Chrome.
pub(crate) async fn inspect_dom(params: CallToolRequestParams, handler: &McpHandler) -> ToolResult {
    let args: InspectDomTool = parse_args(params)?;
    let (_, _, tab) = target(handler, &ids(&args.instance_id, &args.tab_id)).await?;
    let (before, after) = args.context();
    let expression = crate::util::js::dom_query(args.query.as_deref(), before, after);
    let outcome = page::run_snippet(&tab.tab, &expression).await?;
    let report = crate::util::text::dom_report(&outcome, args.query.as_deref(), before, after);
    Ok(text(report))
}

/// `snapshot`: the same outline and reply as on Chrome.
pub(crate) async fn snapshot(params: CallToolRequestParams, handler: &McpHandler) -> ToolResult {
    let args: SnapshotTool = parse_args(params)?;
    let (session, id, tab) = target(handler, &ids(&args.instance_id, &args.tab_id)).await?;
    let frames = super::frames::FirefoxFrames { page: tab.tab };
    let (selector, depth) = (args.selector.as_deref(), args.depth);
    let of = crate::handler::frames::TabFrames {
        reader: &frames,
        tables: &session.frames,
        tab: &id,
    };
    let outline = of.snapshot(selector, depth);
    args.reply(&unless_held(&session, &id, "snapshot", outline).await?)
}

/// `find_in_snapshot`: the same search and reply as on Chrome.
pub(crate) async fn find_in_snapshot(
    params: CallToolRequestParams,
    handler: &McpHandler,
) -> ToolResult {
    let args: FindInSnapshotTool = parse_args(params)?;
    args.check_arguments()?;
    let (session, id, tab) = target(handler, &ids(&args.instance_id, &args.tab_id)).await?;
    let frames = super::frames::FirefoxFrames { page: tab.tab };
    let search = (args.text.as_deref(), args.regex.as_deref());
    let of = crate::handler::frames::TabFrames {
        reader: &frames,
        tables: &session.frames,
        tab: &id,
    };
    let found = of.find(search);
    args.reply(&unless_held(&session, &id, "find_in_snapshot", found).await?)
}

/// `scroll`: the same JavaScript and reply as on Chrome.
pub(crate) async fn scroll(params: CallToolRequestParams, handler: &McpHandler) -> ToolResult {
    let args: ScrollTool = parse_args(params)?;
    let ids = ids(&args.instance_id, &args.tab_id);
    if args.wheel() {
        let deltas = args.wheel_deltas()?;
        return on_input(handler, ids, args.selector.as_deref(), async |on| {
            let point = on.wheel_point(args.selector.as_deref()).await?;
            let blocked = on.input(page::wheel_at(on.tab, point, deltas)).await?;
            args.wheel_reply(point, deltas, blocked)
        })
        .await;
    }
    on_page(
        handler,
        (&ids, args.selector.as_deref()),
        "scroll",
        async |tab| {
            let outcome = page::run_snippet(tab, &args.expression()).await?;
            args.reply(&outcome)
        },
    )
    .await
}

/// `emulate`: the viewport and device pixel ratio through
/// `browsingContext.setViewport`, the user agent, locale, time zone and
/// geolocation through `emulation.*` (each leaves what it does not give
/// as it was, so calls add up as on Chrome), the other media and the
/// network throttling over the debugger (`emulation.rs`). What Firefox, or
/// this one, cannot emulate fails before anything is changed.
pub(crate) async fn emulate(params: CallToolRequestParams, handler: &McpHandler) -> ToolResult {
    let args: EmulateTool = parse_args(params)?;
    args.check_arguments()?;
    args.check_on_firefox()?;
    let (session, id, tab) = target(handler, &ids(&args.instance_id, &args.tab_id)).await?;
    let mut emulated = super::emulation::state(&session, (&id, &tab)).await;
    if let Some(check) = args.names_check() {
        EmulateTool::names_error(&page::run_snippet(&tab.tab, &check).await?)?;
    }
    super::emulation::media_and_network(&session, (&id, &tab.tab), &args).await?;
    emulate_identity(&session, (&id, &tab), &args).await?;
    let next = emulated.merged(&args);
    *emulated = next.clone();
    drop(emulated);
    let measure = args.measure();
    let measuring = page::run_snippet(&tab.tab, &measure);
    let mut seen = page::ticking(&tab.tab, measuring).await?;
    next.annotate_on_firefox(&args, &mut seen);
    Ok(args.reply(&seen))
}

/// The viewport, user agent, locale, time zone and position of `args`, on
/// tab `id` (all removed on a reset).
async fn emulate_identity(
    session: &FirefoxSession,
    (id, tab): (&str, &super::session::FirefoxTab),
    args: &EmulateTool,
) -> Result<(), BackendError> {
    let context = tab.tab.context_id();
    if let Some(viewport) = args.bidi_viewport(context) {
        page::command(&tab.tab, "browsingContext.setViewport", viewport).await?;
    }
    for (method, params) in args.bidi_overrides(context) {
        page::command(&tab.tab, method, params).await?;
    }
    if args.geolocation.is_some() || args.resets() {
        let held = held_elsewhere(session, (id, tab)).await;
        geolocation_permission(tab, args.geolocation.is_some(), &held).await?;
    }
    Ok(())
}

/// The origins the tabs of `session` other than `own` hold the geolocation
/// permission for while they emulate a position: a reset of `own` leaves
/// them, as the permission is the origin's in their user context, which
/// those tabs share (a page's popup of its site: its position was refused
/// once its opener was reset, found by `emulate_matrix.py`, the family of
/// #306 and #351).
async fn held_elsewhere(
    session: &super::session::FirefoxSession,
    (own, own_tab): (&str, &super::session::FirefoxTab),
) -> Vec<String> {
    let others: Vec<_> = {
        let tabs = read(&session.tabs);
        let others = tabs
            .tabs
            .iter()
            .filter(|(id, tab)| id.as_str() != own && tab.user_context == own_tab.user_context);
        others.map(|(_, tab)| tab.geolocation.clone()).collect()
    };
    let mut held = Vec::new();
    for grants in others {
        held.extend(grants.lock().await.held());
    }
    held
}

/// Grants the geolocation permission of the page's origin (without it the
/// page is asked, and waits), and from now on of each origin the tab goes
/// to (#225: Firefox grants it per origin, see `pump::grant_position`);
/// on a reset, takes every origin granted back to asking, but those
/// another tab still needs (`held`).
async fn geolocation_permission(
    tab: &super::session::FirefoxTab,
    grant: bool,
    held: &[String],
) -> Result<(), BackendError> {
    let origin = page::run_snippet(&tab.tab, "location.origin").await?;
    let origin = origin.as_str().filter(|o| o.starts_with("http"));
    let mut grants = tab.geolocation.lock().await;
    let (state, origins) = if grant {
        grants.emulate(origin);
        ("granted", origin.map(str::to_string).into_iter().collect())
    } else {
        let mut taken = grants.reset();
        taken.extend(
            origin
                .filter(|o| !taken.iter().any(|t| t == o))
                .map(str::to_string),
        );
        taken.retain(|origin| !held.contains(origin));
        ("prompt", taken)
    };
    for origin in origins {
        let params = tab.geolocation_permission(state, &origin);
        page::command(&tab.tab, "permissions.setPermission", params).await?;
    }
    Ok(())
}

/// `save_pdf`: `browsingContext.print`, then the shared delivery. Firefox
/// prints one blank page for ranges past the document's last page, where
/// Chrome refuses (#208): a one-page print of ranges that start after page
/// 1 is checked against the whole document, printed again without them.
pub(crate) async fn save_pdf(params: CallToolRequestParams, handler: &McpHandler) -> ToolResult {
    let args: SavePdfTool = parse_args(params)?;
    let path = args.checked(&handler.upload_roots)?;
    let (_, _, tab) = target(handler, &ids(&args.instance_id, &args.tab_id)).await?;
    let mut print = args.bidi_params(tab.tab.context_id());
    let printed = page::command(&tab.tab, "browsingContext.print", print.clone()).await?;
    let data = printed["data"].as_str();
    if args.may_select_nothing() && printed_pages(data) == Some(1) {
        if let Some(params) = print.as_object_mut() {
            params.remove("pageRanges");
        }
        let whole = page::command(&tab.tab, "browsingContext.print", print).await?;
        let pages = printed_pages(whole["data"].as_str());
        if pages.is_some_and(|pages| args.past_the_end(pages)) {
            return Err(args.nothing_to_print(pages));
        }
    }
    args.deliver(data, path).await
}

/// `wait_for`: the shared checks, the whole wait raced against a dialog
/// or a debugger pause (as on Chrome).
pub(crate) async fn wait_for(params: CallToolRequestParams, handler: &McpHandler) -> ToolResult {
    let args: WaitForTool = parse_args(params)?;
    args.check_arguments()?;
    let ids = ids(&args.instance_id, &args.tab_id);
    let expressions = args.checks()?;
    let (session, id, tab) = target(handler, &ids).await?;
    let framed = match &expressions.frame {
        Some((number, expression)) => {
            let frame = super::frames::enter_frame(tab.clone(), &session.frames, &id, *number);
            Some((frame.await?.tab, expression))
        }
        None => None,
    };
    // "no such frame" answers since the last check that answered.
    let gone = std::sync::atomic::AtomicU32::new(0);
    let check = || {
        let frame = framed.as_ref();
        let frame = frame.map(|(frame, e)| page::poll_snippet(frame, e, &gone));
        checked(
            page::poll_snippet(&tab.tab, &expressions.page, &gone),
            frame,
        )
    };
    // The page, or the frame the selector is inside. On the heap, as few waits ask.
    let paused = Box::pin(async {
        if let Some(page) = debugger::paused_here(&session, (&id, &tab.tab)).await {
            return Some(debugging::paused_wait("The page", &page));
        }
        let (frame, _) = framed.as_ref()?;
        let paused = debugger::paused_here(&session, (&id, frame)).await?;
        // Which one is not told (`Threads::stops`).
        Some(debugging::paused_wait("A frame of the page", &paused))
    });
    let checks = args.poll(check, paused);
    // Ends at once when Firefox destroys the tab (ISSUE-107), as on Chrome.
    let destroyed = page::destroyed(&tab.tab);
    let checks = async {
        tokio::select! {
            outcome = checks => outcome,
            () = destroyed => {
                let closed = crate::handler::interruption::Interruption::Closed;
                Err(CallToolError::from_message(closed.during("wait_for")))
            }
        }
    };
    let waiting = page::unless_prompt(&tab.tab, "wait_for", checks);
    unless_paused(&session, &id, "wait_for", async { waiting.await? }).await
}

/// `click_element`: real pointer input at the point the shared snippet
/// checked, with the same checks and replies as on Chrome.
pub(crate) async fn click_element(
    params: CallToolRequestParams,
    handler: &McpHandler,
) -> ToolResult {
    let args: ClickElementTool = parse_args(params)?;
    let options = args.options(handler.flags.local)?;
    let aim = args.aim()?;
    let ids = ids(&args.instance_id, &args.tab_id);
    on_input(handler, ids, aim.selector(), async |on| match aim {
        Aim::Element(selector) => on.click(selector, &options).await,
        Aim::Point(point) => on.click_at(point, &options).await,
    })
    .await
}

/// Runs `act` on the tab an input tool addresses (`ids`), in the frame
/// `selector` is inside (see [`target_at`]).
async fn on_input(
    handler: &McpHandler,
    ids: TargetArgs,
    selector: Option<&str>,
    act: impl AsyncFnOnce(OnTab<'_>) -> ToolResult,
) -> ToolResult {
    let input = InputTab::of(handler, ids, selector).await?;
    act(input.on()).await
}

/// `hover`: the mouse moves to the point the shared snippet checked.
pub(crate) async fn hover(params: CallToolRequestParams, handler: &McpHandler) -> ToolResult {
    let args: HoverTool = parse_args(params)?;
    let aim = args.aim()?;
    let ids = ids(&args.instance_id, &args.tab_id);
    on_input(handler, ids, aim.selector(), async |on| match aim {
        Aim::Element(selector) => on.hover(selector).await,
        Aim::Point(point) => on.hover_at(point).await,
    })
    .await
}

/// `press_key`: BiDi key actions, the modifiers wrapping the key.
pub(crate) async fn press_key(params: CallToolRequestParams, handler: &McpHandler) -> ToolResult {
    let args: PressKeyTool = parse_args(params)?;
    let (key, held) = args.pressed()?;
    let selector = args.selector.as_deref();
    let ids = ids(&args.instance_id, &args.tab_id);
    on_input(handler, ids, selector, async |on| {
        on.press(selector, &key, &held).await
    })
    .await
}

/// `fill_input`: replaces the element's content by typing, with the same
/// checks and replies as on Chrome.
pub(crate) async fn fill_input(params: CallToolRequestParams, handler: &McpHandler) -> ToolResult {
    let args: FillInputTool = parse_args(params)?;
    let ids = ids(&args.instance_id, &args.tab_id);
    on_input(handler, ids, Some(&args.selector), async |on| {
        let filled = on.fill(&args.selector, &args.text, args.mode()).await;
        filled.map(Filled::reply)
    })
    .await
}

/// How an HTML5 drag replayed by script on Firefox ended.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Replayed {
    /// The target took the drop.
    Dropped,
    /// The target's `dragover` handler did not accept it.
    NotAccepted,
    /// The page cancelled the `dragstart`: there was no drag.
    Refused,
    /// Something blocked the page before its end: the rest runs as the page does again.
    Halted,
}

impl Replayed {
    /// The ending the replay (`util::js::html5_drag`) answered; `None` when
    /// there was no HTML5 drag to replay.
    fn of(answer: &Value) -> Option<Self> {
        match answer["status"].as_str()? {
            "refused" => Some(Self::Refused),
            "simulated" if answer["dropped"] == true => Some(Self::Dropped),
            "simulated" => Some(Self::NotAccepted),
            _ => None,
        }
    }
}

/// What `drag` says on Firefox when it replayed an HTML5 drag by script,
/// and how it ended.
fn replayed_note(replayed: Replayed) -> String {
    let outcome = match replayed {
        Replayed::Dropped => "the target accepted the drop",
        Replayed::NotAccepted => {
            "the target did not accept the drop (its dragover handler did not call preventDefault)"
        }
        Replayed::Refused => {
            return "nothing was dropped: the page cancelled the drag (a dragstart handler called preventDefault), and the mouse moved to the target and was released there.".into();
        }
        Replayed::Halted => {
            return "the page blocked before the drag ended: the rest of it runs as the page does again, and whether the target takes the drop is not known yet.".into();
        }
    };
    format!(
        "Firefox's WebDriver input cannot drop an HTML5 drag, so dragstart, dragenter, dragover, drop and dragend were dispatched by script along the path; {outcome}."
    )
}

/// `drag`: see [`OnTab::drag`].
pub(crate) async fn drag(params: CallToolRequestParams, handler: &McpHandler) -> ToolResult {
    let args: DragTool = parse_args(params)?;
    args.check_frames()?;
    let input = InputTab::of(
        handler,
        ids(&args.instance_id, &args.tab_id),
        Some(&args.from),
    )
    .await?;
    let on = input.on();
    on.drag(&args).await
}

/// `upload_file`: the same checks and reply as on Chrome; the files go
/// through `input.setFiles`.
pub(crate) async fn upload_file(params: CallToolRequestParams, handler: &McpHandler) -> ToolResult {
    let args: UploadFileTool = parse_args(params)?;
    let files = args.checked_paths(&handler.upload_roots)?;
    let ids = ids(&args.instance_id, &args.tab_id);
    let (session, id, tab) = target_at(handler, &ids, Some(&args.selector)).await?;
    let selector = &args.selector;
    let setting = async {
        let input = page::run_snippet(&tab.tab, &crate::util::js::file_input(selector)).await?;
        args.check_input(&input)?;
        page::set_files(&tab.tab, selector, files).await?;
        let names = crate::util::js::file_names(selector);
        Ok(args.reply(&page::run_snippet(&tab.tab, &names).await?, &input))
    };
    unless_paused(&session, &id, "upload_file", setting).await
}

/// `fill_form`: the shared field loop over this tab's fill and click.
pub(crate) async fn fill_form(params: CallToolRequestParams, handler: &McpHandler) -> ToolResult {
    let args: FillFormTool = parse_args(params)?;
    args.check_arguments()?;
    let at = crate::handler::frames::one_frame(args.fields.iter().map(|f| f.selector.as_str()))?;
    let ids = ids(&args.instance_id, &args.tab_id);
    let input = InputTab::of(handler, ids, at).await?;
    let on = input.on();
    args.fill_all(&on).await
}

impl FormOps for OnTab<'_> {
    async fn snippet(&self, expression: &str) -> Result<Value, CallToolError> {
        Ok(page::run_snippet(self.tab, expression).await?)
    }

    async fn fill(&self, selector: &str, text: &str) -> Result<Filled, CallToolError> {
        OnTab::fill(self, selector, text, FillMode::Replace).await
    }

    async fn click(&self, selector: &str) -> Result<Option<Interruption>, CallToolError> {
        let (_, blocked) = self.clicked(selector, &ClickOptions::default()).await?;
        Ok(blocked)
    }
}

/// A Firefox tab's fill steps.
impl FillOps for OnTab<'_> {
    async fn prepare(&self, expression: &str) -> Result<Blockable<Value>, CallToolError> {
        self.ran(expression).await
    }

    async fn snippet(&self, expression: &str) -> Result<Blockable<Value>, CallToolError> {
        self.ran(expression).await
    }

    async fn click(&self, point: (f64, f64)) -> Result<Option<Interruption>, CallToolError> {
        let once = ClickOptions::default();
        Ok(self.input(page::click_at(self.tab, point, &once)).await?)
    }

    async fn press(
        &self,
        key: &Key,
        held: &[Modifier],
    ) -> Result<Option<Interruption>, CallToolError> {
        Ok(self.input(page::press_key(self.tab, key, held)).await?)
    }

    async fn type_text(
        &self,
        text: &str,
        multiline: bool,
    ) -> Result<Option<Interruption>, CallToolError> {
        Ok(self
            .input(page::type_text(self.tab, text, multiline))
            .await?)
    }
}

/// The Firefox tab an input tool addresses, owned: [`InputTab::on`] lends
/// it as the [`OnTab`] the tool acts through.
pub(crate) struct InputTab {
    session: Arc<FirefoxSession>,
    id: String,
    tab: super::session::FirefoxTab,
}

impl InputTab {
    /// The tab `ids` address, in the frame `at` is inside (see
    /// [`target_at`]).
    pub(crate) async fn of(
        handler: &McpHandler,
        ids: TargetArgs,
        at: Option<&str>,
    ) -> Result<Self, CallToolError> {
        let (session, id, tab) = target_at(handler, &ids, at).await?;
        Ok(Self { session, id, tab })
    }

    /// The tab, as the input tools act on it.
    pub(crate) fn on(&self) -> OnTab<'_> {
        OnTab {
            session: &self.session,
            id: &self.id,
            tab: &self.tab.tab,
        }
    }
}

/// A Firefox tab and its click check for `action` (named if a debugger
/// pause interrupts it).
struct PointOnTab<'a> {
    on: &'a OnTab<'a>,
    expression: String,
    action: &'a str,
}

impl PointCheck for PointOnTab<'_> {
    /// Fails on a page that paused meanwhile, where Firefox finds `<html>` at
    /// every point.
    async fn check(&self) -> Result<Value, CallToolError> {
        let on = (self.on.id, self.on.tab);
        let checked = page::run_snippet(self.on.tab, &self.expression);
        let checked = match race_held(self.on.session, on, checked).await {
            Ok(checked) => checked?,
            Err(paused) => return Err(self.missed(&paused)),
        };
        match debugger::held(self.on.session, on).await {
            Some(paused) => Err(self.missed(&paused)),
            None => Ok(checked),
        }
    }

    async fn reveal(&self, at: (f64, f64)) -> Result<Option<Interruption>, CallToolError> {
        Ok(self.on.input(page::hover_at(self.on.tab, at)).await?)
    }
}

impl PointOnTab<'_> {
    /// The error of the action on a page that `paused` before it.
    fn missed(&self, paused: &Interruption) -> CallToolError {
        let nothing = format!("Nothing was {}: the page paused before it", self.action);
        CallToolError::from_message(paused.after(&nothing))
    }
}

/// Most frames of another origin, one inside the other, that a viewport
/// point's input goes down through ([`OnTab::aimed`]).
const MAX_FRAME_HOPS: usize = 8;

/// A Firefox tab the input tools act on, with what the pause race needs.
pub(crate) struct OnTab<'a> {
    pub(crate) session: &'a FirefoxSession,
    pub(crate) id: &'a str,
    pub(crate) tab: &'a Tab,
}

impl OnTab<'_> {
    /// What `acting`, which sends the tab an input, says blocked the page, a pause
    /// too ([`race_input`]).
    async fn input(
        &self,
        acting: impl std::future::Future<Output = Result<Option<Interruption>, BackendError>>,
    ) -> Result<Option<Interruption>, BackendError> {
        race_input(self.session, (self.id, self.tab), acting).await
    }

    /// What the snippet `expression` gives, or what blocked the page before it did.
    async fn ran(&self, expression: &str) -> Result<Blockable<Value>, CallToolError> {
        let running = page::run_snippet_unless_blocked(self.tab, expression);
        Ok(self.unheld(running).await?)
    }

    /// What `running`, of an action, gives, or what blocked the page before it did, a pause
    /// too.
    async fn unheld<T>(
        &self,
        running: impl std::future::Future<Output = Result<Blockable<T>, BackendError>>,
    ) -> Result<Blockable<T>, BackendError> {
        match race_held(self.session, (self.id, self.tab), running).await {
            Ok(ran) => ran,
            Err(paused) => Ok(Err(paused)),
        }
    }

    /// What `reading`, of `action` before its first input, gives: it fails when the page
    /// pauses meanwhile.
    async fn read<T, E: From<BackendError>>(
        &self,
        action: &str,
        reading: impl std::future::Future<Output = Result<T, E>>,
    ) -> Result<T, E> {
        let read = race_held(self.session, (self.id, self.tab), reading).await;
        let failed = |paused: Interruption| BackendError::InvalidArgument(paused.during(action));
        read.unwrap_or_else(|paused| Err(failed(paused).into()))
    }

    /// The viewport point where `selector`'s element can be `action`
    /// (clicked, hovered, dragged), checked as on Chrome (`ready_point`).
    /// Where a wheel turns: the element's checked point, or the viewport's
    /// centre without a `selector` (ISSUE-81).
    async fn wheel_point(&self, selector: Option<&str>) -> Result<(f64, f64), CallToolError> {
        use crate::handler::cdp_domains::page::scroll::{VIEWPORT_CENTRE, centre};
        let action = "scrolled with the wheel";
        match selector {
            Some(selector) => self.point(selector, action).await?.point(selector, action),
            None => Ok(centre(&page::run_snippet(self.tab, VIEWPORT_CENTRE).await?)),
        }
    }

    async fn point(&self, selector: &str, action: &str) -> Result<Reached, CallToolError> {
        let expression = crate::util::js::click_point(selector);
        let check = PointOnTab {
            on: self,
            expression,
            action,
        };
        ready_point(&check, selector, action).await
    }

    /// Clicks the element `selector` names as `options` say, at the point
    /// the shared snippet checked (`click_element`, `fill_form`).
    pub(crate) async fn click(&self, selector: &str, options: &ClickOptions) -> ToolResult {
        let (point, interrupted) = self.clicked(selector, options).await?;
        Ok(clicked_reply(
            selector,
            point,
            options,
            interrupted.as_ref(),
        ))
    }

    /// Clicks the element `selector` names: where, and what blocked the
    /// page after the click (a dialog its handlers opened), if anything.
    async fn clicked(
        &self,
        selector: &str,
        options: &ClickOptions,
    ) -> Result<Acted, CallToolError> {
        let point = self
            .point(selector, "clicked")
            .await?
            .point(selector, "clicked")?;
        // The click happened even when a dialog or a pause interrupted it.
        let interrupted = self.input(page::click_at(self.tab, point, options)).await?;
        let interrupted = unless_missed(interrupted, "Nothing was clicked")?;
        Ok((point, interrupted))
    }

    /// Drags `args.from` onto `args.to` (`drag`) with pointer actions. A
    /// native HTML5 drag the press starts is cancelled and replayed by
    /// script along the rest of the path (`util::js::drag_arm`): Firefox's
    /// WebDriver input never drops it and leaves the page mid-drag.
    pub(crate) async fn drag(&self, args: &DragTool) -> ToolResult {
        let documents = args.documents_check();
        let checking = page::run_snippet(self.tab, &documents);
        args.check_documents(&self.read("drag", checking).await?)?;
        let animated = crate::util::js::animations_done();
        let settling = page::ticking(self.tab, page::run_snippet(self.tab, &animated));
        self.read("drag", settling).await?;
        let start = self.point(&args.from, "dragged").await?;
        let start = start.point(&args.from, "dragged")?;
        let drop = crate::util::js::drop_point(&args.to);
        let measuring = page::run_snippet(self.tab, &drop);
        let end = args.drop_point(&self.read("drag", measuring).await?)?;
        let (replayed, blocked) = self.drag_between(&args.from, start, end).await?;
        let note = replayed.map(replayed_note);
        let note = note.as_deref();
        dragged_reply(
            args,
            Dragged {
                start,
                end,
                note,
                blocked,
            },
        )
    }

    /// Presses on `from` at `start` and drags to `end` ([`Self::drag`]):
    /// how a replayed HTML5 drag ended (`None`: not replayed), and what
    /// blocked the page meanwhile (a dialog a drag handler opened, a pause), if
    /// anything.
    async fn drag_between(
        &self,
        from: &str,
        start: (f64, f64),
        end: (f64, f64),
    ) -> Result<(Option<Replayed>, Option<DragBlocked>), BackendError> {
        let path = drag_path(start, end);
        let (first, rest) = past_threshold(&path, start);
        page::run_snippet(self.tab, &crate::util::js::drag_arm(from)).await?;
        // Where the mouse is until the release.
        let held = first.last().copied().unwrap_or(start);
        match self.drag_pressed(start, first, held).await? {
            None => self.drag_on(held, rest, end).await,
            blocked => Ok((None, blocked)),
        }
    }

    /// Presses at `start` and moves through `first`, to `held`: how far the drag got when
    /// something blocked the page meanwhile.
    async fn drag_pressed(
        &self,
        start: (f64, f64),
        first: &[(f64, f64)],
        held: (f64, f64),
    ) -> Result<Option<DragBlocked>, BackendError> {
        let pressing = page::drag_press(self.tab, start, first);
        Ok(match self.input(pressing).await? {
            None => None,
            Some(missed @ Interruption::Missed(_)) => Some(DragBlocked::Unpressed(missed)),
            Some(blocked) => Some(self.let_go(held, blocked)),
        })
    }

    /// Goes on with a drag whose button is down at `held`, through `rest` to
    /// `end` ([`Self::drag_between`]). The look for an HTML5 drag comes once the
    /// mouse is far enough from the press for Firefox to have started one
    /// ([`past_threshold`]). A replay that is blocked runs to its end once the
    /// page runs again, and the button goes up then.
    async fn drag_on(
        &self,
        held: (f64, f64),
        rest: &[(f64, f64)],
        end: (f64, f64),
    ) -> Result<(Option<Replayed>, Option<DragBlocked>), BackendError> {
        let replay = crate::util::js::html5_drag(rest, DRAG_STEP_PAUSE.as_millis());
        let replaying = page::run_snippet_unless_blocked(self.tab, &replay);
        let replaying = page::ticking(self.tab, replaying);
        let answer = match self.unheld(replaying).await? {
            Ok(answer) => answer,
            Err(blocked) => {
                page::drag_release_later(self.tab, end);
                return Ok((Some(Replayed::Halted), Some(DragBlocked::Dropped(blocked))));
            }
        };
        let replayed = Replayed::of(&answer);
        // A replayed drag only needs the button back up, at the target; when
        // there was none the mouse goes on, as on Chrome.
        let dropped = matches!(replayed, Some(Replayed::Dropped | Replayed::NotAccepted));
        let release = if dropped { &[end][..] } else { rest };
        let blocked = match self.input(page::drag_release(self.tab, release)).await? {
            Some(missed @ Interruption::Missed(_)) if dropped => {
                page::drag_release_later(self.tab, end);
                Some(DragBlocked::Dropped(missed))
            }
            Some(missed @ Interruption::Missed(_)) => Some(self.let_go(held, missed)),
            blocked => blocked.map(DragBlocked::Dropped),
        };
        Ok((replayed, blocked))
    }

    /// Ends a drag that something `blocked` with the button held at `point`: it goes up
    /// there once the page runs again. Firefox would have it go up in the next action, and
    /// the page get a click of it then.
    fn let_go(&self, point: (f64, f64), blocked: Interruption) -> DragBlocked {
        page::release_later(self.tab);
        DragBlocked::Stopped(point, blocked)
    }

    /// `point` once it is checked to be in the viewport, else why nothing
    /// was `action` (#284).
    async fn in_viewport(
        &self,
        point: (f64, f64),
        action: &str,
    ) -> Result<(f64, f64), CallToolError> {
        use crate::handler::cdp_domains::input::point::{VIEWPORT_SIZE, in_viewport};
        let reading = page::run_snippet(self.tab, VIEWPORT_SIZE);
        in_viewport(point, &self.read(action, reading).await?, action)
    }

    /// Where input to the viewport point `point` goes: the browsing context
    /// of the frame of another origin under it (a nested one too) with the
    /// point in that frame's viewport, else the tab and the point. Input
    /// sent to the tab does not reach such a frame (#287).
    async fn aimed(
        &self,
        point: (f64, f64),
        action: &str,
    ) -> Result<(Tab, (f64, f64)), CallToolError> {
        let (mut tab, mut at) = (self.tab.clone(), point);
        for _ in 0..MAX_FRAME_HOPS {
            let expression = crate::util::js::frame_at(at);
            let finding = page::frame_at(&tab, &expression);
            let Some((context, inner)) = self.read(action, finding).await? else {
                break;
            };
            tab = super::frames::frame_tab(self.tab, &context).await?;
            at = inner;
        }
        Ok((tab, at))
    }

    /// Clicks the viewport point `point` as `options` say (`click_element`
    /// with x and y, #284): the same pointer actions and pause race as an
    /// element's click, without the element's checks, in the frame of
    /// another origin under it if any ([`Self::aimed`]).
    pub(crate) async fn click_at(&self, point: (f64, f64), options: &ClickOptions) -> ToolResult {
        let point = self.in_viewport(point, "clicked").await?;
        let (tab, at) = self.aimed(point, "clicked").await?;
        let there = OnTab { tab: &tab, ..*self };
        let interrupted = there.input(page::click_at(&tab, at, options)).await?;
        let interrupted = unless_missed(interrupted, "Nothing was clicked")?;
        Ok(point::clicked_reply(point, options, interrupted.as_ref()))
    }

    /// Moves the mouse to the viewport point `point` (`hover` with x and
    /// y, #284), in the frame of another origin under it if any.
    pub(crate) async fn hover_at(&self, point: (f64, f64)) -> ToolResult {
        let point = self.in_viewport(point, "hovered").await?;
        let (tab, at) = self.aimed(point, "hovered").await?;
        let there = OnTab { tab: &tab, ..*self };
        let blocked = there.input(page::hover_at(&tab, at)).await?;
        let blocked = unless_missed(blocked, "Nothing was hovered")?;
        Ok(point::hovered_reply(point, blocked.as_ref()))
    }

    /// Moves the mouse over the element `selector` names (`hover`); a
    /// dialog its hover handlers opened is noted.
    pub(crate) async fn hover(&self, selector: &str) -> ToolResult {
        let reached = self.point(selector, "hovered").await?;
        let (point, blocked) = reached.hovered(selector)?;
        let blocked = match blocked {
            Some(blocked) => Some(blocked),
            None => self.input(page::hover_at(self.tab, point)).await?,
        };
        Ok(hovered_reply(selector, point, blocked.as_ref()))
    }

    /// Presses `key` with `held` down, in the element `selector` names
    /// (focused first) or the focused one (`press_key`).
    pub(crate) async fn press(
        &self,
        selector: Option<&str>,
        key: &Key,
        held: &[Modifier],
    ) -> ToolResult {
        if let Some(selector) = selector {
            let found = self.ran(&crate::util::js::focus(selector)).await?;
            focused(&found.map_err(|b| nothing_pressed(&b, selector))?, selector)?;
        }
        let interrupted = self.input(page::press_key(self.tab, key, held)).await?;
        let interrupted = unless_missed(interrupted, NO_KEY_PRESSED)?;
        Ok(pressed_reply(selector, key, held, interrupted.as_ref()))
    }

    /// Fills the element `selector` names with `text` by typing
    /// (`fill_input`, each field of `fill_form`), see [`fill_with`].
    pub(crate) async fn fill(
        &self,
        selector: &str,
        text: &str,
        mode: FillMode,
    ) -> Result<Filled, CallToolError> {
        fill_with(self, selector, text, mode).await
    }
}

/// `capture_screenshot`: image content.
pub(crate) async fn capture_screenshot(
    params: CallToolRequestParams,
    handler: &McpHandler,
) -> ToolResult {
    let args: CaptureScreenshotTool = parse_args(params)?;
    args.check_frame()?;
    let (session, _, tab) = target(handler, &ids(&args.instance_id, &args.tab_id)).await?;
    let format = capture_screenshot::image_format(args.format.as_deref())?;
    let full_page = args.full_page.unwrap_or(false);
    let (clip, note) = match (args.selector.as_deref(), full_page) {
        (Some(_), true) => return Err(capture_screenshot::selector_or_full_page()),
        (Some(selector), false) => {
            let expression = crate::util::js::element_box(selector, None);
            let measured = page::run_snippet(&tab.tab, &expression).await;
            let measured = measured.map_err(|e| e.to_string());
            let clip = measured.and_then(|m| {
                capture_screenshot::element_clip(&m, selector).map_err(|e| e.to_string())
            });
            match clip {
                Ok((clip, note)) => (Some(clip), note),
                Err(e) => {
                    // The scroll is put back on every way out (ISSUE-89).
                    let _ = page::run_snippet(&tab.tab, crate::util::js::RESTORE_SCROLL).await;
                    return Err(CallToolError::from_message(e));
                }
            }
        }
        (None, true) => full_page_clip(&tab.tab).await?,
        (None, false) => (None, None),
    };
    let request = page::ShotRequest {
        format,
        quality: args.quality,
        // Document coordinates for a whole page and for one element.
        full_page: full_page || clip.is_some(),
        clip,
    };
    let data = match request.before_origin() {
        true => super::parent::screenshot(&session, tab.tab.context_id(), &request).await,
        false => page::screenshot(&tab.tab, &request).await,
    };
    // The element's scroll is put back, whatever the capture did (ISSUE-89).
    if args.selector.is_some() {
        let _ = page::run_snippet(&tab.tab, crate::util::js::RESTORE_SCROLL).await;
    }
    Ok(capture_screenshot::image_reply(data?, format, note))
}

/// The clip and note of a full-page capture on Firefox: no clip when the
/// document starts at its origin and fits
/// [`capture_screenshot::FULL_PAGE_MAX`], else its top left.
async fn full_page_clip(
    tab: &bidi_browser_lite::Tab,
) -> Result<(Option<capture_screenshot::Clip>, Option<String>), BackendError> {
    let page = page::run_snippet(tab, &crate::util::js::document_box()).await?;
    let side = |key: &str| page[key].as_f64().unwrap_or_default();
    let (x, y, width, height) = (side("x"), side("y"), side("width"), side("height"));
    let max = capture_screenshot::FULL_PAGE_MAX;
    let note = capture_screenshot::full_page_note(width, height);
    let whole = note.is_none() && x >= 0.0 && y >= 0.0;
    let clip = (x, y, width.min(max), height.min(max));
    Ok(((!whole).then_some(clip), note))
}

// ---- observation ----

/// `get_console_logs`.
pub(crate) async fn console_logs(
    params: CallToolRequestParams,
    handler: &McpHandler,
) -> ToolResult {
    let args: GetConsoleLogsTool = parse_args(params)?;
    let (session, id, tab) = target(handler, &ids(&args.instance_id, &args.tab_id)).await?;
    // Page errors and CSS warnings come from the tab's watcher.
    super::debugger::watch_session_tab(&session, &id, &tab).await;
    Ok(args.report(&tab.log, session.lag_note()).await)
}

/// `audit_page`: the shared checks in the page, and the tab's console
/// (its page errors come from the tab's watcher, as for `get_console_logs`).
pub(crate) async fn audit_page(params: CallToolRequestParams, handler: &McpHandler) -> ToolResult {
    let args: AuditPageTool = parse_args(params)?;
    let (session, id, tab) = target(handler, &ids(&args.instance_id, &args.tab_id)).await?;
    super::debugger::watch_session_tab(&session, &id, &tab).await;
    let refs = crate::handler::frames::TabRefs::page(&session.frames, Some(&id));
    let found = page::run_snippet(&tab.tab, &args.snippet(refs)).await?;
    refs.saw(&found);
    Ok(args.report(found, &tab.log).await)
}

/// `get_network_logs`: REST requests (bodies through `network.getData`)
/// and WebSocket frames (from the tab's RDP watcher, see `watch.rs`).
pub(crate) async fn network_logs(
    params: CallToolRequestParams,
    handler: &McpHandler,
) -> ToolResult {
    let args: GetNetworkLogsTool = parse_args(params)?;
    let (session, id, tab) = target(handler, &ids(&args.instance_id, &args.tab_id)).await?;
    let watched = super::debugger::watch_session_tab(&session, &id, &tab).await;
    let mut snapshot = args.collect(&tab.network).await;
    let mut notes = Vec::new();
    if args.wants_bodies() {
        notes.extend(get_network_logs::still_loading_note(
            fetch_bodies(&tab.tab, &mut snapshot).await,
        ));
    }
    let wants_frames = args
        .type_filter
        .as_deref()
        .is_none_or(|t| !t.eq_ignore_ascii_case("rest"));
    if wants_frames && !watched {
        notes.push(frames_note(session.has_debugger()).to_string());
    }
    let start = page::run_snippet(&tab.tab, get_network_logs::PAGE_START);
    notes.extend(snapshot.read_page_start(&args, start).await);
    notes.extend(session.lag_note());
    args.finish(snapshot, notes)
}

/// What `get_issues` says on Firefox, which has no Issues panel.
const FIREFOX_ISSUES: &str = "Firefox has no Issues panel: these are its security console messages (cookies, Content-Security-Policy, mixed content, CORS) and deprecation warnings; Chrome's other issue codes (form problems, LazyLoadImageIssue...) have no Firefox equivalent";

/// `get_issues`: the tab's security console messages, read as issues
/// (ISSUE-60); they come from Firefox's debugger.
pub(crate) async fn issues(params: CallToolRequestParams, handler: &McpHandler) -> ToolResult {
    let args: crate::handler::issues::GetIssuesTool = parse_args(params)?;
    let (session, id, tab) = target(handler, &ids(&args.instance_id, &args.tab_id)).await?;
    let watched = super::debugger::watch_session_tab(&session, &id, &tab).await;
    let (left_out, found) = {
        let log = &mut *tab.log.lock().await;
        let left_out = crate::handler::issues::firefox_note(log);
        (left_out, crate::handler::issues::firefox_issues(&args, log))
    };
    let mut notes = vec![FIREFOX_ISSUES.to_string()];
    notes.extend(left_out);
    if !watched {
        notes.push("Firefox reports these messages through its debugger port, which this tab does not have: none can be listed".to_string());
    }
    Ok(args.reply(&found, &notes))
}

/// Why a Firefox tab has no WebSocket frames: they come from its debugger.
fn frames_note(has_debugger: bool) -> &'static str {
    if has_debugger {
        "WebSocket frames of this tab are not captured yet: Firefox's debugger could not find the tab (still opening, or closed); the next get_network_logs or debugger tool on it retries"
    } else {
        "WebSocket frames on Firefox need its debugger port (the server runs with --no-firefox-debugger, or the attached Firefox has no --firefox-rdp-port)"
    }
}

/// Response bodies of the requests `get_network_logs::body_wanted` picks
/// (spike H11), and request bodies of the requests that have one
/// (ISSUE-78), of every navigation listed: Firefox keeps them across
/// navigations (#301: they were asked for the current one's only, and
/// Chrome reports a request's body with the request); how many are still
/// loading (Firefox answers `network.getData` for those only once they
/// end).
async fn fetch_bodies(
    tab: &bidi_browser_lite::Tab,
    snapshot: &mut get_network_logs::NetworkSnapshot,
) -> usize {
    let loading = get_network_logs::still_loading(&snapshot.requests, &snapshot.current_ids);
    for (id, request) in snapshot.requests.iter_mut() {
        if request.has_request_body && request.request_post_data.is_none() {
            let (body, encoding) = get_data(tab, id, "request").await.unzip();
            request.request_post_data = body;
            request.request_post_data_encoding = encoding.flatten();
        }
        if get_network_logs::body_wanted(request) {
            // As received: an encoded body's is not that of its bytes.
            let size = request.body_size.filter(|_| !request.came_encoded());
            let content_type = request.response_header("content-type").unwrap_or_default();
            let (body, encoding) = match get_data(tab, id, "response").await {
                Some((read, None)) => (Some(charset::firefox_text(read, content_type, size)), None),
                Some((read, encoding)) => (Some(charset::firefox_base64(read, size)), encoding),
                None => (None, None),
            };
            request.response_body = body;
            request.response_body_encoding = encoding;
        }
    }
    loading
}

/// The `kind` body (`request` or `response`) Firefox kept for request
/// `id`, with `Some("base64")` when it is binary.
async fn get_data(
    tab: &bidi_browser_lite::Tab,
    id: &str,
    kind: &str,
) -> Option<(String, Option<String>)> {
    let params = json!({"dataType": kind, "request": id});
    let ask = page::command(tab, "network.getData", params);
    let Ok(Ok(reply)) = tokio::time::timeout(get_network_logs::BODY_WAIT, ask).await else {
        // Kind only: the error text could quote the request.
        tracing::debug!(request = %id, kind, "no body kept by Firefox");
        return None;
    };
    let body = reply.pointer("/bytes/value").and_then(Value::as_str)?;
    let base64 = reply.pointer("/bytes/type").and_then(Value::as_str) == Some("base64");
    Some((body.to_string(), base64.then(|| "base64".to_string())))
}

/// `get_custom_events`: events of modules subscribed with `send_bidi_command`.
pub(crate) async fn custom_events(
    params: CallToolRequestParams,
    handler: &McpHandler,
) -> ToolResult {
    let args: GetCustomEventsTool = parse_args(params)?;
    let (_, _, tab) = target(handler, &ids(&args.instance_id, &args.tab_id)).await?;
    Ok(args.report(&tab.custom).await)
}

// ---- tabs ----

/// `open_tab`.
pub(crate) async fn open_tab(params: CallToolRequestParams, handler: &McpHandler) -> ToolResult {
    let args: open_tab::OpenTabTool = parse_args(params)?;
    let url = args.url.clone().unwrap_or_else(|| "about:blank".into());
    crate::handler::navigation::checked_url(&url).map_err(CallToolError::from_message)?;
    check_local(handler, &url)?;
    let session = handler.firefox(args.instance_id.as_deref()).await?;
    let (tab_id, tab) = registered_tab(&session, &args, &url).await?;
    // Watched before it loads anything, so the first WebSocket frames count.
    let entry = session
        .tab(Some(&tab_id))
        .await
        .ok()
        .map(|(_, entry)| entry);
    if let Some(entry) = &entry {
        super::debugger::watch_session_tab(&session, &tab_id, entry).await;
    }
    // Followed also when its page fails to load: the tab stays open.
    let load = opened(&tab, entry.as_ref(), &url, handler.flags.local);
    let opened = session.followed(&tab_id).opening(load).await;
    let opened = opened.map_err(|e| {
        CallToolError::from_message(crate::handler::navigation::open_tab_navigation_failed(
            &e.to_string(),
            &tab_id,
        ))
    })?;
    let active = read(&session.tabs).active.as_deref() == Some(tab_id.as_str());
    let reply = args.reply((&tab_id, tab.context_id()), &opened, active);
    Ok(text(reply.to_string()))
}

/// What `tab`, new and blank, shows once `url` is loaded in it. `entry` is the
/// session's, unless it closed already.
async fn opened(
    tab: &bidi_browser_lite::Tab,
    entry: Option<&super::session::FirefoxTab>,
    url: &str,
    local: bool,
) -> Result<NavigationOutcome, BackendError> {
    if url == "about:blank" {
        return Ok(NavigationOutcome::at(url));
    }
    let navigation = page::navigate(tab, url, local);
    let Some(entry) = entry else {
        return navigation.await;
    };
    let outcome = unless_auth(entry, navigation).await?;
    with_page(entry, outcome, url).await
}

/// The blank tab `open_tab` loads `url` in, registered (its id and tab):
/// made the active tab, in front, unless asked for in the background while
/// a tab is active, behind it (#340). With `isolated`, in a user context of
/// its own (#384), which a tab that fails to open does not leave behind.
async fn registered_tab(
    session: &FirefoxSession,
    args: &open_tab::OpenTabTool,
    url: &str,
) -> Result<(String, bidi_browser_lite::Tab), CallToolError> {
    let browser = session.browser().await?;
    read(&session.tabs)
        .check_new(args.label.as_deref())
        .map_err(CallToolError::from_message)?;
    let behind = args.background == Some(true) && read(&session.tabs).active.is_some();
    let client = browser.client().await.map_err(super::lifecycle_error)?;
    let user_context = match args.isolated {
        Some(true) => Some(super::user_context::create(&client, &session.tabs).await?),
        _ => None,
    };
    let info = NewTab::new(args.label.clone(), url).isolated_in(user_context.clone());
    // As text: the error type is not `Send` across the next await.
    let opened = opened_tab(session, &browser, behind, info).await;
    let opened = opened.map_err(|e| e.to_string());
    if let (Err(_), Some(user_context)) = (&opened, &user_context) {
        super::user_context::remove(&client, &session.tabs, user_context).await;
    }
    let (tab_id, tab) = opened.map_err(CallToolError::from_message)?;
    // The browser shows the new tab: it becomes the tab the tools act on.
    if !behind {
        write(&session.tabs).activate(&tab_id);
    }
    // Also one opened behind once no tab is active any more, which the
    // registry made the active one (#342: a close_tab of the active tab
    // sent with it left it active but hidden).
    if read(&session.tabs).active.as_deref() == Some(tab_id.as_str()) {
        super::session::front_active(&session.tabs).await;
    }
    Ok((tab_id, tab))
}

/// The blank tab of `info`, `behind` the one shown or not, and its id:
/// created blank and registered before navigating (as on Chrome), so the
/// page's first events reach its buffers. A page that fails to register is
/// closed, so none is left open without a tab id.
async fn opened_tab(
    session: &FirefoxSession,
    browser: &bidi_browser_lite::Browser,
    behind: bool,
    info: NewTab,
) -> Result<(String, bidi_browser_lite::Tab), CallToolError> {
    let tab = match (behind, info.context.as_deref()) {
        (false, None) => blank_tab(session, browser).await?,
        (_, user_context) => created_tab(browser, behind, user_context).await?,
    };
    let registered = write(&session.tabs).register(tab.clone(), info);
    match registered {
        Ok(id) => Ok((id, tab)),
        Err(e) => {
            let _ = tab.close().await;
            Err(CallToolError::from_message(e))
        }
    }
}

/// A blank tab Firefox opens `behind` the one it shows (#340), or in
/// `user_context` (`browsingContext.create`'s parameters, which the
/// lifecycle crate's `new_tab` does not send).
async fn created_tab(
    browser: &bidi_browser_lite::Browser,
    behind: bool,
    user_context: Option<&str>,
) -> Result<bidi_browser_lite::Tab, CallToolError> {
    let client = browser
        .client()
        .await
        .map_err(|e| CallToolError::from(super::lifecycle_error(e)))?;
    let mut create = json!({"type": "tab", "background": behind});
    if let Some(user_context) = user_context {
        create["userContext"] = json!(user_context);
    }
    let created = client
        .send_raw_command("browsingContext.create", create)
        .await
        .map_err(|e| CallToolError::from_message(format!("Firefox could not open a tab: {e}")))?;
    let context = created.result.as_ref().and_then(|r| r["context"].as_str());
    let context = context.ok_or_else(|| {
        CallToolError::from_message("Firefox opened a tab without naming its context")
    })?;
    browser
        .attach_tab(context)
        .await
        .map_err(|e| super::lifecycle_error(e).into())
}

/// The instance's start tab, if still untouched: the only tab, open when
/// the session started, without a label, on about:blank with nothing in
/// its history (#180). Taken once (#187).
async fn start_tab(session: &FirefoxSession) -> Option<bidi_browser_lite::Tab> {
    let tab = read(&session.tabs).start_tab()?;
    let blank = "history.length === 1 && location.href === 'about:blank'";
    let untouched = page::run_snippet(&tab, blank).await.ok()?;
    let taken =
        untouched == serde_json::Value::Bool(true) && write(&session.tabs).take_start_tab(&tab);
    taken.then_some(tab)
}

/// The blank tab `open_tab` loads its URL in: the instance's untouched
/// start tab ([`start_tab`]), rather than a tab opened beside it (#180),
/// else a new one.
async fn blank_tab(
    session: &FirefoxSession,
    browser: &bidi_browser_lite::Browser,
) -> Result<bidi_browser_lite::Tab, CallToolError> {
    match start_tab(session).await {
        Some(tab) => Ok(tab),
        None => browser
            .new_tab("about:blank")
            .await
            .map_err(|e| super::lifecycle_error(e).into()),
    }
}

/// `close_tab`.
pub(crate) async fn close_tab(params: CallToolRequestParams, handler: &McpHandler) -> ToolResult {
    let args: crate::handler::chrome_instance::close_tab::CloseTabTool = parse_args(params)?;
    let session = handler.firefox(args.instance_id.as_deref()).await?;
    let (id, tab) = match args.tab_id.as_deref() {
        Some(tab_id) => session.tab(Some(tab_id)).await?,
        None if read(&session.tabs).active.is_none() => {
            return Err(CallToolError::from_message(
                crate::handler::chrome_instance::close_tab::NO_TAB,
            ));
        }
        None => session.tab(None).await?,
    };
    // Forgotten only once Firefox closed it: a tab whose close failed
    // stays reachable.
    tab.tab
        .close()
        .await
        .map_err(|e| super::protocol_error("browsingContext.close", &e))?;
    super::debugger::detach_tab(&session, &id).await;
    let closed = write(&session.tabs).remove(&id);
    super::session::tab_closed(&session.tabs, closed).await;
    let active = read(&session.tabs).active.clone();
    Ok(text(
        json!({"closed_tab_id": id, "active_tab_id": active}).to_string(),
    ))
}

/// `list_tabs`.
pub(crate) async fn list_tabs(params: CallToolRequestParams, handler: &McpHandler) -> ToolResult {
    let ids: TargetArgs = parse_args(params)?;
    let session = handler.firefox(ids.instance_id.as_deref()).await?;
    session.browser().await?;
    let current = session.urls_now().await;
    let tabs = read(&session.tabs);
    let mut entries: Vec<_> = tabs.tabs.iter().collect();
    entries.sort_by_key(|(id, _)| crate::handler::chrome_instance::tab_registry::tab_number(id));
    let rows: Vec<Value> = entries
        .into_iter()
        .map(|(id, t)| {
            let context = t.tab.context_id();
            let url = current.get(context).unwrap_or(&t.url);
            let isolated = t.user_context.is_some();
            list_tabs::listed_tab(id, t.label.as_deref(), (context, url), isolated)
        })
        .collect();
    Ok(text(
        json!({"active_tab_id": tabs.active, "tabs": rows}).to_string(),
    ))
}

/// `switch_tab`.
pub(crate) async fn switch_tab(params: CallToolRequestParams, handler: &McpHandler) -> ToolResult {
    let args: switch_tab::SwitchTabTool = parse_args(params)?;
    let session = handler.firefox(args.instance_id.as_deref()).await?;
    let (id, tab) = session.tab(Some(&args.tab_id)).await?;
    write(&session.tabs).activate(&id);
    let activate = args.activate.unwrap_or(true);
    if activate {
        tab.tab
            .activate()
            .await
            .map_err(|e| super::protocol_error("browsingContext.activate", &e))?;
    }
    Ok(text(
        json!({"active_tab_id": id, "activated_in_browser": activate}).to_string(),
    ))
}

// ---- instances ----

/// `open_instance` with `browser: "firefox"`.
pub(crate) async fn open_instance(
    params: CallToolRequestParams,
    handler: &McpHandler,
) -> ToolResult {
    let args: open_instance::OpenInstanceTool = parse_args(params)?;
    let args = args.with_checked_proxy()?;
    // Holds its id until it is registered.
    let planned = handler
        .registry
        .plan(args.label.as_deref(), BrowserKind::Firefox)
        .map_err(CallToolError::from_message)?;
    let mut desc = planned.desc.clone();
    let id = desc.id.clone();
    handler.check_downloads_folder(&id)?;
    let mut spec = handler.firefox_spec.clone();
    spec.browser.headless = args.headless_for(handler);
    spec.browser.user_profile = false;
    spec.firefox.firefox_port = None;
    spec.firefox.firefox_rdp_port = None;
    spec.downloads_dir = handler.downloads_root(&id);
    if let Some(proxy) = &args.proxy {
        spec.proxy = Some(proxy.clone());
    }
    let session = Arc::new(FirefoxSession::new(spec));
    planned
        .track(AnySession::Firefox(session.clone()))
        .map_err(CallToolError::from_message)?;
    session.browser().await?;
    let (host, port, profile_dir) = session.address().await.unwrap_or_default();
    (desc.host, desc.port, desc.profile_dir) = (host, port, profile_dir);
    if let Err(e) = handler.registry.add_firefox(desc.clone(), session.clone()) {
        let _ = session.stop().await;
        return Err(CallToolError::from_message(e));
    }
    let reply = json!({"instance_id": id, "browser": "firefox", "host": desc.host, "port": desc.port, "profile_dir": desc.profile_dir});
    Ok(text(reply.to_string()))
}

/// `close_instance` on a Firefox instance.
pub(crate) async fn close_instance(
    params: CallToolRequestParams,
    handler: &McpHandler,
) -> ToolResult {
    let args: close_instance::CloseInstanceTool = parse_args(params)?;
    let session = handler.firefox(Some(&args.instance_id)).await?;
    let stopped = session.stop().await;
    let is_default = args.instance_id == "default";
    if !is_default {
        handler.registry.remove_session(&args.instance_id);
    }
    stopped?;
    let reply = json!({"instance_id": args.instance_id, "stopped": true, "removed_from_registry": !is_default});
    Ok(text(reply.to_string()))
}

/// `stop_browser` on a Firefox instance (ends its BiDi session); one
/// attached to (`--firefox-port`) keeps running, and the reply says so
/// (#374).
pub(crate) async fn stop_browser(
    params: CallToolRequestParams,
    handler: &McpHandler,
) -> ToolResult {
    let ids: TargetArgs = parse_args(params)?;
    let session = handler.firefox(ids.instance_id.as_deref()).await?;
    let attached = session.spec.lock().await.firefox.firefox_port;
    session.stop().await?;
    Ok(text(match attached {
        Some(port) => {
            let left = crate::handler::chrome_instance::stop_chrome::left_running("Firefox", port);
            format!("{left} Its automation session was ended.")
        }
        None => "Firefox instance stopped successfully (its automation session was ended).".into(),
    }))
}

/// Why `restart_browser` refuses a Firefox attached to on `port`
/// (`--firefox-port`), as on Chrome: it only connected again, and said that
/// it had restarted it.
fn attached_restart_refused(port: u16) -> String {
    format!(
        "The Firefox on port {port} was already running when this instance connected to it: this server did not launch it, so restart_browser cannot stop or relaunch it, and a proxy cannot be applied. To connect to it again, call stop_browser (it only disconnects) and then any tool. The server launches a Firefox of its own when started without --firefox-port, or with open_instance."
    )
}

/// `restart_browser` on a Firefox instance.
pub(crate) async fn restart_browser(
    params: CallToolRequestParams,
    handler: &McpHandler,
) -> ToolResult {
    let args: crate::handler::chrome_instance::restart_chrome::RestartChromeTool =
        parse_args(params)?;
    let args = args.with_checked_proxy()?;
    let session = handler.firefox(args.instance_id.as_deref()).await?;
    let attached = session.spec.lock().await.firefox.firefox_port;
    if let Some(port) = attached {
        return Err(CallToolError::from_message(attached_restart_refused(port)));
    }
    session.stop().await?;
    if let Some(proxy) = &args.proxy_server {
        session.spec.lock().await.proxy = Some(proxy.clone());
    }
    session.browser().await?;
    if let Some((host, port, profile_dir)) = session.address().await {
        let id = args.instance_id.clone().unwrap_or_else(|| "default".into());
        handler.registry.update_descriptor(&id, |d| {
            (d.host, d.port, d.profile_dir) = (host, port, profile_dir)
        });
    }
    Ok(text("Firefox instance restarted successfully."))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(name: &str, arguments: Value) -> CallToolRequestParams {
        serde_json::from_value(json!({"name": name, "arguments": arguments})).unwrap()
    }

    /// BID-13: --local blocks Firefox navigation like Chrome (before any launch).
    #[tokio::test]
    async fn local_mode_blocks_firefox_navigation() {
        let mut handler = crate::handler::test_handler();
        handler.flags.local = true;
        handler.default_browser = BrowserKind::Firefox;
        let err = navigate(
            call("navigate", json!({"url": "https://example.com"})),
            &handler,
        )
        .await;
        assert!(format!("{:?}", err.unwrap_err()).contains("--local"));
        let err = open_tab(
            call("open_tab", json!({"url": "https://example.com"})),
            &handler,
        )
        .await;
        assert!(format!("{:?}", err.unwrap_err()).contains("--local"));
    }

    use super::super::test_support::{self as ts, evaluate_success};
    use bidi_browser_lite::test_support::MockFirefox;

    /// PDF-03 (Firefox): browsingContext.print on the tab, the PDF written
    /// to the path.
    #[tokio::test]
    async fn firefox_writes_the_pdf() {
        use base64::Engine;
        let mock = MockFirefox::start(false).await.unwrap();
        let pdf = b"%PDF-1.4\n1 0 obj <</Type /Page>>\n%%EOF";
        let data = base64::engine::general_purpose::STANDARD.encode(pdf);
        mock.bidi().respond_with(
            "browsingContext.print",
            move |_| json!({"data": data.clone()}),
        );
        let mut handler = ts::handler(&mock);
        let root = tempfile::tempdir().unwrap();
        handler.upload_roots = vec![root.path().to_path_buf()];
        let path = root.path().join("page.pdf");
        let args = json!({"path": path.display().to_string(), "page_ranges": "1"});
        let reply = save_pdf(call("save_pdf", args), &handler).await.unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), pdf);
        assert!(
            ts::text(&reply).contains("of 1 page(s)"),
            "{}",
            ts::text(&reply)
        );
        let sent = &mock.bidi().commands_named("browsingContext.print")[0].params;
        assert_eq!(
            *sent,
            json!({"context": "ctx-0", "orientation": "portrait", "background": false,
                "scale": 1.0, "pageRanges": ["1"]})
        );
        ts::stop(&handler).await;
    }

    /// #208 (Firefox): ranges past the document's last page fail as on
    /// Chrome (Firefox prints them as one blank page): a one-page print of
    /// ranges starting after page 1 is checked against the whole document,
    /// printed again without them; a range within it prints as asked.
    #[tokio::test]
    async fn firefox_refuses_ranges_past_the_last_page() {
        use base64::Engine;
        // Given a two-page document, printed as one page for any range
        let mock = MockFirefox::start(false).await.unwrap();
        let pdf = |pages: usize| {
            let page = "1 0 obj <</Type /Page>>\n".repeat(pages);
            let pdf = format!("%PDF-1.4\n{page}%%EOF");
            base64::engine::general_purpose::STANDARD.encode(pdf)
        };
        mock.bidi()
            .respond_with("browsingContext.print", move |params| {
                let pages = if params.get("pageRanges").is_some() {
                    1
                } else {
                    2
                };
                json!({"data": pdf(pages)})
            });
        let handler = ts::handler(&mock);
        let print =
            |ranges: &str| save_pdf(call("save_pdf", json!({"page_ranges": ranges})), &handler);
        // When save_pdf asks for page 9, then for page 2
        let error = print("9").await.unwrap_err().to_string();
        let reply = print("2").await.unwrap();
        // Then page 9 fails naming the pages, without the blank PDF
        assert_eq!(
            error,
            "'page_ranges' '9' selects no page: every range starts after the document's last page (it has 2 page(s)). Nothing was printed."
        );
        // And page 2 is printed
        assert!(
            ts::text(&reply).contains("of 1 page(s)"),
            "{}",
            ts::text(&reply)
        );
        let sent = mock.bidi().commands_named("browsingContext.print");
        let ranges: Vec<Option<&Value>> = sent.iter().map(|c| c.params.get("pageRanges")).collect();
        assert_eq!(
            ranges,
            [Some(&json!(["9"])), None, Some(&json!(["2"])), None]
        );
        ts::stop(&handler).await;
    }

    /// #125 (Firefox): with --downloads-dir, a label whose folder name would
    /// pass the 255 bytes file systems take is refused before launching.
    #[tokio::test]
    async fn firefox_refuses_a_label_too_long_for_a_downloads_folder() {
        // Given a server with --downloads-dir
        let mock = MockFirefox::start(false).await.unwrap();
        let mut handler = ts::handler(&mock);
        handler.downloads_dir = Some(std::path::PathBuf::from("dl"));
        // When a Firefox instance gets a label of 30 '数' (270 bytes)
        let args = json!({"browser": "firefox", "label": "数".repeat(30)});
        let error = open_instance(call("open_instance", args), &handler)
            .await
            .unwrap_err()
            .to_string();
        // Then it is refused naming the length, and no session started
        assert!(error.contains("270 bytes"), "{error}");
        assert_eq!(mock.bidi().count("session.new"), 0);
    }

    /// #125 (Firefox): a downloads directory that cannot be created denies
    /// every download, so none lands in Firefox's default folder (outside
    /// the directory the operator chose).
    #[tokio::test]
    async fn firefox_denies_downloads_without_a_directory() {
        // Given --downloads-dir under a file, where no folder can be made
        let mock = MockFirefox::start(false).await.unwrap();
        let file = tempfile::NamedTempFile::new().unwrap();
        let mut handler = ts::handler(&mock);
        handler.downloads_dir = Some(file.path().to_path_buf());
        // When the instance starts
        let session = handler.firefox(None).await.unwrap();
        session.browser().await.unwrap();
        // Then Firefox is told to deny downloads
        let set = mock.bidi().commands_named("browser.setDownloadBehavior");
        assert_eq!(
            set[0].params,
            json!({"downloadBehavior": {"type": "denied"}})
        );
        ts::stop(&handler).await;
    }

    /// A Firefox whose navigation `n1` got a document response with
    /// `status` and `headers` (BiDi header list).
    async fn navigation_answered(status: i64, headers: Value) -> (MockFirefox, McpHandler) {
        let mock = MockFirefox::start(false).await.unwrap();
        mock.bidi().respond_with(
            "browsingContext.navigate",
            |_| json!({"navigation": "n1", "url": "http://127.0.0.1:8/page"}),
        );
        let handler = ts::handler(&mock);
        handler
            .firefox(None)
            .await
            .unwrap()
            .browser()
            .await
            .unwrap();
        let request = json!({"request": "r1", "url": "http://127.0.0.1:8/page", "method": "GET", "headers": []});
        let sent = json!({"context": "ctx-0", "navigation": "n1", "request": request.clone()});
        mock.bidi().emit("network.beforeRequestSent", sent);
        let response = json!({"status": status, "statusText": "", "headers": headers});
        let done = json!({"context": "ctx-0", "navigation": "n1", "request": request, "response": response});
        mock.bidi().emit("network.responseCompleted", done);
        (mock, handler)
    }

    /// AUD-EV-11 (Firefox): the document's HTTP status is in the reply.
    #[tokio::test]
    async fn navigate_reports_the_http_status() {
        let (mock, handler) = navigation_answered(200, json!([])).await;
        let url = "http://127.0.0.1:8/page";
        let load = navigate(call("navigate", json!({"url": url})), &handler);
        let mut told = ts::document_of("n1", ("r2", url), 404);
        told.push(ts::load_of(url));
        is_at(&mock, url);
        let told = ts::tell_during(&mock, "browsingContext.navigate", told);
        let (reply, ()) = tokio::join!(load, told);
        let body = ts::json_of(&reply.unwrap());
        assert_eq!(body["status"], 404, "{body}");
        assert_eq!(body["notes"][0], "the server answered HTTP 404");
        ts::stop(&handler).await;
    }

    /// The page [`loading`] loads, and one it goes on to.
    const LOADED_PAGE: &str = "http://127.0.0.1:8/first";
    const OTHER_PAGE: &str = "http://127.0.0.1:8/second";

    /// Each way to load a page: the tool, the command it sends and its
    /// arguments.
    fn ways_to_load() -> [(&'static str, &'static str, Value); 3] {
        let (url, back) = (json!({"url": LOADED_PAGE}), json!({"history": "back"}));
        [
            ("navigate", "browsingContext.navigate", url),
            ("navigate", "browsingContext.traverseHistory", back),
            ("reload", "browsingContext.reload", json!({})),
        ]
    }

    /// Has `mock` say that its tab is at `url`.
    fn is_at(mock: &MockFirefox, url: &str) {
        let tree = json!({"contexts": [{"context": "ctx-0", "url": url, "children": null}]});
        mock.bidi()
            .respond_with("browsingContext.getTree", move |_| tree.clone());
    }

    /// Has `mock` say that its tab is where `told` leaves it.
    fn is_where_left(mock: &MockFirefox, told: &[(&str, Value)]) {
        let moves = ["navigationCommitted", "historyUpdated"];
        let last = told
            .iter()
            .rfind(|(event, _)| moves.iter().any(|m| event.ends_with(m)));
        if let Some((_, params)) = last {
            is_at(mock, params["url"].as_str().unwrap());
        }
    }

    /// What one of [`ways_to_load`] answers for [`LOADED_PAGE`] on `mock`,
    /// which tells `told` as it answers the command.
    async fn loading(
        mock: &MockFirefox,
        by: (&str, &'static str, Value),
        told: Vec<(&str, Value)>,
    ) -> ToolResult {
        let answer = || json!({"navigation": "n1", "url": LOADED_PAGE});
        mock.bidi().respond_with(by.1, move |_| answer());
        told_loading(mock, by, told).await
    }

    /// [`loading`], the command answered as `mock` does.
    async fn told_loading(
        mock: &MockFirefox,
        (tool, command, args): (&str, &'static str, Value),
        told: Vec<(&str, Value)>,
    ) -> ToolResult {
        is_at(mock, LOADED_PAGE);
        is_where_left(mock, &told);
        let handler = ts::started(mock).await;
        let told = ts::tell_during(mock, command, told);
        let call = call(tool, args);
        let (reply, ()) = match tool {
            "reload" => tokio::join!(reload(call, &handler), told),
            _ => tokio::join!(navigate(call, &handler), told),
        };
        ts::stop(&handler).await;
        reply
    }

    /// #425 (Firefox): a page whose `load` handler goes on to another is
    /// answered with its own status, whatever loaded it. Firefox asks for
    /// the other under the navigation of the page, and the reply had the URL
    /// of the first and the status of the second.
    #[tokio::test]
    async fn a_page_that_goes_on_to_another_keeps_its_own_status() {
        for by in ways_to_load() {
            for (status, next) in [(200, 404), (404, 200)] {
                // Given a page that goes on to another
                let mock = MockFirefox::start(false).await.unwrap();
                page_with_point(&mock, json!(true));
                let mut told = ts::document_of("n1", ("r1", LOADED_PAGE), status);
                told.push(ts::load_of(LOADED_PAGE));
                told.extend(ts::document_of("n1", ("r2", OTHER_PAGE), next));
                told.pop();
                // When it is loaded
                let body = ts::json_of(&loading(&mock, by.clone(), told).await.unwrap());
                // Then the status is the one of the page the reply names
                assert_eq!(body["url"], "http://127.0.0.1:8/first", "{by:?}: {body}");
                assert_eq!(body["status"], status, "{by:?}: {body}");
                assert_eq!(body.get("notes").is_some(), status >= 400, "{body}");
            }
        }
    }

    /// #469 (Firefox): the status of a page that made more requests than the
    /// log keeps before its `load` is told by the page, as its own request was
    /// left out: the reply had none, and no note of a 404.
    #[tokio::test]
    async fn a_page_of_many_requests_has_its_status() {
        for by in ways_to_load() {
            // Given a 404 page that makes 1000 requests as it loads
            let mock = MockFirefox::start(false).await.unwrap();
            page_with_point(&mock, json!([LOADED_PAGE, 404]));
            let mut told = ts::document_of("n1", ("r1", LOADED_PAGE), 404);
            for n in 0..crate::handler::MAX_REQUESTS_PER_NAVIGATION {
                let url = format!("http://127.0.0.1:8/{n}");
                let request =
                    json!({"request": format!("x{n}"), "url": url, "method": "GET", "headers": []});
                let sent = json!({"context": "ctx-0", "navigation": null, "request": request});
                told.push(("network.beforeRequestSent", sent));
            }
            told.push(ts::load_of(LOADED_PAGE));
            // When it is loaded, Then the reply has its status, and the note
            let body = ts::json_of(&loading(&mock, by.clone(), told).await.unwrap());
            assert_eq!(body["status"], 404, "{by:?}: {body}");
            assert_eq!(body["notes"][0], "the server answered HTTP 404", "{body}");
        }
    }

    /// The events of [`LOADED_PAGE`], shown with a 200, then of what `more`
    /// tells of the tab.
    fn shown_then(more: &[(&'static str, Value)]) -> Vec<(&'static str, Value)> {
        let mut told = ts::document_of("n1", ("r1", LOADED_PAGE), 200);
        told.extend_from_slice(more);
        told
    }

    /// What the tab tells of a page that gives itself the URL `/moved`.
    fn moves_itself() -> (&'static str, Value) {
        let moved = json!({"context": "ctx-0", "url": "http://127.0.0.1:8/moved", "timestamp": 1});
        ("browsingContext.historyUpdated", moved)
    }

    /// #425 (Firefox): a page that gives itself another URL as it loads
    /// (`pushState`) is answered once it has loaded, whatever loaded it:
    /// Firefox answers at that change, before the page has its images. One
    /// whose `load` Firefox tells is asked nothing.
    #[tokio::test]
    async fn a_page_that_moves_as_it_loads_is_waited_for() {
        let moves = || (vec![moves_itself()], 3);
        let loads = || (vec![ts::load_of(LOADED_PAGE)], 0);
        let mut cases = Vec::new();
        for by in ways_to_load() {
            cases.extend([(by.clone(), moves()), (by, loads())]);
        }
        for (by, (more, asked)) in cases {
            // Given a page that says it has loaded the third time it is asked
            let mock = MockFirefox::start(false).await.unwrap();
            let times = std::sync::atomic::AtomicUsize::new(0);
            mock.bidi().respond_with("script.evaluate", move |_| {
                let before = times.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                evaluate_success(ts::remote(&json!(before >= 2)))
            });
            // When it is loaded
            let reply = loading(&mock, by.clone(), shown_then(&more)).await;
            // Then it is answered then, at the URL it gave itself
            let body = ts::json_of(&reply.unwrap());
            let evaluated = mock.bidi().count("script.evaluate");
            assert_eq!(evaluated, asked, "{by:?}, {more:?}: {body}");
            let moved = body["url"] == "http://127.0.0.1:8/moved";
            assert_eq!((moved, &body["status"]), (asked > 0, &json!(200)));
            assert!(body.get("notes").is_none(), "{body}");
        }
    }

    /// Firefox: a page that goes on to another as it loads is answered with
    /// the other, once it has loaded, whatever loaded the first: Firefox
    /// answers as the first goes on, and the reply named that one while the
    /// tab went on, unlike Chrome's.
    #[tokio::test]
    async fn a_page_gone_on_to_is_waited_for() {
        for by in ways_to_load() {
            // Given a page that goes on to another, whose server answers later
            let mock = MockFirefox::start(false).await.unwrap();
            page_with_point(&mock, json!(true));
            let mut other = ts::document_of("n2", ("r2", OTHER_PAGE), 404);
            other.push(ts::load_of(OTHER_PAGE));
            let told = shown_then(&other[..1]);
            let later = tell_later(&mock, by.1, other[1..].to_vec());
            // When the first is loaded
            let (reply, ()) = tokio::join!(loading(&mock, by, told), later);
            // Then the reply is of the other alone
            let body = ts::json_of(&reply.unwrap());
            assert_eq!(body["url"], OTHER_PAGE, "{body}");
            assert_eq!(body["browser"]["navigation"], "n2", "{body}");
            assert_eq!(body["notes"], json!(["the server answered HTTP 404"]));
        }
    }

    /// Firefox: a page that goes to a link of an application (`mailto:`) as
    /// it loads is the one a reply names: Firefox fails the command that
    /// loaded it, and the tool failed though the page was there. A command
    /// that shows no page fails, as one redirected to such a link.
    #[tokio::test]
    async fn a_page_that_opens_an_application_is_where_the_tab_stays() {
        let [url, _, reload] = ways_to_load();
        let failure = format!("Navigation failed: NS_ERROR_UNKNOWN_PROTOCOL ({LOADED_PAGE})");
        for (by, told, expected) in [
            (&url, shown_then(&[]), format!("Navigated to {LOADED_PAGE}")),
            (
                &reload,
                shown_then(&[]),
                format!("\"url\": \"{LOADED_PAGE}\""),
            ),
            (&url, shown_then(&[])[..1].to_vec(), failure.clone()),
            (&reload, vec![], failure),
        ] {
            // Given a Firefox that no application takes the link from
            let mock = MockFirefox::start(false).await.unwrap();
            mock.bidi().respond_with(by.1, |_| {
                json!({"type": "error", "error": "unknown error", "message": "Error: NS_ERROR_UNKNOWN_PROTOCOL"})
            });
            // When the page is loaded, its load not told
            let reply = told_loading(&mock, by.clone(), told).await;
            // Then the reply is of the page, or fails without one
            let said = reply.as_ref().map_or_else(ToString::to_string, ts::text);
            assert!(said.contains(&expected), "{said}");
            assert!(!said.contains("notes"), "{said}");
            assert_eq!(mock.bidi().count("script.evaluate"), 0);
        }
    }

    /// #430 (Firefox): a call sent while the page before goes on to another is
    /// answered as given up once the page it loads goes on to one too, by a
    /// script: that page was shown, and the reply is of the other. One that
    /// shows no page (a 204) failed.
    #[tokio::test]
    async fn a_page_given_up_for_another_is_followed() {
        let given_up = "Navigation failed: NS_BINDING_ABORTED (http://127.0.0.1:8/first)";
        let other = "Navigated to http://127.0.0.1:8/second.";
        let page = shown_then(&[]);
        let mut unanswered = page[0].1.clone();
        unanswered["errorText"] = json!("NS_BINDING_ABORTED");
        let goes_on = [&page[..], &ts::document_of("n2", ("r2", OTHER_PAGE), 200)];
        let goes_on = [&goes_on.concat()[..], &[ts::load_of(OTHER_PAGE)]].concat();
        let no_page = vec![page[0].clone(), ("network.fetchError", unanswered)];
        for (told, expected) in [(goes_on, other), (no_page, given_up)] {
            // Given a Firefox that answers so, and tells the tab's pages
            let [by, ..] = ways_to_load();
            let mock = MockFirefox::start(false).await.unwrap();
            mock.bidi().respond_with(by.1, |_| {
                json!({"type": "error", "error": "unknown error", "message": "Error: NS_BINDING_ABORTED"})
            });
            page_with_point(&mock, json!(true));
            // When the page is loaded
            let reply = told_loading(&mock, by, told).await;
            // Then the reply is of the page the tab ends on, if it shows one
            let said = reply.as_ref().map_or_else(ToString::to_string, ts::text);
            assert!(said.starts_with(expected), "{said}");
        }
    }

    /// Firefox: a page may give itself another URL as it is left (a timer, or
    /// its `beforeunload` or `pagehide` handler, that calls `replaceState`).
    /// Firefox answers the command there, before or after it asks for the page
    /// of the call, and the reply named the page left: the one of the call is
    /// waited for, and fails when it gives none (a 204).
    #[tokio::test]
    async fn a_page_that_renames_itself_as_it_is_left_is_not_the_one_named() {
        let page = shown_then(&[ts::load_of(LOADED_PAGE)]);
        let mut unanswered = page[0].1.clone();
        unanswered["errorText"] = json!("NS_BINDING_ABORTED");
        let given_up = ("network.fetchError", unanswered);
        let starts = json!({"context": "ctx-0", "navigation": "n1", "url": LOADED_PAGE});
        let starts = ("browsingContext.navigationStarted", starts);
        let (there, none) = ("\"status\": 200", "failed: NS_BINDING_ABORTED");
        let [url, _, reload] = ways_to_load();
        for by in [url, reload] {
            for (told, later, expected) in [
                (vec![], page.clone(), there),
                (vec![], [&[starts.clone()][..], &page].concat(), there),
                (page[..1].to_vec(), page[1..].to_vec(), there),
                (vec![], vec![page[0].clone(), given_up.clone()], none),
                (page[..1].to_vec(), vec![given_up.clone()], none),
            ] {
                // Given a page that renames itself as the command is answered
                let mock = MockFirefox::start(false).await.unwrap();
                page_with_point(&mock, json!(true));
                let told = [told, vec![moves_itself()]].concat();
                // When the call's page comes later
                let later = tell_later(&mock, by.1, later);
                let (reply, ()) = tokio::join!(loading(&mock, by.clone(), told), later);
                // Then the reply is of it alone, or why there is none
                let said = reply.as_ref().map_or_else(ToString::to_string, ts::text);
                assert!(said.contains(expected), "{by:?}: {said}");
                assert!(
                    said.contains(LOADED_PAGE) && !said.contains("/moved"),
                    "{said}"
                );
            }
        }
    }

    /// Firefox: a URL that changes the fragment alone moves the tab within its
    /// page, which is told by the navigation of the call: nothing is waited
    /// for.
    #[tokio::test]
    async fn a_move_to_a_fragment_waits_for_no_page() {
        let [url, ..] = ways_to_load();
        let moved = json!({"context": "ctx-0", "navigation": "n1", "url": LOADED_PAGE});
        let moved = ("browsingContext.fragmentNavigated", moved);
        // Given a page that also renames itself once it is moved
        let told = vec![moved, moves_itself()];
        let mock = MockFirefox::start(false).await.unwrap();
        page_with_point(&mock, json!(true));
        // When it is navigated to a fragment
        let start = std::time::Instant::now();
        let body = ts::json_of(&loading(&mock, url, told).await.unwrap());
        // Then it is answered at once, where it is
        assert!(start.elapsed() < std::time::Duration::from_millis(900));
        assert_eq!(body["url"], "http://127.0.0.1:8/moved", "{body}");
    }

    /// Tells `events` 100 ms after `mock` gets `command`.
    async fn tell_later(mock: &MockFirefox, command: &str, events: Vec<(&str, Value)>) {
        ts::tell_during(mock, command, vec![]).await;
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        is_where_left(mock, &events);
        for (event, params) in events {
            mock.bidi().emit(event, params);
        }
    }

    /// Firefox: a history move is over once the tab is at a page or its load
    /// failed, though Firefox answers after 1 s that the history was not
    /// updated: its server had not answered by then, or the page has added an
    /// entry of its own as it loads, or as it is moved within itself
    /// (`pushState`). When the tab asked for no page it failed, as Firefox
    /// says.
    #[tokio::test]
    async fn a_move_firefox_gives_up_on_ends_with_its_page() {
        let [_, back, _] = ways_to_load();
        let page = ts::document_of("n1", ("r1", LOADED_PAGE), 200);
        let mut reset = page[0].1.clone();
        reset["errorText"] = json!("NS_ERROR_NET_RESET");
        let saved = json!({"context": "ctx-0", "navigation": "n1", "url": LOADED_PAGE});
        for (told, later, expected) in [
            (
                shown_then(&[moves_itself()]),
                vec![],
                "Went back to http://127.0.0.1:8/moved.",
            ),
            (
                page[..1].to_vec(),
                page[1..].to_vec(),
                "Went back to http://127.0.0.1:8/first.",
            ),
            (
                page[..1].to_vec(),
                vec![("network.fetchError", reset)],
                "Navigation failed: NS_ERROR_NET_RESET",
            ),
            (
                page[..1].to_vec(),
                vec![("browsingContext.downloadWillBegin", saved)],
                "Navigation failed: the URL is a download",
            ),
            (
                vec![moves_itself()],
                vec![],
                "Went back to http://127.0.0.1:8/moved.",
            ),
            (vec![], vec![], "History was not updated"),
        ] {
            // Given a Firefox that answers a move so, before the page is there
            let mock = MockFirefox::start(false).await.unwrap();
            mock.bidi().respond_with(back.1, |_| {
                json!({"type": "error", "error": "timeout", "message": "History was not updated for index \"1\" after 1000 ms"})
            });
            page_with_point(&mock, json!(true));
            // When the tab moves back
            let moving = told_loading(&mock, back.clone(), told);
            let (reply, ()) = tokio::join!(moving, tell_later(&mock, back.1, later));
            // Then the reply is of the page it got to, or why it did not
            let said = reply.as_ref().map_or_else(ToString::to_string, ts::text);
            assert!(said.contains(expected), "{said}");
        }
    }

    /// Firefox: a dialog a page opens as it loads fails what loaded it at
    /// once, naming it: a history move waited 30 s for the page, and a load
    /// answered at the page's `pushState` said that it had loaded.
    #[tokio::test]
    async fn a_dialog_as_a_page_loads_fails_every_way_to_it() {
        let dialog =
            json!({"context": "ctx-0", "type": "alert", "message": "hello", "handler": "ignore"});
        let dialog = ("browsingContext.userPromptOpened", dialog);
        for by in ways_to_load() {
            // Given a page that moves itself, then opens a dialog as it loads
            let mock = MockFirefox::start(false).await.unwrap();
            page_with_point(&mock, json!(false));
            let told = shown_then(&[moves_itself(), dialog.clone()]);
            // When it is loaded
            let command = by.1;
            let reply = tokio::time::timeout(ts::WAIT, loading(&mock, by, told)).await;
            // Then it fails at once, naming the dialog
            let error = reply.unwrap().unwrap_err().to_string();
            assert!(
                error.contains("\"hello\"") && error.contains(command),
                "{error}"
            );
        }
    }

    /// AUD-EV-21 (Firefox): a URL Firefox downloads fails, saying so (it
    /// used to answer "Navigated to <previous URL>").
    #[tokio::test]
    async fn download_fails_saying_so() {
        let attachment = json!([{"name": "Content-Disposition", "value": {"type": "string", "value": "attachment; filename=a.bin"}}]);
        let (_mock, handler) = navigation_answered(200, attachment).await;
        let args = json!({"url": "http://127.0.0.1:8/page"});
        let error = navigate(call("navigate", args), &handler)
            .await
            .unwrap_err()
            .to_string();
        let download = crate::handler::navigation::DOWNLOAD;
        assert_eq!(
            error,
            format!("Navigation failed: {download} (http://127.0.0.1:8/page)")
        );
        ts::stop(&handler).await;
    }

    /// The error of `tool` (`navigate` to `url`, or `reload`) on a Firefox
    /// that will not finish the navigation (its prompt waits) and asks for
    /// authentication at `url` a moment after it starts, failing if it took
    /// more than a few seconds.
    async fn asked_for_auth(tool: &str, url: &str) -> String {
        let (mock, handler) = navigation_answered(200, json!([])).await;
        let bidi = mock.bidi();
        // A tab opens before it navigates: Firefox answers until then.
        if tool != "open_tab" {
            bidi.stop_replying();
        }
        let asks = async {
            let mut context = json!("ctx-0");
            if tool == "open_tab" {
                let navigates = bidi.wait_for_command("browsingContext.navigate", ts::WAIT);
                context = navigates.await.unwrap().params["context"].clone();
                bidi.stop_replying();
            }
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            let request = json!({"request": "r9", "url": url, "method": "GET", "headers": []});
            bidi.emit(
                "network.beforeRequestSent",
                json!({"context": context, "navigation": "n9", "request": request}),
            );
            let header = json!([{"name": "WWW-Authenticate", "value": {"type": "string", "value": "Basic realm=\"bench\""}}]);
            let response = json!({"status": 401, "headers": header, "authChallenges": [{"scheme": "Basic", "realm": "bench"}]});
            bidi.emit("network.authRequired", json!({"context": context, "navigation": "n9", "request": request, "response": response, "isBlocked": false}));
        };
        let started = std::time::Instant::now();
        let navigation = async {
            match tool {
                "reload" => reload(call("reload", json!({})), &handler).await,
                "back" => navigate(call("navigate", json!({"history": "back"})), &handler).await,
                "open_tab" => open_tab(call("open_tab", json!({"url": url})), &handler).await,
                _ => navigate(call("navigate", json!({"url": url})), &handler).await,
            }
        };
        let (outcome, ()) = tokio::join!(navigation, asks);
        let elapsed = started.elapsed();
        assert!(elapsed < std::time::Duration::from_secs(5), "{elapsed:?}");
        outcome.unwrap_err().to_string()
    }

    /// ISSUE-50 (Firefox): a navigation that asks for HTTP authentication
    /// fails at once saying so (Firefox showed its prompt, and navigate
    /// waited 30 s and answered the previous page).
    #[tokio::test]
    async fn authentication_fails_at_once() {
        // Given a page behind HTTP authentication
        let url = "http://127.0.0.1:8/auth";
        // When navigate goes there, Then it fails at once, naming it
        let error = asked_for_auth("navigate", url).await;
        let expected = crate::handler::navigation::auth_required(Some("Basic realm=\"bench\""));
        assert_eq!(error, format!("Navigation failed: {expected} ({url})"));
    }

    /// ISSUE-50 (Firefox): a reload that meets HTTP authentication (the
    /// page now asks for it) fails at once too, with the request's URL.
    #[tokio::test]
    async fn reload_behind_authentication_fails_at_once() {
        // Given a page that now asks for HTTP authentication
        let url = "http://127.0.0.1:8/page";
        // When it is reloaded, Then the reload fails at once, naming it
        let error = asked_for_auth("reload", url).await;
        let expected = crate::handler::navigation::auth_required(Some("Basic realm=\"bench\""));
        assert_eq!(error, format!("Navigation failed: {expected} ({url})"));
    }

    /// #295 (Firefox): a move back to a page that now asks for HTTP
    /// authentication fails at once too, naming it: Firefox's prompt held
    /// the move, which failed with a raw `browsingContext.traverseHistory`
    /// error ("History was not updated ... after 1000 ms").
    #[tokio::test]
    async fn history_back_behind_authentication_fails_at_once() {
        // Given a previous page that now asks for HTTP authentication
        let url = "http://127.0.0.1:8/flip";
        // When the tab goes back, Then it fails at once, naming it
        let error = asked_for_auth("back", url).await;
        let expected = crate::handler::navigation::auth_required(Some("Basic realm=\"bench\""));
        assert_eq!(error, format!("Navigation failed: {expected} ({url})"));
    }

    /// #387 (Firefox): `open_tab` with a URL that asks for HTTP
    /// authentication fails at once too: it waited 30 s and answered a blank
    /// tab as opened.
    #[tokio::test]
    async fn open_tab_behind_authentication_fails_at_once() {
        // Given a page behind HTTP authentication
        let url = "http://127.0.0.1:8/auth";
        // When a tab is opened there, Then it fails at once, naming it
        let error = asked_for_auth("open_tab", url).await;
        let expected = crate::handler::navigation::auth_required(Some("Basic realm=\"bench\""));
        assert!(
            error.starts_with(&format!("Navigation failed: {expected} ({url})")),
            "{error}"
        );
    }

    /// #387 (Firefox): a proxy's 407 that `enable_proxy_auth` holds lets the
    /// navigation end: the page loads, or, once the proxy asked more times
    /// than it is answered, the call fails naming the proxy. The call failed
    /// at the first one, as the page's, while the page loaded.
    #[tokio::test]
    async fn a_proxy_challenge_being_answered_does_not_end_the_navigation() {
        let wait = |ms| tokio::time::sleep(std::time::Duration::from_millis(ms));
        let url = "http://127.0.0.1:8/page";
        let corp = "Basic realm=\"corp\"";
        let header =
            json!([{"name": "Proxy-Authenticate", "value": {"type": "string", "value": corp}}]);
        let asked = json!({"context": "ctx-0", "navigation": "n1", "isBlocked": true,
            "request": {"request": "r1", "url": url, "method": "GET", "headers": []},
            "response": {"status": 407, "headers": header}});
        for (challenges, rejected) in [(1, false), (3, true)] {
            // Given a navigation that ends, the proxy asking so many times first
            let (mock, handler) = navigation_answered(200, json!([])).await;
            let session = handler.firefox(None).await.unwrap();
            let (_, tab) = session.tab(None).await.unwrap();
            let navigation = async {
                wait(300).await;
                Ok(())
            };
            let ask = || mock.bidi().emit("network.authRequired", asked.clone());
            let asks = async {
                wait(50).await;
                (0..challenges).for_each(|_| ask());
            };
            // When it runs
            let (outcome, ()) = tokio::join!(unless_auth(&tab, navigation), asks);
            // Then only rejected credentials fail it, as the proxy's
            assert_eq!(tab.network.lock().await.auth_asked(), challenges);
            let reason = crate::handler::navigation::proxy_auth_required(Some(corp));
            let failure = rejected.then(|| format!("Navigation failed: {reason} ({url})"));
            assert_eq!(outcome.err().map(|e| e.to_string()), failure);
            ts::stop(&handler).await;
        }
    }

    /// Firefox, headless: a navigation whose login prompt the server closed
    /// ends on the page that asked, and fails naming the login all the same;
    /// one that does not end fails too, once [`CLOSED_WAIT`] passed.
    #[tokio::test]
    async fn a_navigation_whose_prompt_was_closed_ends_then_fails() {
        let url = "http://127.0.0.1:8/auth";
        let basic = "Basic realm=\"bench\"";
        let header =
            json!([{"name": "WWW-Authenticate", "value": {"type": "string", "value": basic}}]);
        let asked = json!({"context": "ctx-0", "navigation": "n1", "isBlocked": true, "intercepts": ["own"],
            "request": {"request": "r1", "url": url, "method": "GET", "headers": []},
            "response": {"status": 401, "headers": header}});
        for (ends, time) in [(true, 300), (false, 60_000)] {
            // Given a session that closes the prompts nobody sees
            let mock = MockFirefox::start(false).await.unwrap();
            mock.bidi()
                .respond_with("network.addIntercept", |_| json!({"intercept": "own"}));
            let handler = ts::handler(&mock);
            let session = handler.firefox(None).await.unwrap();
            let (_, tab) = session.tab(None).await.unwrap();
            let ended = std::sync::atomic::AtomicBool::new(false);
            // When a navigation asks for a login
            let navigation = async {
                mock.bidi().emit("network.beforeRequestSent", asked.clone());
                mock.bidi().emit("network.authRequired", asked.clone());
                tokio::time::sleep(std::time::Duration::from_millis(time)).await;
                ended.store(true, std::sync::atomic::Ordering::SeqCst);
                Ok(())
            };
            let started = std::time::Instant::now();
            let outcome = unless_auth(&tab, navigation).await;
            // Then it ends first, if it does, and the call fails naming it
            assert_eq!(ended.load(std::sync::atomic::Ordering::SeqCst), ends);
            assert!(ends || started.elapsed() >= CLOSED_WAIT);
            let reason = crate::handler::navigation::auth_required(Some(basic));
            let failure = format!("Navigation failed: {reason} ({url})");
            assert_eq!(outcome.unwrap_err().to_string(), failure);
            ts::stop(&handler).await;
        }
    }

    /// ISSUE-39 (Firefox): a navigation Firefox turns into a download (a
    /// type it saves, without Content-Disposition) fails as on Chrome; it
    /// answered "Navigated to <previous URL>".
    #[tokio::test]
    async fn saved_types_fail_as_downloads() {
        let (mock, handler) = navigation_answered(200, json!([])).await;
        let download = json!({"context": "ctx-0", "navigation": "n1", "url": "http://127.0.0.1:8/file.csv", "suggestedFilename": "file.csv"});
        mock.bidi()
            .emit("browsingContext.downloadWillBegin", download);
        let args = json!({"url": "http://127.0.0.1:8/file.csv"});
        let error = navigate(call("navigate", args), &handler)
            .await
            .unwrap_err()
            .to_string();
        let expected = crate::handler::navigation::DOWNLOAD;
        assert_eq!(
            error,
            format!("Navigation failed: {expected} (http://127.0.0.1:8/file.csv)")
        );
        ts::stop(&handler).await;
    }

    /// BID-12 / NAV-01 / NAV-02: navigate waits for completion and answers
    /// the committed URL (after redirects) in the shared shape.
    #[tokio::test]
    async fn navigate_waits_for_complete() {
        // Given a Firefox instance whose navigation to /start ends on /final
        let mock = MockFirefox::start(false).await.unwrap();
        mock.bidi().respond_with("browsingContext.getTree", |_| {
            json!({"contexts": [{"context": "ctx-0", "url": "http://127.0.0.1:8/final", "children": null}]})
        });
        let handler = ts::handler(&mock);
        // When navigate runs
        let url = "http://127.0.0.1:8/start";
        let reply = navigate(call("navigate", json!({"url": url})), &handler)
            .await
            .unwrap();
        // Then browsingContext.navigate waited for "complete"
        let sent = mock.bidi().commands_named("browsingContext.navigate");
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].params["wait"], "complete");
        assert_eq!(sent[0].params["url"], url);
        // And the reply has the final URL, the tab and the BiDi ids
        assert!(ts::text(&reply).starts_with("Navigated to http://127.0.0.1:8/final."));
        let body = ts::json_of(&reply);
        assert_eq!(body["url"], "http://127.0.0.1:8/final");
        assert_eq!(body["tab_id"], "tab-1");
        assert!(body["browser"]["navigation"].is_string(), "{body}");
        assert_eq!(
            mock.bidi()
                .commands_named("browsingContext.getTree")
                .last()
                .unwrap()
                .params,
            json!({"root": "ctx-0", "maxDepth": 0})
        );
        ts::stop(&handler).await;
    }

    /// NAV-05 (#105, Firefox): with --local, a navigation that a redirect
    /// takes to an address that is not local fails naming --local and that
    /// URL, and the tab is sent back to about:blank.
    #[tokio::test]
    async fn local_mode_refuses_a_redirect_to_a_remote_address() {
        // Given a --local Firefox whose navigation to a local URL ends remote
        let mock = MockFirefox::start(false).await.unwrap();
        let loaded = json!({"navigation": "n1", "url": "http://127.0.0.2:8/m.html"});
        let handler = taken_to("http://127.0.0.2:8/m.html", &mock, "about:blank", loaded);
        // When navigate runs
        let args = json!({"url": "http://127.0.0.1:8/redirect"});
        let error = navigate(call("navigate", args), &handler)
            .await
            .unwrap_err()
            .to_string();
        // Then it fails naming --local and the remote origin (not its path)
        assert!(
            error.contains("--local") && error.ends_with("(http://127.0.0.2:8)"),
            "{error}"
        );
        // And the tab was sent back to about:blank, waiting for it
        let sent = mock.bidi().commands_named("browsingContext.navigate");
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[1].params["url"], "about:blank");
        assert_eq!(sent[1].params["wait"], "complete");
        ts::stop(&handler).await;
    }

    /// NAV-06 / NAV-07 (#105, Firefox): with --local, a history move or a
    /// reload that ends on an address that is not local fails the same way.
    #[tokio::test]
    async fn local_mode_refuses_history_and_reload_that_end_remote() {
        // Given a --local Firefox tab whose page is now remote
        let mock = MockFirefox::start(false).await.unwrap();
        let loaded = json!({"navigation": "n2", "url": "http://127.0.0.2:8/m.html"});
        let handler = taken_to("http://127.0.0.2:8/m.html", &mock, "about:blank", loaded);
        page_with_point(&mock, json!(true));
        // When it goes back, then reloads
        let back = navigate(call("navigate", json!({"history": "back"})), &handler).await;
        let reloaded = reload(call("reload", json!({})), &handler).await;
        // Then both fail naming --local, and the tab is sent to about:blank
        for result in [back, reloaded] {
            let error = result.unwrap_err().to_string();
            assert!(
                error.contains("--local") && error.ends_with("(http://127.0.0.2:8)"),
                "{error}"
            );
        }
        let sent = mock.bidi().commands_named("browsingContext.navigate");
        assert_eq!(sent.len(), 2);
        assert!(sent.iter().all(|c| c.params["url"] == "about:blank"));
        ts::stop(&handler).await;
    }

    /// A --local Firefox with a tab at `before`, which navigations, history
    /// moves and reloads take to `landed`, answered `reply`; about:blank loads.
    fn taken_to(
        landed: &'static str,
        mock: &MockFirefox,
        before: &str,
        reply: Value,
    ) -> McpHandler {
        let at = Arc::new(std::sync::Mutex::new(before.to_string()));
        let now = at.clone();
        let moves = move |params: &Value| {
            let blank = params["url"] == "about:blank";
            *at.lock().unwrap() = if blank { "about:blank" } else { landed }.to_string();
            match blank {
                true => json!({"navigation": "n2", "url": "about:blank"}),
                false => reply.clone(),
            }
        };
        let bidi = mock.bidi();
        for method in ["navigate", "traverseHistory", "reload"] {
            bidi.respond_with(&format!("browsingContext.{method}"), moves.clone());
        }
        bidi.respond_with("browsingContext.handleUserPrompt", |_| json!({}));
        bidi.respond_with("browsingContext.getTree", move |_| {
            let url = now.lock().unwrap().clone();
            json!({"contexts": [{"context": "ctx-0", "url": url, "children": null}]})
        });
        let mut handler = ts::handler(mock);
        handler.flags.local = true;
        handler
    }

    /// [`taken_to`], each failing (as a prompt the page opens while loading
    /// fails them).
    fn failing_on(mock: &MockFirefox, before: &str, landed: &'static str) -> McpHandler {
        let failed = json!({"type": "error", "error": "unknown error", "message": "Error: X"});
        taken_to(landed, mock, before, failed)
    }

    /// The `navigate` (to a URL, then back) and `reload` errors on `handler`.
    async fn navigation_errors(handler: &McpHandler) -> Vec<String> {
        let to = json!({"url": "http://127.0.0.1:8/redirect"});
        let results = [
            navigate(call("navigate", to), handler).await,
            navigate(call("navigate", json!({"history": "back"})), handler).await,
            reload(call("reload", json!({})), handler).await,
        ];
        results
            .into_iter()
            .map(|r| r.unwrap_err().to_string())
            .collect()
    }

    /// NAV-08 (#117, Firefox): with --local, a navigation, history move or
    /// reload that fails (a prompt of the page) once the tab is on an
    /// address that is not local fails as --local, not with its own error
    /// (the prompt's text): the prompt is dismissed and the tab sent back
    /// to about:blank, so no later tool reads the page.
    #[tokio::test]
    async fn local_mode_refuses_a_failed_navigation_that_ends_remote() {
        // Given a --local Firefox whose navigations fail on a remote page
        let mock = MockFirefox::start(false).await.unwrap();
        let local = "http://127.0.0.1:8/page.html";
        let handler = failing_on(&mock, local, "http://127.0.0.2:8/alert.html");
        // When navigate, history back and reload run
        for error in navigation_errors(&handler).await {
            // Then each fails naming --local and the remote origin
            assert!(
                error.contains("--local") && error.ends_with("(http://127.0.0.2:8)"),
                "{error}"
            );
        }
        // And each dismissed the prompt, then sent the tab to about:blank
        let dismissed = mock
            .bidi()
            .commands_named("browsingContext.handleUserPrompt");
        assert_eq!(dismissed.len(), 3);
        assert_eq!(
            dismissed[0].params,
            json!({"context": "ctx-0", "accept": false})
        );
        let blank = mock.bidi().commands_named("browsingContext.navigate");
        assert_eq!(
            blank
                .iter()
                .filter(|c| c.params["url"] == "about:blank")
                .count(),
            3
        );
        ts::stop(&handler).await;
    }

    /// #432 (Firefox): a page that is not local, where a click led, fails as
    /// --local once a call loads it again, as on Chrome: the call took the tab
    /// there, though its URL is the same (it opens an alert as it loads).
    #[tokio::test]
    async fn local_mode_refuses_a_remote_page_loaded_again() {
        // Given a --local Firefox on a remote page, whose reload fails
        let there = "http://127.0.0.2:8/there";
        let mock = MockFirefox::start(false).await.unwrap();
        let handler = failing_on(&mock, there, there);
        // When it is reloaded, and shown again
        let shown = json!({"context": "ctx-0", "navigation": "n5", "timestamp": 1, "url": there});
        let shown = vec![("browsingContext.navigationCommitted", shown)];
        let telling = ts::tell_during(&mock, "browsingContext.reload", shown);
        let (reloaded, ()) = tokio::join!(reload(call("reload", json!({})), &handler), telling);
        // Then it fails naming --local, and the tab is sent to about:blank
        let error = reloaded.unwrap_err().to_string();
        assert!(error.contains("--local"), "{error}");
        let sent = mock.bidi().commands_named("browsingContext.navigate");
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].params["url"], "about:blank");
        ts::stop(&handler).await;
    }

    /// NAV-08 (#117, Firefox): a failure on a local page keeps its error, as
    /// does one that takes the tab nowhere from a page that is not local, where
    /// a click led it: a page that asks before it is left, a 204 (#432).
    #[tokio::test]
    async fn local_mode_keeps_a_failure_that_does_not_end_remote() {
        for (before, landed) in [
            (
                "http://127.0.0.1:8/page.html",
                "http://127.0.0.1:8/alert.html",
            ),
            ("http://127.0.0.2:8/there", "http://127.0.0.2:8/there"),
        ] {
            // Given a --local Firefox whose navigations fail there
            let mock = MockFirefox::start(false).await.unwrap();
            let handler = failing_on(&mock, before, landed);
            // When navigate, history back and reload run
            for error in navigation_errors(&handler).await {
                // Then each fails with its own error
                assert!(!error.contains("--local"), "{landed}: {error}");
            }
            // And nothing was dismissed or blanked
            assert_eq!(mock.bidi().count("browsingContext.handleUserPrompt"), 0);
            let navigated = mock.bidi().commands_named("browsingContext.navigate");
            assert_eq!(navigated.len(), 1, "{landed}");
            ts::stop(&handler).await;
        }
    }

    /// Firefox's reply to a navigation to an unknown host (Firefox 157).
    fn unknown_host(mock: &MockFirefox) {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/bidi/navigate-unknown-host.json"
        ))
        .unwrap();
        mock.bidi()
            .respond_with("browsingContext.navigate", move |_| fixture.clone());
    }

    /// NAV-03: a network error fails with the same wording as on Chrome.
    #[tokio::test]
    async fn unknown_host_fails_navigation() {
        // Given a host Firefox cannot resolve
        let mock = MockFirefox::start(false).await.unwrap();
        unknown_host(&mock);
        let handler = ts::handler(&mock);
        // When navigate runs
        let args = json!({"url": "http://nonexistent-host.invalid/"});
        let error = navigate(call("navigate", args), &handler)
            .await
            .unwrap_err();
        // Then it fails with Firefox's code and the URL
        assert_eq!(
            error.to_string(),
            "Navigation failed: NS_ERROR_UNKNOWN_HOST (http://nonexistent-host.invalid/)"
        );
        ts::stop(&handler).await;
    }

    /// NAV-04: open_tab to an unreachable host fails and names the tab,
    /// created blank and registered before the navigation.
    #[tokio::test]
    async fn open_tab_with_bad_url_fails_naming_the_tab() {
        // Given a host Firefox cannot resolve
        let mock = MockFirefox::start(false).await.unwrap();
        unknown_host(&mock);
        let handler = ts::handler(&mock);
        // When open_tab opens it
        let args = json!({"url": "http://nonexistent-host.invalid/"});
        let error = open_tab(call("open_tab", args), &handler)
            .await
            .unwrap_err()
            .to_string();
        // Then the error names the tab that stays open
        assert_eq!(
            error,
            "Navigation failed: NS_ERROR_UNKNOWN_HOST (http://nonexistent-host.invalid/). The tab stays open as tab-2 (close it with close_tab)."
        );
        let created = mock.bidi().commands_named("browsingContext.create");
        assert_eq!(created.len(), 1);
        let navigated = mock.bidi().commands_named("browsingContext.navigate");
        assert_eq!(navigated[0].params["wait"], "complete");
        ts::stop(&handler).await;
    }

    /// Tells `events` of the tab that goes to a URL next, whichever it is.
    async fn tell_where_it_goes(mock: &MockFirefox, events: Vec<(&str, Value)>) {
        let bidi = mock.bidi();
        let navigates = bidi.wait_for_command("browsingContext.navigate", ts::WAIT);
        let context = navigates.await.unwrap().params["context"].clone();
        for (event, mut params) in events {
            params["context"] = context.clone();
            bidi.emit(event, params);
        }
    }

    /// #437 (Firefox): `open_tab` says of the page what `navigate` does: it
    /// notes that the server answered an error, and fails for a URL Firefox
    /// downloads, which it answered as a tab opened on a blank page.
    #[tokio::test]
    async fn open_tab_says_of_the_page_what_navigate_does() {
        let url = "http://127.0.0.1:8/page";
        let page = ts::document_of("n1", ("r1", url), 404);
        let saved = json!({"context": "ctx-0", "navigation": "n1", "url": url});
        let saved = ("browsingContext.downloadWillBegin", saved);
        let noted = "\"notes\":[\"the server answered HTTP 404\"]";
        let download = crate::handler::navigation::DOWNLOAD;
        let failed = format!("Navigation failed: {download} ({url}). The tab stays open as tab-");
        for (told, at, expected) in [
            ([&page[..], &[ts::load_of(url)]].concat(), url, noted),
            (vec![page[0].clone(), saved], "about:blank", &failed),
        ] {
            // Given a Firefox that tells so of the page of a new tab
            let mock = MockFirefox::start(false).await.unwrap();
            let bidi = mock.bidi();
            bidi.respond_with(
                "browsingContext.navigate",
                move |_| json!({"navigation": "n1", "url": url}),
            );
            bidi.respond_with("browsingContext.getTree", move |params| {
                let context = params["root"].as_str().unwrap_or("ctx-0");
                json!({"contexts": [{"context": context, "url": at, "children": null}]})
            });
            let handler = ts::handler(&mock);
            // When open_tab opens it
            let opening = open_tab(call("open_tab", json!({"url": url})), &handler);
            let (reply, ()) = tokio::join!(opening, tell_where_it_goes(&mock, told));
            // Then it says so
            let said = reply.as_ref().map_or_else(ToString::to_string, ts::text);
            assert!(said.contains(expected), "{said}");
            ts::stop(&handler).await;
        }
    }

    /// #180: open_tab takes the session's untouched blank start tab, with
    /// the label asked for, instead of opening a second tab beside it.
    #[tokio::test]
    async fn open_tab_takes_the_untouched_start_tab() {
        // Given a Firefox whose only tab is blank, with nothing in its history
        let mock = MockFirefox::start(false).await.unwrap();
        mock.bidi().respond_with(
            "browsingContext.getTree",
            |_| json!({"contexts": [{"context": "ctx-0", "url": "about:blank", "children": null}]}),
        );
        mock.bidi().respond_with("script.evaluate", |_| {
            evaluate_success(json!({"type": "boolean", "value": true}))
        });
        let handler = ts::handler(&mock);
        // When open_tab opens a blank tab labelled "main"
        let args = json!({"label": "main"});
        let reply = ts::json_of(&open_tab(call("open_tab", args), &handler).await.unwrap());
        // Then the start tab is used, now labelled, and no tab was created
        assert_eq!(reply["tab_id"], "tab-1");
        assert_eq!(reply["target_id"], "ctx-0");
        assert_eq!(mock.bidi().count("browsingContext.create"), 0);
        let session = handler.firefox(None).await.unwrap();
        assert_eq!(
            read(&session.tabs).tabs["tab-1"].label.as_deref(),
            Some("main")
        );
        // And the next open_tab opens a tab of its own
        let reply = ts::json_of(
            &open_tab(call("open_tab", json!({})), &handler)
                .await
                .unwrap(),
        );
        assert_eq!(reply["tab_id"], "tab-2");
        assert_eq!(mock.bidi().count("browsingContext.create"), 1);
        ts::stop(&handler).await;
    }

    /// #340 (Firefox): a tab asked for in the background is created behind
    /// the one shown (`browsingContext.create` with `background`), never
    /// the start tab, and neither made active nor brought to the front.
    #[tokio::test]
    async fn open_tab_in_the_background_leaves_the_active_tab() {
        // Given a Firefox whose start tab is the active one
        let mock = MockFirefox::start(false).await.unwrap();
        mock.bidi().respond_with(
            "browsingContext.getTree",
            |_| json!({"contexts": [{"context": "ctx-0", "url": "about:blank", "children": null}]}),
        );
        let handler = ts::handler(&mock);
        let session = handler.firefox(None).await.unwrap();
        session.browser().await.unwrap();
        let activated = mock.bidi().count("browsingContext.activate");
        // When open_tab opens a tab in the background
        let args = json!({"background": true});
        let reply = ts::json_of(&open_tab(call("open_tab", args), &handler).await.unwrap());
        // Then a tab is created in the background, the start tab stays
        // active, nothing is brought to the front, and the reply says so
        let created = mock.bidi().commands_named("browsingContext.create");
        assert_eq!(
            created[0].params,
            json!({"type": "tab", "background": true})
        );
        assert_eq!(reply["tab_id"], "tab-2");
        assert_eq!(reply["active"], false);
        assert_eq!(read(&session.tabs).active.as_deref(), Some("tab-1"));
        assert_eq!(mock.bidi().count("browsingContext.activate"), activated);
        ts::stop(&handler).await;
    }

    /// #342 (Firefox): a tab opened in the background while the active
    /// tab closes (a close_tab sent with it) becomes the active tab, and
    /// is brought to the front: it was left hidden, no tab shown.
    #[tokio::test]
    async fn a_background_tab_made_active_meanwhile_is_shown() {
        // Given a Firefox whose start tab is the active one
        let mock = MockFirefox::start(false).await.unwrap();
        mock.bidi().respond_with(
            "browsingContext.getTree",
            |_| json!({"contexts": [{"context": "ctx-0", "url": "about:blank", "children": null}]}),
        );
        let handler = ts::handler(&mock);
        let session = handler.firefox(None).await.unwrap();
        session.browser().await.unwrap();
        // And the active tab closing while the background tab is created
        let closing = session.clone();
        mock.bidi()
            .respond_with("browsingContext.create", move |_| {
                write(&closing.tabs).remove("tab-1");
                json!({"context": "ctx-9"})
            });
        // When open_tab opens a tab in the background
        let args = json!({"background": true});
        let reply = ts::json_of(&open_tab(call("open_tab", args), &handler).await.unwrap());
        // Then it is the active tab, brought to the front
        assert_eq!(
            (reply["tab_id"].as_str(), reply["active"].as_bool()),
            (Some("tab-2"), Some(true))
        );
        let fronted = mock.bidi().commands_named("browsingContext.activate");
        assert_eq!(
            fronted.last().map(|c| c.params["context"].clone()),
            Some(json!("ctx-9"))
        );
        ts::stop(&handler).await;
    }

    /// #187 (Firefox): the start tab is taken once. An open_tab without a
    /// label or a URL leaves it blank and unlabelled: the next open_tab
    /// opens a tab of its own instead of taking it again.
    #[tokio::test]
    async fn open_tab_takes_the_start_tab_only_once() {
        // Given a Firefox whose only tab is blank, with nothing in its history
        let mock = MockFirefox::start(false).await.unwrap();
        mock.bidi().respond_with(
            "browsingContext.getTree",
            |_| json!({"contexts": [{"context": "ctx-0", "url": "about:blank", "children": null}]}),
        );
        mock.bidi().respond_with("script.evaluate", |_| {
            evaluate_success(json!({"type": "boolean", "value": true}))
        });
        let handler = ts::handler(&mock);
        // When open_tab runs twice, without a label or a URL
        let open = || open_tab(call("open_tab", json!({})), &handler);
        let first = ts::json_of(&open().await.unwrap());
        let second = ts::json_of(&open().await.unwrap());
        // Then the first took the start tab and the second opened its own
        assert_eq!(first["tab_id"], "tab-1");
        assert_eq!(second["tab_id"], "tab-2");
        assert_eq!(mock.bidi().count("browsingContext.create"), 1);
        ts::stop(&handler).await;
    }

    /// ISSUE-58 (Firefox): a reload aborted as NS_BINDING_ABORTED (a page
    /// mounting iframes right after load) is retried once after a pause.
    #[tokio::test]
    async fn aborted_reload_is_retried_once() {
        // Given a Firefox that aborts the first reload and answers the second
        let mock = MockFirefox::start(false).await.unwrap();
        let first = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let aborted = first.clone();
        mock.bidi().respond_with("browsingContext.reload", move |_| {
            if aborted.swap(false, std::sync::atomic::Ordering::SeqCst) {
                json!({"type": "error", "error": "unknown error", "message": "Error: NS_BINDING_ABORTED"})
            } else {
                json!({"navigation": "n2", "url": "http://127.0.0.1:8/page"})
            }
        });
        mock.bidi().respond_with("browsingContext.getTree", |_| {
            json!({"contexts": [{"context": "ctx-0", "url": "http://127.0.0.1:8/page", "children": null}]})
        });
        let handler = ts::handler(&mock);
        // When reload runs, Then it answers the second attempt, only two sent
        let reply = reload(call("reload", json!({})), &handler).await.unwrap();
        assert!(ts::text(&reply).starts_with("Page reloaded."));
        assert_eq!(mock.bidi().count("browsingContext.reload"), 2);
    }

    /// NAV-05: reload answers the same shape as navigate.
    #[tokio::test]
    async fn reload_reports_url() {
        // Given a Firefox tab
        let mock = MockFirefox::start(false).await.unwrap();
        mock.bidi().respond_with(
            "browsingContext.reload",
            |_| json!({"navigation": "n2", "url": "http://127.0.0.1:8/page"}),
        );
        mock.bidi().respond_with("browsingContext.getTree", |_| {
            json!({"contexts": [{"context": "ctx-0", "url": "http://127.0.0.1:8/page", "children": null}]})
        });
        let handler = ts::handler(&mock);
        // When reload runs
        let reply = reload(call("reload", json!({})), &handler).await.unwrap();
        // Then it reports the URL in the shared shape
        assert!(ts::text(&reply).starts_with("Page reloaded."));
        let body = ts::json_of(&reply);
        assert_eq!(body["url"], "http://127.0.0.1:8/page");
        assert_eq!(body["tab_id"], "tab-1");
        assert_eq!(body["browser"]["navigation"], "n2");
        assert_eq!(
            mock.bidi().commands_named("browsingContext.reload")[0].params["wait"],
            "complete"
        );
        ts::stop(&handler).await;
    }

    /// ISSUE-31 (Firefox): history 'back' traverses one entry back, waits
    /// for the document to finish loading and reports its URL; at the
    /// first entry it fails without moving.
    #[tokio::test]
    async fn history_back_traverses_one_entry() {
        // Given a Firefox tab with a previous page
        let mock = MockFirefox::start(false).await.unwrap();
        mock.bidi().respond_with(
            "browsingContext.traverseHistory",
            |_| json!({"type": "success", "result": {}}),
        );
        mock.bidi().respond_with("browsingContext.getTree", |_| {
            json!({"contexts": [{"context": "ctx-0", "url": "http://127.0.0.1:8/one", "children": null}]})
        });
        page_with_point(&mock, json!(true));
        let handler = ts::handler(&mock);
        // When it goes back
        let reply = navigate(call("navigate", json!({"history": "back"})), &handler)
            .await
            .unwrap();
        // Then one entry back is traversed and reported
        let sent = &mock
            .bidi()
            .commands_named("browsingContext.traverseHistory")[0]
            .params;
        assert_eq!(sent, &json!({"context": "ctx-0", "delta": -1}));
        assert!(ts::text(&reply).starts_with("Went back to http://127.0.0.1:8/one."));
        assert!(ts::json_of(&reply).get("notes").is_none());
        ts::stop(&handler).await;
    }

    /// ISSUE-31 (Firefox): no entry there is a clear error.
    #[tokio::test]
    async fn history_without_an_entry_fails() {
        let mock = MockFirefox::start(false).await.unwrap();
        mock.bidi().respond_with("browsingContext.traverseHistory", |_| {
            json!({"type": "error", "error": "no such history entry", "message": "No history entry at delta 1"})
        });
        let handler = ts::handler(&mock);
        let error = navigate(call("navigate", json!({"history": "forward"})), &handler)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("no next page"), "{error}");
        ts::stop(&handler).await;
    }

    /// A Firefox page where the element to drag is at (10, 20), the drop
    /// target at (110, 220), and the HTML5 replay answers `html5`.
    fn drag_page(mock: &MockFirefox, html5: Value) {
        mock.bidi().respond_with("script.evaluate", move |params| {
            let expression = params["expression"].as_str().unwrap_or_default();
            let value = if expression.contains("labelOf") {
                json!({"status": "ok", "x": 10, "y": 20})
            } else if expression.contains("DataTransfer") {
                html5.clone()
            } else if expression.contains("'dragstart', stop") {
                json!(true)
            } else {
                json!({"status": "ok", "x": 110, "y": 220})
            };
            evaluate_success(ts::remote(&value))
        });
    }

    /// ISSUE-81 (Firefox): `wheel: true` dispatches a BiDi wheel action at
    /// the element's point.
    #[tokio::test]
    async fn wheel_dispatches_a_wheel_action() {
        let mock = MockFirefox::start(false).await.unwrap();
        drag_page(&mock, json!(false));
        let handler = ts::handler(&mock);
        let args = json!({"selector": "#map", "wheel": true, "x": 5, "y": -120});
        let reply = scroll(call("scroll", args), &handler).await.unwrap();
        // (after the mouse reached the element, to check it there: #255)
        let sent = mock.bidi().commands_named("input.performActions");
        let wheel = &sent[1].params["actions"][0];
        assert_eq!(
            (wheel["type"].clone(), wheel["id"].clone()),
            (json!("wheel"), json!("wheel"))
        );
        let expected = json!({"type": "scroll", "x": 10, "y": 20, "deltaX": 5, "deltaY": -120, "origin": "viewport"});
        assert_eq!(wheel["actions"][0], expected);
        assert!(ts::text(&reply).starts_with("Dispatched a wheel event (deltaX 5, deltaY -120)"));
        ts::stop(&handler).await;
    }

    /// The pointer actions of every `input.performActions` the mock got.
    fn pointer_actions(mock: &MockFirefox) -> Vec<Value> {
        mock.bidi()
            .commands_named("input.performActions")
            .iter()
            .flat_map(|c| {
                c.params["actions"][0]["actions"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
            })
            .collect()
    }

    /// ISSUE-30 (Firefox): without an HTML5 drag the element is dragged
    /// with pointer actions: press, moves (each after a pause) with the
    /// button held, release on the target.
    #[tokio::test]
    async fn drag_uses_pointer_actions() {
        // Given a pointer-driven element
        let mock = MockFirefox::start(false).await.unwrap();
        drag_page(&mock, json!({"status": "pointer"}));
        let handler = ts::handler(&mock);
        // When it is dragged
        let args = json!({"from": "#knob", "to": "#zone"});
        let reply = drag(call("drag", args), &handler).await.unwrap();
        // Then the pointer presses, moves every step and releases
        let actions = pointer_actions(&mock);
        let kinds: Vec<&str> = actions.iter().filter_map(|a| a["type"].as_str()).collect();
        // (the first move is the check's, with the mouse on '#knob': #255)
        assert_eq!(&kinds[..3], ["pointerMove", "pointerMove", "pointerDown"]);
        assert_eq!(kinds.last(), Some(&"pointerUp"));
        assert_eq!(kinds.iter().filter(|k| **k == "pointerMove").count(), 12);
        assert_eq!(kinds.iter().filter(|k| **k == "pause").count(), 11);
        let last_move = actions
            .iter()
            .rev()
            .find(|a| a["type"] == "pointerMove")
            .unwrap();
        assert_eq!(
            (last_move["x"].clone(), last_move["y"].clone()),
            (json!(110), json!(220))
        );
        assert!(ts::text(&reply).starts_with("Dragged '#knob' onto '#zone'"));
        assert!(!ts::text(&reply).contains("Note:"));
        ts::stop(&handler).await;
    }

    /// ISSUE-30 (Firefox): an HTML5 drag the press started is replayed by
    /// script; the button is only moved to the target and released, and
    /// the reply says so.
    #[tokio::test]
    async fn drag_replays_html5_on_firefox() {
        let mock = MockFirefox::start(false).await.unwrap();
        drag_page(&mock, json!({"status": "simulated", "dropped": true}));
        let handler = ts::handler(&mock);
        let args = json!({"from": "#card", "to": "#column"});
        let reply = drag(call("drag", args), &handler).await.unwrap();
        let actions = pointer_actions(&mock);
        let moves = actions
            .iter()
            .filter(|a| a["type"] == "pointerMove")
            .count();
        assert_eq!(
            moves, 4,
            "the check's (#255), start, first step, target: {actions:?}"
        );
        let text = ts::text(&reply);
        assert!(
            text.contains("dispatched by script along the path; the target accepted the drop"),
            "{text}"
        );
        ts::stop(&handler).await;
    }

    /// Has the page of `mock`, which answers nothing more, pause as it is sent `command`.
    async fn pauses_at(mock: &MockFirefox, command: &str) {
        mock.bidi().stop_replying();
        mock.bidi().clear_commands();
        let sent = mock.bidi().wait_for_command(command, ts::WAIT).await;
        sent.unwrap();
        // The race asks where the tab is paused before it listens for a pause.
        tokio::time::sleep(debugger::PAUSE_POLL * 2).await;
        mock.rdp().unwrap().pause("breakpoint", None);
    }

    /// What `on` says when it reads its page for a `reading` and that pauses.
    async fn said_as_it_reads(on: &OnTab<'_>, reading: &str) -> String {
        if reading == "a field" {
            return match FillOps::prepare(on, "the field").await.unwrap() {
                Err(paused) => paused.after("It was not readied"),
                Ok(ready) => panic!("{ready}"),
            };
        }
        if reading == "a snippet" {
            let snippet = page::run_snippet(on.tab, "1");
            return on.read("drag", snippet).await.unwrap_err().to_string();
        }
        let check = PointOnTab {
            on,
            expression: "1".into(),
            action: "dragged",
        };
        check.check().await.unwrap_err().to_string()
    }

    /// #463 (Firefox): a page that pauses while a tool reads it is why nothing is done: an
    /// element is not looked for under the mouse, as Firefox finds `<html>` at every point
    /// of a paused page, and a field that it pauses in as it is readied got no text.
    #[tokio::test]
    async fn a_page_that_pauses_as_it_is_read_is_why_nothing_was_done() {
        let paused = "The page paused in the debugger";
        let missed = "Nothing was dragged: the page paused before it.";
        for (reading, answers, says) in [
            ("a point", true, missed),
            ("a point", false, missed),
            ("a snippet", false, paused),
            ("a field", false, paused),
        ] {
            // Given a tab whose page is paused and answers, or pauses as it is read
            let mock = ts::firefox_with_debugger().await;
            drag_page(&mock, json!(false));
            let handler = ts::handler(&mock);
            let input = InputTab::of(&handler, ids(&None, &None), None);
            let input = input.await.unwrap();
            let on = input.on();
            // When it is read for an action
            let said = if answers {
                mock.rdp().unwrap().pause("breakpoint", None);
                debugger::until_paused(on.session, on.id).await;
                said_as_it_reads(&on, reading).await
            } else {
                let pausing = pauses_at(&mock, "script.evaluate");
                tokio::join!(said_as_it_reads(&on, reading), pausing).0
            };
            // Then it says that the page paused, and that nothing was done
            assert!(said.contains(says) && said.contains(paused), "{said}");
        }
    }

    /// A handler of `mock`, whose page is watched by the debugger, and `paused` in it
    /// or not.
    async fn watched(mock: &MockFirefox, paused: bool) -> McpHandler {
        let handler = ts::handler(mock);
        let session = handler.firefox(None).await.unwrap();
        let (id, tab) = session.tab(None).await.unwrap();
        debugger::watch_session_tab(&session, &id, &tab).await;
        if paused {
            mock.rdp().unwrap().pause("breakpoint", None);
            debugger::until_paused(&session, &id).await;
        }
        handler
    }

    /// #466 (Firefox): code that fails on a paused page for a reason of its own says that
    /// one, and not the pause.
    #[tokio::test]
    async fn code_that_throws_on_a_paused_page_says_what() {
        // Given a paused page, whose code throws
        let mock = ts::firefox_with_debugger().await;
        let details = json!({"text": "Error: mine", "lineNumber": 0, "columnNumber": 0, "exception": {"type": "error"}, "stackTrace": {"callFrames": []}});
        let thrown = json!({"type": "exception", "exceptionDetails": details, "realm": "r1"});
        let handler = watched(&mock, true).await;
        mock.bidi().respond_with(
            "script.evaluate",
            move |_| json!({"type": "success", "result": thrown.clone()}),
        );
        // When it runs, Then the error is what it threw
        let code = call("evaluate_js", json!({"expression": "f()"}));
        let error = evaluate_js(code, &handler).await.unwrap_err().to_string();
        assert!(
            error.contains("Error: mine") && !error.contains("paused"),
            "{error}"
        );
        ts::stop(&handler).await;
    }

    /// #466 (Firefox): on a page that was paused in the debugger before it, what waits for
    /// it says so once its time passes, and where. Code there is not stopped before, as
    /// Firefox settles some promises meanwhile (a `fetch`).
    #[tokio::test]
    async fn a_timeout_names_the_pause_of_before() {
        for paused in [true, false] {
            // Given a page, paused or not
            let mock = ts::firefox_with_debugger().await;
            page_with_point(&mock, json!({"href": "http://a/", "text": false}));
            let handler = watched(&mock, paused).await;
            // When a text is waited for, and code that does not settle
            let wait = call("wait_for", json!({"text": "x", "timeout_ms": 50}));
            let waited = wait_for(wait, &handler).await.unwrap_err().to_string();
            mock.bidi().stop_replying();
            let code = json!({"expression": "slow()", "timeout_ms": 50});
            let code = evaluate_js(call("evaluate_js", code), &handler).await;
            let code = code.unwrap_err().to_string();
            // Then both name the pause, if there is one
            assert!(waited.starts_with("Timed out after "), "{waited}");
            assert!(code.starts_with("no result after 50 ms: "), "{code}");
            for error in [waited, code] {
                let named = error.contains("The page is paused in the debugger at ");
                let named = named || error.contains("the page is paused in the debugger at ");
                assert_eq!(named, paused, "{error}");
            }
        }
    }

    /// Answers the snippets of a page with `value`, and has a dialog open on `tab` from
    /// the one that `contains` a text on.
    async fn blocked_once_read(
        mock: &MockFirefox,
        handler: &McpHandler,
        (contains, value): (&'static str, Value),
    ) {
        let session = handler.firefox(None).await.unwrap();
        session.browser().await.unwrap();
        let (_, tab) = session.tab(None).await.unwrap();
        tab.dialog.lock().await.open = None;
        drag_page(mock, value.clone());
        mock.bidi().respond_with("script.evaluate", move |params| {
            let expression = params["expression"].as_str().unwrap_or_default();
            if expression.contains(contains) {
                let alert = json!({"type": "alert", "message": "7"});
                let alert = crate::handler::dialogs::OpenDialog::from_firefox(&alert);
                tab.dialog.try_lock().unwrap().open = Some(alert);
            }
            evaluate_success(ts::remote(&value))
        });
        mock.bidi().clear_commands();
    }

    /// Runs the input tool `tool` with `args`.
    async fn run_input(
        tool: &str,
        args: Value,
        handler: &McpHandler,
    ) -> Result<CallToolResult, CallToolError> {
        let call = call("input", args);
        match tool {
            "click" => click_element(call, handler).await,
            "hover" => hover(call, handler).await,
            "key" => press_key(call, handler).await,
            "fill" => fill_input(call, handler).await,
            "wheel" => scroll(call, handler).await,
            _ => drag(call, handler).await,
        }
    }

    /// #463 (Firefox): an input for a page that a dialog blocked since the call began is
    /// not sent, and no tool tells it as done.
    #[tokio::test]
    async fn no_input_goes_to_a_page_that_blocked_since_the_call_began() {
        let mock = MockFirefox::start(false).await.unwrap();
        let handler = ts::handler(&mock);
        let (a, point) = (json!({"selector": "#a"}), json!({"x": 5, "y": 6}));
        let (key, text) = (
            json!({"selector": "#a", "key": "b"}),
            json!({"selector": "#a", "text": "b"}),
        );
        let (wheel, drag) = (
            json!({"wheel": true, "y": 9}),
            json!({"from": "#a", "to": "#b"}),
        );
        let reached = "blocked before the mouse reached '#a' at (3, 4)";
        let got = "blocked before it got the input";
        let readied = "blocked as the field was readied";
        for (tool, args, found, says, how) in [
            ("click", a.clone(), "ok", "Nothing was clicked", reached),
            ("click", point.clone(), "ok", "Nothing was clicked", got),
            ("hover", a, "ok", "Nothing was hovered", reached),
            ("hover", point, "ok", "Nothing was hovered", got),
            ("key", key, "focused", "No key was pressed", got),
            (
                "fill",
                text,
                "ready",
                "Nothing was typed into '#a'",
                readied,
            ),
            ("wheel", wheel, "ok", "The wheel was not turned", got),
            ("drag", drag, "ok", "Nothing was dragged", reached),
        ] {
            // Given a page that opens a dialog as the tool reads it
            let value = json!({"status": found, "x": 3, "y": 4, "width": 90, "height": 90});
            blocked_once_read(&mock, &handler, ("", value)).await;
            // When the tool runs
            let error = run_input(tool, args, &handler).await.unwrap_err();
            // Then it says that nothing was done, and nothing was
            let error = error.to_string();
            let says = format!("{says}: the page {how}");
            assert!(error.starts_with(&says), "{error}");
            assert!(error.contains("JavaScript alert dialog"), "{error}");
            assert_eq!(mock.bidi().count("input.performActions"), 0, "{tool}");
        }
        ts::stop(&handler).await;
    }

    /// #463 (Firefox): a drag that something stops has its button go up where the mouse is,
    /// and one whose drop the script made already at the target, which Firefox did in the
    /// next action, or near the start: the page got a click of what was dropped then. One
    /// that did not begin has nothing go up.
    #[tokio::test]
    async fn a_stopped_drag_lets_the_button_go() {
        let mock = MockFirefox::start(false).await.unwrap();
        let handler = ts::handler(&mock);
        let input = InputTab::of(&handler, ids(&None, &None), None);
        let input = input.await.unwrap();
        let on = input.on();
        let simulated = |dropped| json!({"status": "simulated", "dropped": dropped});
        let (arms, replays) = ("'dragstart', stop", "DataTransfer");
        for (blocked_as, answer, end) in [
            (arms, simulated(true), "unpressed"),
            (replays, json!({"status": "pointer"}), "stopped"),
            (replays, json!({"status": "refused"}), "stopped"),
            (replays, simulated(true), "dropped"),
            (replays, simulated(false), "dropped"),
        ] {
            // Given a page that a dialog blocks before the press, or before the release
            blocked_once_read(&mock, &handler, (blocked_as, answer.clone())).await;
            // When an element is dragged
            let dragged = on.drag_between("#a", (10.0, 20.0), (110.0, 220.0)).await;
            // Then it says how far that got
            let (_, blocked) = dragged.unwrap();
            let got = match blocked.unwrap() {
                DragBlocked::Unpressed(Interruption::Missed(_)) => "unpressed",
                DragBlocked::Stopped((20.0, 40.0), Interruption::Missed(_)) => "stopped",
                DragBlocked::Dropped(Interruption::Missed(_)) => "dropped",
                other => panic!("{answer}: {other:?}"),
            };
            assert_eq!(got, end, "{answer}");
            // And the button goes up
            let bidi = mock.bidi();
            if end == "unpressed" {
                assert!(bidi.commands_named("input.performActions").is_empty());
                continue;
            }
            let up = bidi.wait_for_command("input.releaseActions", ts::WAIT);
            assert!(up.await.is_some(), "{answer}");
            let sent = pointer_actions(&mock);
            let target = json!({"type": "pointerMove", "x": 110, "y": 220, "origin": "viewport"});
            let (ups, there) = (
                sent.iter()
                    .filter(|action| action["type"] == "pointerUp")
                    .count(),
                sent.contains(&target),
            );
            assert_eq!(
                (ups, there),
                if end == "dropped" {
                    (1, true)
                } else {
                    (0, false)
                },
                "{answer}"
            );
        }
        ts::stop(&handler).await;
    }

    /// #463 (Firefox): a pause ends a drag as a dialog does: the button goes up where the
    /// mouse is when the press paused the page. What a script replays goes on once the page
    /// runs again, and the reply says so: the button goes up at the target then.
    #[tokio::test]
    async fn a_drag_that_pauses_lets_the_button_go() {
        let (start, held, end) = ((10.0, 20.0), (20.0, 40.0), (110.0, 220.0));
        for replayed in [false, true] {
            // Given a tab that pauses as the button goes down, or as its drag is replayed
            let mock = ts::firefox_with_debugger().await;
            let handler = ts::handler(&mock);
            let input = InputTab::of(&handler, ids(&None, &None), None);
            let input = input.await.unwrap();
            let on = input.on();
            // When it is dragged
            let (ended, blocked) = if replayed {
                let left = [(60.0, 120.0), end];
                let pausing = pauses_at(&mock, "script.evaluate");
                let (dragged, ()) = tokio::join!(on.drag_on(held, &left, end), pausing);
                dragged.unwrap()
            } else {
                let pausing = pauses_at(&mock, "input.performActions");
                let pressing = on.drag_pressed(start, std::slice::from_ref(&held), held);
                let (pressed, ()) = tokio::join!(pressing, pausing);
                (None, pressed.unwrap())
            };
            // Then it says how far that got
            let blocked = blocked.unwrap();
            let paused = match &blocked {
                DragBlocked::Stopped(at, by) if !replayed && *at == held => by,
                DragBlocked::Dropped(by) if replayed => by,
                other => panic!("{other:?}"),
            };
            assert!(matches!(paused, Interruption::Paused(_)), "{paused:?}");
            assert_eq!(ended, replayed.then_some(Replayed::Halted));
            // And the button goes up
            let up = match replayed {
                true => "input.performActions",
                false => "input.releaseActions",
            };
            let up = mock.bidi().wait_for_command(up, ts::WAIT).await;
            assert!(up.is_some(), "{replayed}");
            let sent = pointer_actions(&mock);
            let ups = sent.iter().filter(|action| action["type"] == "pointerUp");
            assert_eq!(ups.count() == 1, replayed, "{sent:?}");
            let target = json!({"type": "pointerMove", "x": 110, "y": 220, "origin": "viewport"});
            assert_eq!(sent.contains(&target), replayed, "{sent:?}");
        }
        let note = replayed_note(Replayed::Halted);
        assert!(note.contains("whether the target takes the drop is not known yet"));
    }

    /// #401 (Firefox): a drag whose dragstart the page cancelled drops
    /// nothing: the mouse goes on with the button held, as on Chrome, and
    /// the reply says that the page refused it.
    #[tokio::test]
    async fn a_drag_the_page_cancels_goes_on_with_the_mouse() {
        // Given a card whose dragstart the page cancels
        let mock = MockFirefox::start(false).await.unwrap();
        drag_page(&mock, json!({"status": "refused"}));
        let handler = ts::handler(&mock);
        // When it is dragged
        let args = json!({"from": "#locked", "to": "#slot"});
        let reply = drag(call("drag", args), &handler).await.unwrap();
        // Then the mouse makes every step (the check's and the start's too)
        let actions = pointer_actions(&mock);
        let moves = actions
            .iter()
            .filter(|a| a["type"] == "pointerMove")
            .count();
        assert_eq!(moves, 12, "{actions:?}");
        // And the reply says why nothing was dropped
        let text = ts::text(&reply);
        assert!(
            text.contains("nothing was dropped: the page cancelled the drag"),
            "{text}"
        );
        ts::stop(&handler).await;
    }

    /// ISSUE-27 (Firefox): a click on an element of a frame of another
    /// origin is checked and performed in the frame's browsing context
    /// (found from its iframe's window), in the frame's coordinates.
    #[tokio::test]
    async fn clicks_in_a_frame_go_to_its_context() {
        // Given frame f1 of the tab, shown by the iframe e2 (context ctx-9)
        let mock = MockFirefox::start(false).await.unwrap();
        mock.bidi().respond_with("script.evaluate", |params| {
            let expression = params["expression"].as_str().unwrap_or_default();
            if expression.contains("return el.contentWindow") {
                return evaluate_success(json!({"type": "window", "value": {"context": "ctx-9"}}));
            }
            evaluate_success(ts::remote(&json!({"status": "ok", "x": 5, "y": 7})))
        });
        mock.bidi().respond_with(
            "browsingContext.getTree",
            |_| json!({"contexts": [{"context": "ctx-9", "url": "http://b/", "children": null}]}),
        );
        let handler = ts::handler(&mock);
        let session = handler.firefox(None).await.unwrap();
        let (id, _) = session.tab(None).await.unwrap();
        let entry = crate::handler::frames::FrameEntry {
            key: "ctx-9".into(),
            parent: 0,
            owner: "e2".into(),
        };
        session.frames.with(&id, |table| table.register(entry));
        // When f1e5 is clicked
        click_element(call("click_element", json!({"selector": "f1e5"})), &handler)
            .await
            .unwrap();
        // Then the frame was marked, and the click checked and sent in it
        let evaluated = mock.bidi().commands_named("script.evaluate");
        let last = &evaluated.last().unwrap().params;
        assert_eq!(last["target"], page::own_world("ctx-9"));
        assert!(evaluated.iter().any(|c| {
            c.params["expression"]
                .as_str()
                .unwrap_or_default()
                .contains("browser-control-mcp.frame')] = 1")
        }));
        let clicked = &mock.bidi().commands_named("input.performActions")[0].params;
        assert_eq!(clicked["context"], "ctx-9");
        assert_eq!(clicked["actions"][0]["actions"][0]["x"], 5);
        ts::stop(&handler).await;
    }

    /// A mock page whose click snippet answers `point`.
    fn page_with_point(mock: &MockFirefox, point: Value) {
        mock.bidi().respond_with("script.evaluate", move |_| {
            evaluate_success(ts::remote(&point))
        });
    }

    /// A mock page where `#go` is visible at (5, 7).
    fn page_with_button(mock: &MockFirefox) {
        page_with_point(mock, json!({"status": "ok", "x": 5, "y": 7}));
    }

    /// The script and input commands the mock received, in order.
    fn script_and_input(mock: &MockFirefox) -> Vec<String> {
        mock.bidi()
            .commands()
            .into_iter()
            .map(|c| c.method)
            .filter(|m| m.starts_with("script.") || m.starts_with("input."))
            .collect()
    }

    /// BID-16 / AUD-IN-01: click_element clicks, through input actions, the
    /// viewport point the shared snippet checked (scrolled into view, not
    /// covered), so both browsers click the same point.
    #[tokio::test]
    async fn click_uses_the_checked_viewport_point() {
        // Given a page where "#go" is visible at (5, 7)
        let mock = MockFirefox::start(false).await.unwrap();
        page_with_button(&mock);
        let handler = ts::handler(&mock);
        // When click_element "#go" runs
        let reply = click_element(call("click_element", json!({"selector": "#go"})), &handler)
            .await
            .unwrap();
        // Then a check, the mouse on the point and a check there (#255),
        // pointer actions at that viewport point, release
        assert!(ts::text(&reply).contains("(5, 7)"), "{}", ts::text(&reply));
        let checked = [
            "script.evaluate",
            "input.performActions",
            "input.releaseActions",
        ];
        assert_eq!(script_and_input(&mock), checked.repeat(2));
        let actions = &mock.bidi().commands_named("input.performActions")[0].params;
        let first = &actions["actions"][0]["actions"][0];
        assert_eq!(
            (&first["origin"], &first["x"], &first["y"]),
            (&json!("viewport"), &json!(5), &json!(7))
        );
        ts::stop(&handler).await;
    }

    /// #297 (Firefox): the back and forward mouse buttons are WebDriver's
    /// buttons 3 and 4 (the page gets button 3 and 4, measured on Firefox
    /// 162), pressed and released in the click's pointer actions.
    #[tokio::test]
    async fn side_buttons_are_webdriver_buttons_3_and_4() {
        for (button, number) in [("back", 3), ("forward", 4)] {
            let mock = MockFirefox::start(false).await.unwrap();
            page_with_button(&mock);
            let handler = ts::handler(&mock);
            let args = json!({"selector": "#go", "button": button});
            click_element(call("click_element", args), &handler)
                .await
                .unwrap();
            let performed = mock.bidi().commands_named("input.performActions");
            let pressed: Vec<&Value> = performed
                .iter()
                .flat_map(|c| {
                    c.params["actions"][0]["actions"]
                        .as_array()
                        .into_iter()
                        .flatten()
                })
                .filter(|a| a["type"] == "pointerDown" || a["type"] == "pointerUp")
                .map(|a| &a["button"])
                .collect();
            assert_eq!(pressed, [&json!(number), &json!(number)], "{button}");
            ts::stop(&handler).await;
        }
    }

    /// Of each evaluation the mock received, whether it looked for the frame
    /// under a point (`util::js::frame_at`).
    fn frame_lookups(mock: &MockFirefox) -> Vec<bool> {
        let evaluated = mock.bidi().commands_named("script.evaluate");
        evaluated
            .iter()
            .map(|c| c.params["expression"].as_str().unwrap_or_default())
            .map(|expression| expression.contains("elementFromPoint"))
            .collect()
    }

    /// #284 (Firefox): with x and y, click_element and hover act at that
    /// viewport point through the same pointer actions, without the
    /// element's checks; a point outside the viewport sends no input.
    #[tokio::test]
    async fn a_viewport_point_is_clicked_and_hovered() {
        // Given an 800 x 600 viewport
        let mock = MockFirefox::start(false).await.unwrap();
        mock.bidi().respond_with("script.evaluate", |_| {
            evaluate_success(ts::remote(&json!({"width": 800, "height": 600})))
        });
        let handler = ts::handler(&mock);
        // When a point is clicked, then hovered
        let args = json!({"x": 12, "y": 34, "click_count": 2});
        let clicked = click_element(call("click_element", args), &handler)
            .await
            .unwrap();
        let hovered = hover(call("hover", json!({"x": 56, "y": 78})), &handler)
            .await
            .unwrap();
        // Then the mouse went to each point, pressing twice at the first
        assert!(
            ts::text(&clicked).starts_with("Clicked (2 clicks) at the viewport point (12, 34).")
        );
        assert!(ts::text(&hovered).starts_with("Moved the mouse to the viewport point (56, 78)."));
        let kinds: Vec<_> = pointer_actions(&mock)
            .iter()
            .map(|a| a["type"].clone())
            .collect();
        let moved = json!("pointerMove");
        let (down, up) = (json!("pointerDown"), json!("pointerUp"));
        assert_eq!(
            kinds,
            [moved.clone(), down.clone(), up.clone(), down, up, moved]
        );
        let points: Vec<_> = pointer_actions(&mock)
            .iter()
            .filter(|a| a["type"] == "pointerMove")
            .map(|a| (a["x"].clone(), a["y"].clone(), a["origin"].clone()))
            .collect();
        let at = |x: i32, y: i32| (json!(x), json!(y), json!("viewport"));
        assert_eq!(points, [at(12, 34), at(56, 78)]);
        // And only the viewport and what is under the point were read: the
        // element's checks did not run
        assert_eq!(frame_lookups(&mock), [false, true, false, true]);
        // And points outside the viewport send no input
        let before = mock.bidi().commands_named("input.performActions").len();
        let outside = json!({"x": -1, "y": 10});
        assert!(
            click_element(call("click_element", outside.clone()), &handler)
                .await
                .is_err()
        );
        assert!(hover(call("hover", outside), &handler).await.is_err());
        assert_eq!(
            mock.bidi().commands_named("input.performActions").len(),
            before
        );
        ts::stop(&handler).await;
    }

    /// #287 (Firefox): a point over a frame of another origin is clicked
    /// and hovered in the frame's browsing context, at the point in the
    /// frame's viewport (sent to the tab's context, the input reached the
    /// top document); the reply names the point of the top-level viewport.
    #[tokio::test]
    async fn a_point_over_a_frame_of_another_origin_goes_to_its_context() {
        // Given an 800 x 600 viewport where (100, 50) is over a frame of
        // another origin (context ctx-9), at (90, 30) in its viewport
        let mock = MockFirefox::start(false).await.unwrap();
        mock.bidi().respond_with("script.evaluate", |params| {
            let expression = params["expression"].as_str().unwrap_or_default();
            if !expression.contains("elementFromPoint") {
                return evaluate_success(ts::remote(&json!({"width": 800, "height": 600})));
            }
            if params["target"]["context"] == "ctx-9" {
                return evaluate_success(json!({"type": "null"}));
            }
            let window = json!({"type": "window", "value": {"context": "ctx-9"}});
            let number = |n: i32| json!({"type": "number", "value": n});
            evaluate_success(json!({"type": "array", "value": [window, number(90), number(30)]}))
        });
        let handler = ts::handler(&mock);
        // When the point is clicked, then hovered
        let point = json!({"x": 100, "y": 50});
        let clicked = click_element(call("click_element", point.clone()), &handler)
            .await
            .unwrap();
        hover(call("hover", point), &handler).await.unwrap();
        // Then both went to the frame's context, at its point
        let sent = mock.bidi().commands_named("input.performActions");
        assert_eq!(sent.len(), 2);
        for actions in &sent {
            assert_eq!(actions.params["context"], "ctx-9");
            let first = &actions.params["actions"][0]["actions"][0];
            assert_eq!((&first["x"], &first["y"]), (&json!(90), &json!(30)));
        }
        // And the reply names the point the agent gave
        assert!(
            ts::text(&clicked).starts_with("Clicked at the viewport point (100, 50)."),
            "{}",
            ts::text(&clicked)
        );
        ts::stop(&handler).await;
    }

    /// ISSUE-90 (Firefox): a click whose handler closes its own tab
    /// (`window.close()`) happened: releasing the input state then fails
    /// with "no such frame", which is not reported as an error (it was a
    /// raw protocol error).
    #[tokio::test]
    async fn a_click_that_closes_its_tab_is_a_click() {
        // Given a button whose click closes the tab
        let mock = MockFirefox::start(false).await.unwrap();
        page_with_button(&mock);
        mock.bidi().respond_with("input.releaseActions", |_| {
            json!({"type": "error", "error": "no such frame", "message": "Browsing Context with id ctx-0 not found"})
        });
        let handler = ts::handler(&mock);
        // When it is clicked
        let reply =
            click_element(call("click_element", json!({"selector": "#go"})), &handler).await;
        // Then the click is reported
        let reply = reply.unwrap();
        assert!(
            ts::text(&reply).starts_with("Successfully clicked"),
            "{}",
            ts::text(&reply)
        );
        ts::stop(&handler).await;
    }

    /// The arguments of a wait that never ends by itself (30 s).
    fn never_ending_wait() -> Value {
        json!({"text": "NeverThere", "timeout_ms": 30000})
    }

    /// ISSUE-107 (Firefox): a wait_for whose instance is closed (the
    /// connection drops) ends at once saying so; it retried until its
    /// timeout and blamed a 256 MB reply.
    #[tokio::test]
    async fn wait_for_ends_at_once_when_the_instance_closes() {
        // Given a page where the text never shows
        let mock = MockFirefox::start(false).await.unwrap();
        page_with_point(&mock, json!({"href": "http://a/", "text": false}));
        let handler = ts::handler(&mock);
        // When the connection drops while wait_for runs (close_instance)
        let waiting = wait_for(call("wait_for", never_ending_wait()), &handler);
        let dropping = async {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            mock.bidi().drop_connections();
        };
        let started = std::time::Instant::now();
        let (outcome, ()) = tokio::join!(waiting, dropping);
        // Then it fails at once, saying the connection dropped and why
        let error = outcome.unwrap_err().to_string();
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
        let dropped =
            "The connection to Firefox dropped while running wait_for: the instance was closed";
        assert!(error.starts_with(dropped), "{error}");
        ts::stop(&handler).await;
    }

    /// ISSUE-107 (Firefox): a wait_for whose tab is gone ("no such frame"
    /// three checks in a row) ends at once, as on Chrome.
    #[tokio::test]
    async fn wait_for_ends_at_once_when_the_tab_is_gone() {
        // Given a tab whose browsing context no longer exists
        let mock = MockFirefox::start(false).await.unwrap();
        page_with_point(&mock, json!({"href": "http://a/", "text": false}));
        let handler = ts::handler(&mock);
        handler
            .firefox(None)
            .await
            .unwrap()
            .browser()
            .await
            .unwrap();
        mock.bidi().respond_with("script.evaluate", |_| {
            json!({"type": "error", "error": "no such frame", "message": "Browsing Context with id ctx-0 not found"})
        });
        // When wait_for runs
        let started = std::time::Instant::now();
        let outcome = wait_for(call("wait_for", never_ending_wait()), &handler).await;
        // Then it fails at once, saying the tab closed
        let error = outcome.unwrap_err().to_string();
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
        assert!(
            error.starts_with("The tab closed while running wait_for"),
            "{error}"
        );
        ts::stop(&handler).await;
    }

    /// ISSUE-107 (Firefox): a tab Firefox destroys
    /// (`browsingContext.contextDestroyed`: close_tab, window.close()) ends
    /// a wait_for at once, while its checks still answer.
    #[tokio::test]
    async fn wait_for_ends_when_firefox_destroys_the_tab() {
        // Given a page where the text never shows
        let mock = MockFirefox::start(false).await.unwrap();
        page_with_point(&mock, json!({"href": "http://a/", "text": false}));
        let handler = ts::handler(&mock);
        // When Firefox destroys the tab while wait_for runs
        let waiting = wait_for(call("wait_for", never_ending_wait()), &handler);
        let destroying = async {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            let destroyed = json!({"context": "ctx-0", "url": "http://a/", "children": null});
            mock.bidi()
                .emit("browsingContext.contextDestroyed", destroyed);
        };
        let started = std::time::Instant::now();
        let (outcome, ()) = tokio::join!(waiting, destroying);
        // Then it fails at once, saying the tab closed
        let error = outcome.unwrap_err().to_string();
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
        assert!(
            error.starts_with("The tab closed while running wait_for"),
            "{error}"
        );
        ts::stop(&handler).await;
    }

    /// ISSUE-107 (Firefox): a "no such frame" now and then (a navigation
    /// replacing the context) and other failed checks are checked again:
    /// the wait goes on and answers once the page shows the text.
    #[tokio::test]
    async fn wait_for_checks_again_after_passing_failures() {
        // Given a page whose checks fail twice "no such frame" with another
        // error between, then show the text
        let mock = MockFirefox::start(false).await.unwrap();
        let handler = ts::handler(&mock);
        handler
            .firefox(None)
            .await
            .unwrap()
            .browser()
            .await
            .unwrap();
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        mock.bidi().respond_with("script.evaluate", move |_| {
            let error = |code: &str| json!({"type": "error", "error": code, "message": "m"});
            match calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
                0 | 2 => error("no such frame"),
                1 => error("unknown error"),
                _ => evaluate_success(ts::remote(&json!({"href": "http://a/", "text": true}))),
            }
        });
        // When wait_for runs
        let reply = wait_for(call("wait_for", never_ending_wait()), &handler).await;
        // Then it answered once the text showed
        assert!(ts::text(&reply.unwrap()).starts_with("Waited "));
        ts::stop(&handler).await;
    }

    /// ISSUE-2 (Firefox): wait_for evaluates the shared check without
    /// awaiting promises and answers from its outcome, as on Chrome.
    #[tokio::test]
    async fn wait_for_answers_from_the_shared_check() {
        // Given a page where the text shows
        let mock = MockFirefox::start(false).await.unwrap();
        page_with_point(&mock, json!({"href": "http://a/", "text": true}));
        let handler = ts::handler(&mock);
        // When wait_for runs
        let args = json!({"text": "Welcome"});
        let reply = wait_for(call("wait_for", args), &handler).await.unwrap();
        // Then it answered from one check
        assert!(
            ts::text(&reply).starts_with("Waited "),
            "{}",
            ts::text(&reply)
        );
        assert_eq!(ts::json_of(&reply)["url"], "http://a/");
        let sent = &mock.bidi().commands_named("script.evaluate")[0].params;
        assert_eq!(sent["awaitPromise"], false);
        assert!(
            sent["expression"]
                .as_str()
                .unwrap()
                .contains("const text = \"Welcome\"")
        );
        ts::stop(&handler).await;
    }

    /// ISSUE-7 (Firefox): a double click with Shift holds the key while the
    /// pointer presses twice; press_key wraps the key in its modifiers.
    #[tokio::test]
    async fn click_options_and_keys_become_actions() {
        // Given a page where "#go" is visible at (5, 7) and focusable
        let mock = MockFirefox::start(false).await.unwrap();
        mock.bidi().respond_with("script.evaluate", |params| {
            let focus = params["expression"]
                .as_str()
                .unwrap_or_default()
                .contains("el.focus()");
            let value = if focus {
                json!({"status": "focused"})
            } else {
                json!({"status": "ok", "x": 5, "y": 7})
            };
            evaluate_success(ts::remote(&value))
        });
        let handler = ts::handler(&mock);
        // When it is double-clicked with Shift, then gets Control+Enter
        let args = json!({"selector": "#go", "click_count": 2, "modifiers": ["Shift"]});
        click_element(call("click_element", args), &handler)
            .await
            .unwrap();
        let args = json!({"selector": "#go", "key": "Enter", "modifiers": ["Control"]});
        let reply = press_key(call("press_key", args), &handler).await.unwrap();
        // Then the click's pointer and key sources, and the key's actions
        // (after the move that checks the point with the mouse on it, #255)
        let sent = mock.bidi().commands_named("input.performActions");
        let sent = &sent[1..];
        let pointer: Vec<&str> = sent[0].params["actions"][0]["actions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["type"].as_str().unwrap())
            .collect();
        assert_eq!(
            pointer,
            [
                "pause",
                "pointerMove",
                "pointerDown",
                "pointerUp",
                "pointerDown",
                "pointerUp"
            ]
        );
        assert_eq!(
            sent[0].params["actions"][1]["actions"][0]["value"],
            "\u{E008}"
        );
        let keys = &sent[1].params["actions"][0]["actions"];
        assert_eq!(
            (keys[0]["value"].clone(), keys[1]["value"].clone()),
            (json!("\u{E009}"), json!("\u{E007}"))
        );
        assert_eq!(ts::text(&reply), "Pressed Control+Enter in '#go'.");
        ts::stop(&handler).await;
    }

    /// AUD-IN-15: on Firefox too, scroll reports the positions and says when
    /// the window did not move.
    #[tokio::test]
    async fn scroll_reports_when_the_window_did_not_move() {
        let mock = MockFirefox::start(false).await.unwrap();
        let still =
            json!({"status": "done", "before": {"x": 0, "y": 0}, "after": {"x": 0, "y": 0}});
        page_with_point(&mock, still);
        let handler = ts::handler(&mock);
        let reply = scroll(call("scroll", json!({"y": 500})), &handler)
            .await
            .unwrap();
        assert!(ts::text(&reply).starts_with("The window did not move"));
        assert_eq!(ts::json_of(&reply)["after"], json!({"x": 0, "y": 0}));
        ts::stop(&handler).await;
    }

    /// ISSUE-37 (Firefox): a control that stays disabled is waited for,
    /// then refused without a pointer action.
    #[tokio::test]
    async fn disabled_controls_are_refused() {
        let mock = MockFirefox::start(false).await.unwrap();
        page_with_point(
            &mock,
            json!({"status": "ok", "x": 5, "y": 7, "disabled": true}),
        );
        let handler = ts::handler(&mock);
        let error = click_element(call("click_element", json!({"selector": "#b"})), &handler)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.starts_with("Element '#b' is disabled"), "{error}");
        assert!(
            mock.bidi()
                .commands_named("input.performActions")
                .is_empty()
        );
        ts::stop(&handler).await;
    }

    /// #225 (Firefox): an emulated position grants the page's origin and,
    /// from then on, each origin the tab goes to; a reset takes every one
    /// of them back to asking.
    #[tokio::test]
    async fn a_reset_takes_back_every_origin_granted() {
        // Given a page on http://a:1
        let mock = MockFirefox::start(false).await.unwrap();
        mock.bidi().respond_with("script.evaluate", |params| {
            let origin = params["expression"] == "location.origin";
            evaluate_success(ts::remote(&if origin {
                json!("http://a:1")
            } else {
                json!({})
            }))
        });
        let overrides = ["browsingContext.setViewport", "permissions.setPermission"];
        let emulation = ["UserAgent", "Locale", "Timezone", "Geolocation"]
            .map(|what| format!("emulation.set{what}Override"));
        for method in overrides
            .into_iter()
            .chain(emulation.iter().map(String::as_str))
        {
            mock.bidi().respond_with(method, |_| json!({}));
        }
        let handler = ts::handler(&mock);
        // When a position is emulated, and the tab then went to http://b:2
        let place = json!({"geolocation": {"latitude": 10.0, "longitude": 20.0}});
        emulate(call("emulate", place), &handler).await.unwrap();
        let (_, tab) = handler
            .firefox(None)
            .await
            .unwrap()
            .tab(None)
            .await
            .unwrap();
        assert!(tab.geolocation.lock().await.admit("http://b:2/x").is_some());
        // And the emulation is reset
        emulate(call("emulate", json!({"reset": true})), &handler)
            .await
            .unwrap();
        // Then a was granted, and a and b taken back to asking
        let sent: Vec<(Value, Value)> = mock
            .bidi()
            .commands_named("permissions.setPermission")
            .into_iter()
            .map(|c| (c.params["origin"].clone(), c.params["state"].clone()))
            .collect();
        let at = |origin: &str, state: &str| (json!(origin), json!(state));
        assert_eq!(
            sent,
            [
                at("http://a:1", "granted"),
                at("http://a:1", "prompt"),
                at("http://b:2", "prompt")
            ]
        );
        ts::stop(&handler).await;
    }

    /// A handler on `mock` with two tabs on http://a:1, which can emulate.
    async fn two_tabs_on_an_origin(mock: &MockFirefox) -> McpHandler {
        mock.bidi().respond_with(
            "browsingContext.getTree",
            |_| json!({"contexts": [{"context": "ctx-0", "url": "about:blank", "children": null}]}),
        );
        mock.bidi().respond_with("script.evaluate", |params| {
            let origin = params["expression"] == "location.origin";
            evaluate_success(ts::remote(&if origin {
                json!("http://a:1")
            } else {
                json!({})
            }))
        });
        let emulation = ["UserAgent", "Locale", "Timezone", "Geolocation"]
            .map(|what| format!("emulation.set{what}Override"));
        let others = ["browsingContext.setViewport", "permissions.setPermission"];
        for method in emulation.iter().map(String::as_str).chain(others) {
            mock.bidi().respond_with(method, |_| json!({}));
        }
        let handler = ts::handler(mock);
        for _ in 0..2 {
            open_tab(call("open_tab", json!({})), &handler)
                .await
                .unwrap();
        }
        handler
    }

    /// The state and the user context of each geolocation permission set on
    /// `mock`, after both tabs of `handler` emulated a position and
    /// `resets` were reset.
    async fn permissions_set(
        mock: &MockFirefox,
        handler: &McpHandler,
        resets: &[&str],
    ) -> Vec<(String, Option<String>)> {
        let place = json!({"latitude": 10.0, "longitude": 20.0});
        let granted = ["tab-1", "tab-2"].map(|tab| json!({"tab_id": tab, "geolocation": place}));
        let reset = resets
            .iter()
            .map(|tab| json!({"tab_id": tab, "reset": true}));
        for args in granted.into_iter().chain(reset) {
            emulate(call("emulate", args), handler).await.unwrap();
        }
        let sent = mock.bidi().commands_named("permissions.setPermission");
        let text = |value: &Value| value.as_str().map(str::to_string);
        sent.iter()
            .map(|c| {
                let state = text(&c.params["state"]).unwrap_or_default();
                (state, text(&c.params["userContext"]))
            })
            .collect()
    }

    /// Firefox (`emulate_matrix.py`, the family of #306 and #351): the
    /// permission is the origin's, which two tabs share (a page's popup of
    /// its site): a reset of one leaves the origin another tab emulates a
    /// position for, and the last reset takes it back.
    #[tokio::test]
    async fn a_reset_leaves_the_origin_another_tab_needs() {
        // Given two tabs on http://a:1
        let mock = MockFirefox::start(false).await.unwrap();
        let handler = two_tabs_on_an_origin(&mock).await;
        // When both emulate a position, and the first is reset
        let set = permissions_set(&mock, &handler, &["tab-1"]).await;
        // Then the origin stays granted for the second
        let granted = ("granted".to_string(), None);
        assert_eq!(set, [granted.clone(), granted]);
        // And the second's reset takes it back
        let set = permissions_set(&mock, &handler, &["tab-1", "tab-2"]).await;
        assert_eq!(set.last(), Some(&("prompt".to_string(), None)));
        ts::stop(&handler).await;
    }

    /// #384 (Firefox): the geolocation permission of an isolated tab is set
    /// in its user context, and a reset takes it back there though a tab of
    /// another one emulates a position on the same origin.
    #[tokio::test]
    async fn a_position_is_granted_in_the_user_context_of_the_tab() {
        // Given two tabs on http://a:1, the second isolated
        let mock = MockFirefox::start(false).await.unwrap();
        let handler = two_tabs_on_an_origin(&mock).await;
        let session = handler.firefox(None).await.unwrap();
        if let Some(tab) = write(&session.tabs).tabs.get_mut("tab-2") {
            tab.user_context = Some("U1".into());
        }
        // When both emulate a position, and the second is reset
        let set = permissions_set(&mock, &handler, &["tab-2"]).await;
        // Then each was granted in its own, and that one taken back
        let set: Vec<_> = set
            .iter()
            .map(|(state, context)| (state.as_str(), context.as_deref()))
            .collect();
        assert_eq!(
            set,
            [
                ("granted", None),
                ("granted", Some("U1")),
                ("prompt", Some("U1"))
            ]
        );
        ts::stop(&handler).await;
    }

    /// AUD-IN-03: on Firefox too, a covered element is not clicked.
    #[tokio::test]
    async fn click_on_covered_element_sends_no_input() {
        let mock = MockFirefox::start(false).await.unwrap();
        let covered = json!({"status": "covered", "by": "div#overlay", "x": 81, "y": 240});
        page_with_point(&mock, covered);
        let handler = ts::handler(&mock);
        let error = click_element(call("click_element", json!({"selector": "#b"})), &handler)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.starts_with("Element '#b' is covered by 'div#overlay'"),
            "{error}"
        );
        // The mouse moved there to reveal a hover control (ISSUE-26), nothing was pressed
        let sent = script_and_input(&mock);
        assert_eq!(
            sent,
            [
                "script.evaluate",
                "input.performActions",
                "input.releaseActions",
                "script.evaluate"
            ]
        );
        let moved = mock.bidi().commands_named("input.performActions")[0]
            .params
            .to_string();
        assert!(
            moved.contains("pointerMove") && !moved.contains("pointerDown"),
            "{moved}"
        );
        ts::stop(&handler).await;
    }

    /// BID-16: a missing element fails and sends no input action.
    #[tokio::test]
    async fn click_on_missing_element_sends_no_input() {
        // Given a page without "#go"
        let mock = MockFirefox::start(false).await.unwrap();
        mock.bidi().respond_with("script.evaluate", |_| {
            evaluate_success(json!({"type": "null"}))
        });
        let handler = ts::handler(&mock);
        // When click_element "#go" runs
        let error = click_element(call("click_element", json!({"selector": "#go"})), &handler)
            .await
            .unwrap_err();
        // Then it names the selector and no input action was sent (it was
        // checked again meanwhile, in case it appears: ISSUE-37)
        assert!(error.to_string().contains("#go"), "{error}");
        assert!(
            script_and_input(&mock)
                .iter()
                .all(|m| m == "script.evaluate")
        );
        ts::stop(&handler).await;
    }

    /// A mock page whose fill preparation answers `prepared` and whose
    /// result snippet answers `typed`.
    fn fill_page(mock: &MockFirefox, prepared: Value, typed: Value) {
        mock.bidi().respond_with("script.evaluate", move |params| {
            let expression = params["expression"].as_str().unwrap_or_default();
            let value = if expression.contains("'ready'") {
                &prepared
            } else {
                &typed
            };
            evaluate_success(ts::remote(value))
        });
    }

    /// #374 (Firefox): stopping an attached Firefox says that it keeps
    /// running, as on Chrome (it said "stopped successfully"), whether the
    /// server had connected to it or not.
    #[tokio::test]
    async fn attached_firefox_is_disconnected_not_stopped() {
        let mock = MockFirefox::start(false).await.unwrap();
        let handler = ts::handler(&mock);
        for connected in [false, true] {
            if connected {
                let session = handler.firefox(None).await.unwrap();
                session.browser().await.unwrap();
            }
            let reply = stop_browser(call("stop_browser", json!({})), &handler)
                .await
                .unwrap();
            let text = ts::text(&reply);
            let port = format!("Disconnected from the Firefox on port {}", mock.bidi_port());
            assert!(text.starts_with(&port), "{connected}: {text}");
            assert!(text.contains("keeps running"), "{connected}: {text}");
        }
        ts::stop(&handler).await;
    }

    /// An attached Firefox is not restarted, as `restart_browser`'s
    /// description says (it connected again and answered "restarted
    /// successfully"): the call fails, the session and its tabs stay, and
    /// a proxy asked for is not kept.
    #[tokio::test]
    async fn attached_firefox_is_not_restarted() {
        // Given an attached Firefox in use
        let mock = MockFirefox::start(false).await.unwrap();
        let handler = ts::handler(&mock);
        let session = handler.firefox(None).await.unwrap();
        session.browser().await.unwrap();
        // When it is restarted with a proxy
        let args = json!({"proxy_server": "http://127.0.0.1:3128"});
        let error = restart_browser(call("restart_browser", args), &handler)
            .await
            .unwrap_err()
            .to_string();
        // Then it fails saying whose it is and how to connect again
        let port = format!("The Firefox on port {} was already", mock.bidi_port());
        assert!(error.starts_with(&port), "{error}");
        assert!(error.contains("call stop_browser"), "{error}");
        // And nothing changed
        assert!(session.connected());
        assert!(!read(&session.tabs).tabs.is_empty());
        assert_eq!(session.spec.lock().await.proxy, None);
        ts::stop(&handler).await;
    }

    /// AUD-EV-05 (Firefox): an open prompt blocks page tools with its text;
    /// handle_dialog answers it through browsingContext.handleUserPrompt.
    #[tokio::test]
    async fn open_prompt_blocks_tools_until_handled() {
        // Given a tab that opened a confirm
        let mock = MockFirefox::start(false).await.unwrap();
        mock.bidi()
            .respond_with("browsingContext.handleUserPrompt", |_| json!({}));
        let handler = ts::handler(&mock);
        let session = handler.firefox(None).await.unwrap();
        session.browser().await.unwrap();
        let opened =
            json!({"context": "ctx-0", "type": "confirm", "message": "Sure?", "handler": "ignore"});
        mock.bidi().emit("browsingContext.userPromptOpened", opened);
        let (_, tab) = session.tab(None).await.unwrap();
        for _ in 0..100 {
            if tab.dialog.lock().await.open.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        // When evaluate_js runs, it fails naming the dialog
        let evaluate = || call("evaluate_js", json!({"expression": "1"}));
        let error = evaluate_js(evaluate(), &handler)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.starts_with("A JavaScript confirm dialog is open on this tab (\"Sure?\")"),
            "{error}"
        );
        // And handle_dialog dismisses it
        let reply = handle_dialog(call("handle_dialog", json!({"accept": false})), &handler)
            .await
            .unwrap();
        assert!(ts::text(&reply).starts_with("Dialog dismissed."));
        let sent = &mock
            .bidi()
            .commands_named("browsingContext.handleUserPrompt")[0]
            .params;
        assert_eq!(sent, &json!({"context": "ctx-0", "accept": false}));
        assert!(tab.dialog.lock().await.open.is_none());
        // Having asked for a promise of the page's, which settles once its
        // handler ended: a script Firefox runs before that
        let asked = mock.bidi().commands_named("script.evaluate");
        let asked = &asked.last().unwrap().params;
        assert_eq!(asked["expression"], "(async () => { await null; })()");
        assert_eq!(asked["awaitPromise"], true);
        ts::stop(&handler).await;
    }

    /// Waits until the pump recorded the dialog `tab` opened.
    async fn opened(tab: &crate::backend::bidi::session::FirefoxTab) {
        for _ in 0..100 {
            if tab.dialog.lock().await.open.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    /// ISSUE-80 (Firefox): accepting a `prompt` without `prompt_text`
    /// answers its default (`userText`), as a user pressing OK does.
    #[tokio::test]
    async fn accepted_prompts_answer_their_default() {
        let mock = MockFirefox::start(false).await.unwrap();
        mock.bidi()
            .respond_with("browsingContext.handleUserPrompt", |_| json!({}));
        let handler = ts::handler(&mock);
        let session = handler.firefox(None).await.unwrap();
        session.browser().await.unwrap();
        let (_, tab) = session.tab(None).await.unwrap();
        let prompt = json!({"context": "ctx-0", "type": "prompt", "message": "Name?", "handler": "ignore", "defaultValue": "default-name"});
        mock.bidi().emit("browsingContext.userPromptOpened", prompt);
        opened(&tab).await;
        handle_dialog(call("handle_dialog", json!({"accept": true})), &handler)
            .await
            .unwrap();
        let sent = mock
            .bidi()
            .commands_named("browsingContext.handleUserPrompt");
        assert_eq!(sent[0].params["userText"], "default-name");
        ts::stop(&handler).await;
    }

    /// ISSUE-76 (Firefox): accepting a `beforeunload` returns once the
    /// navigation it allowed committed, so a navigation right after does
    /// not cancel it ("Beforeunload prompt was rejected"); dismissing one,
    /// or accepting another dialog, does not wait.
    #[tokio::test]
    async fn accepted_beforeunload_waits_for_the_navigation() {
        // Given a tab with a beforeunload open, whose navigation commits 300 ms
        // after the dialog is answered
        let mock = std::sync::Arc::new(MockFirefox::start(false).await.unwrap());
        mock.bidi()
            .respond_with("browsingContext.handleUserPrompt", |_| json!({}));
        let handler = ts::handler(&mock);
        let session = handler.firefox(None).await.unwrap();
        session.browser().await.unwrap();
        let (_, tab) = session.tab(None).await.unwrap();
        let open = |kind: &str| json!({"context": "ctx-0", "type": kind, "message": "Leave?", "handler": "ignore"});
        mock.bidi()
            .emit("browsingContext.userPromptOpened", open("beforeunload"));
        opened(&tab).await;
        let firefox = mock.clone();
        tokio::spawn(async move {
            let bidi = firefox.bidi();
            while bidi.count("browsingContext.handleUserPrompt") == 0 {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            let committed = json!({"context": "ctx-0", "navigation": "n9", "timestamp": 1, "url": "http://a/next"});
            bidi.emit("browsingContext.navigationCommitted", committed);
        });
        // When it is accepted
        let start = std::time::Instant::now();
        let accept = call("handle_dialog", json!({"accept": true}));
        let reply = handle_dialog(accept, &handler).await.unwrap();
        // Then the call returned once the navigation committed, naming it
        let waited = start.elapsed();
        assert!(
            waited >= std::time::Duration::from_millis(300),
            "{waited:?}"
        );
        assert!(waited < std::time::Duration::from_secs(3), "{waited:?}");
        assert!(
            ts::text(&reply).contains("http://a/next"),
            "{}",
            ts::text(&reply)
        );
        // And a dismissed one answers at once
        mock.bidi()
            .emit("browsingContext.userPromptOpened", open("beforeunload"));
        opened(&tab).await;
        let start = std::time::Instant::now();
        handle_dialog(call("handle_dialog", json!({"accept": false})), &handler)
            .await
            .unwrap();
        assert!(start.elapsed() < std::time::Duration::from_millis(200));
        ts::stop(&handler).await;
    }

    /// #360 (Firefox): with --local, accepting the `beforeunload` that held
    /// a navigation fails when the tab ends on an address that is not
    /// local, and the tab is sent back to about:blank, any dialog of that
    /// page dismissed first.
    #[tokio::test]
    async fn local_mode_refuses_an_accept_that_ends_remote() {
        // Given a --local tab with a beforeunload open, whose navigation
        // commits on a remote address
        let mock = std::sync::Arc::new(MockFirefox::start(false).await.unwrap());
        let leaving = "http://127.0.0.1:8/leaving.html";
        let handler = failing_on(&mock, leaving, leaving);
        let session = handler.firefox(None).await.unwrap();
        session.browser().await.unwrap();
        let (_, tab) = session.tab(None).await.unwrap();
        let open = json!({"context": "ctx-0", "type": "beforeunload", "message": "Leave?", "handler": "ignore"});
        mock.bidi().emit("browsingContext.userPromptOpened", open);
        opened(&tab).await;
        let firefox = mock.clone();
        tokio::spawn(async move {
            let bidi = firefox.bidi();
            while bidi.count("browsingContext.handleUserPrompt") == 0 {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            let committed = json!({"context": "ctx-0", "navigation": "n9", "timestamp": 1, "url": "http://127.0.0.2:8/r.html"});
            bidi.emit("browsingContext.navigationCommitted", committed);
        });
        // When it is accepted
        let accept = call("handle_dialog", json!({"accept": true}));
        let error = handle_dialog(accept, &handler)
            .await
            .unwrap_err()
            .to_string();
        // Then it fails naming --local and the remote origin
        assert!(
            error.contains("--local") && error.ends_with("(http://127.0.0.2:8)"),
            "{error}"
        );
        assert!(error.contains("sent back to about:blank"), "{error}");
        // And the page's dialog was dismissed, then the tab blanked
        let handled = mock
            .bidi()
            .commands_named("browsingContext.handleUserPrompt");
        let accepted: Vec<&Value> = handled.iter().map(|c| &c.params["accept"]).collect();
        assert_eq!(accepted, [&json!(true), &json!(false)]);
        let sent = mock.bidi().commands_named("browsingContext.navigate");
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].params["url"], "about:blank");
        ts::stop(&handler).await;
    }

    /// #293 (Firefox): a history move a `beforeunload` held commits
    /// without `browsingContext.navigationCommitted` (nor `load`) once the
    /// dialog is accepted: the move is seen in the tab's URL instead, and
    /// the reply names the URL reached at once, not after 5 s.
    #[tokio::test]
    async fn accepted_beforeunload_of_a_history_move_names_the_url() {
        use std::sync::atomic::{AtomicBool, Ordering};
        // Given a tab at http://a/bu with a beforeunload open, which goes
        // to http://a/first once it is accepted, announcing no commit
        let mock = MockFirefox::start(false).await.unwrap();
        let left = std::sync::Arc::new(AtomicBool::new(false));
        let leaving = left.clone();
        mock.bidi()
            .respond_with("browsingContext.handleUserPrompt", move |_| {
                leaving.store(true, Ordering::SeqCst);
                json!({})
            });
        mock.bidi()
            .respond_with("browsingContext.getTree", move |_| {
                let url = match left.load(Ordering::SeqCst) {
                    true => "http://a/first",
                    false => "http://a/bu",
                };
                json!({"contexts": [{"context": "ctx-0", "url": url, "children": [], "parent": null,
                "userContext": "default", "originalOpener": null, "clientWindow": "w"}]})
            });
        let handler = ts::handler(&mock);
        let session = handler.firefox(None).await.unwrap();
        session.browser().await.unwrap();
        let (_, tab) = session.tab(None).await.unwrap();
        let open = json!({"context": "ctx-0", "type": "beforeunload", "message": "Leave?", "handler": "ignore"});
        mock.bidi().emit("browsingContext.userPromptOpened", open);
        opened(&tab).await;
        // When it is accepted
        let start = std::time::Instant::now();
        let accept = call("handle_dialog", json!({"accept": true}));
        let reply = handle_dialog(accept, &handler).await.unwrap();
        // Then the reply names the URL reached, well before the 5 s wait
        assert!(
            start.elapsed() < std::time::Duration::from_secs(2),
            "{:?}",
            start.elapsed()
        );
        assert!(
            ts::text(&reply).contains("The tab navigated to http://a/first."),
            "{}",
            ts::text(&reply)
        );
        // And the tab is listed there
        assert_eq!(read(&session.tabs).tabs["tab-1"].url, "http://a/first");
        ts::stop(&handler).await;
    }

    /// AUD-IN-22 (Firefox): a full-page capture of a tall page is clipped
    /// to FULL_PAGE_MAX and the reply says so.
    #[tokio::test]
    async fn tall_full_page_is_cut_with_a_note() {
        use crate::handler::cdp_domains::page::capture_screenshot::FULL_PAGE_MAX;
        // Given a page 1905 x 30000 px
        let mock = MockFirefox::start(false).await.unwrap();
        mock.bidi().respond_with("script.evaluate", |_| {
            evaluate_success(ts::remote(&json!({"width": 1905, "height": 30000})))
        });
        mock.bidi().respond_with(
            "browsingContext.captureScreenshot",
            |_| json!({"type": "success", "result": {"data": "iVBO"}}),
        );
        let handler = ts::handler(&mock);
        // When the whole page is captured
        let args = json!({"full_page": true});
        let reply = capture_screenshot(call("capture_screenshot", args), &handler)
            .await
            .unwrap();
        // Then the capture is a box clip of the document's top, with a note
        let sent = &mock
            .bidi()
            .commands_named("browsingContext.captureScreenshot")[0]
            .params;
        assert_eq!(sent["origin"], "document");
        assert_eq!(
            sent["clip"],
            json!({"type": "box", "x": 0.0, "y": 0.0, "width": 1905.0, "height": FULL_PAGE_MAX})
        );
        let note = &reply.content[1].as_text_content().unwrap().text;
        assert!(note.contains("16384 of 30000"), "{note}");
        ts::stop(&handler).await;
    }

    /// ISSUE-33 (Firefox): with a selector the capture is a box clip of the
    /// document, at the element.
    #[tokio::test]
    async fn an_element_is_captured_alone() {
        // Given an element at (10, 2000) of 123 x 45 px in the document
        let mock = MockFirefox::start(false).await.unwrap();
        let measured = json!({"status": "ok", "x": 10, "y": 2000, "width": 123, "height": 45});
        page_with_point(&mock, measured);
        mock.bidi().respond_with(
            "browsingContext.captureScreenshot",
            |_| json!({"type": "success", "result": {"data": "iVBO"}}),
        );
        let handler = ts::handler(&mock);
        // When it is captured
        let args = json!({"selector": "#chart"});
        capture_screenshot(call("capture_screenshot", args), &handler)
            .await
            .unwrap();
        // Then the capture is clipped to its box
        let sent = &mock
            .bidi()
            .commands_named("browsingContext.captureScreenshot")[0]
            .params;
        assert_eq!(sent["origin"], "document");
        assert_eq!(
            sent["clip"],
            json!({"type": "box", "x": 10.0, "y": 2000.0, "width": 123.0, "height": 45.0})
        );
        ts::stop(&handler).await;
    }

    /// #424 (Firefox): what starts before the document's origin, on a page
    /// of right-to-left text, is captured in the parent process, at its
    /// place: BiDi cuts a document's capture at its origin, and gave a full
    /// page without what overflows.
    #[tokio::test]
    async fn what_starts_before_the_origin_is_captured_in_the_parent_process() {
        let page = json!({"x": -1080, "y": 0, "width": 3000, "height": 300});
        let element = json!({"status": "ok", "x": -1080, "y": 0, "width": 100, "height": 300});
        let whole = json!({"full_page": true});
        let left = json!({"selector": "#left", "format": "jpeg", "quality": 40});
        for (args, measured, format) in [
            (whole, page, r#"["image/png",1.0]"#),
            (left, element, r#"["image/jpeg",0.4]"#),
        ] {
            // Given a page that starts 1080 px to the left of its origin
            let mock = ts::firefox_with_debugger().await;
            let width = measured["width"].as_f64().unwrap();
            page_with_point(&mock, measured);
            let handler = ts::started(&mock).await;
            let session = handler.firefox(None).await.unwrap();
            ts::parent_answers(&mock, &session, &json!("iVBORw0KGgo=")).await;
            // When it is captured
            let shot = call("capture_screenshot", args);
            let reply = capture_screenshot(shot, &handler).await.unwrap();
            // Then the image is the one the parent process took of the box
            let image = serde_json::to_value(&reply.content[0]).unwrap();
            assert_eq!(image["data"], "iVBORw0KGgo=");
            let rdp = mock.rdp().unwrap().requests();
            let mut asked = rdp.iter().rev();
            let taken = asked.find(|r| r.request_type == "evaluateJSAsync").unwrap();
            let text = taken.params["text"].as_str().unwrap();
            let clip = json!([-1080.0, 0.0, width, 300.0]).to_string();
            assert!(text.contains(&clip) && text.contains(format), "{text}");
            assert_eq!(taken.params["mapped"]["await"], true);
            // And BiDi was not asked, nor is the process's target left there
            let bidi = "browsingContext.captureScreenshot";
            assert!(mock.bidi().commands_named(bidi).is_empty());
            assert_eq!(rdp.last().unwrap().request_type, "detach");
            ts::stop(&handler).await;
        }
    }

    /// #424 (Firefox): without its debugger port, what starts before the
    /// document's origin is not captured, which the error says, and an
    /// element's scroll is put back.
    #[tokio::test]
    async fn what_starts_before_the_origin_needs_the_debugger() {
        let page = json!({"x": -1080, "y": 0, "width": 3000, "height": 300});
        let element = json!({"status": "ok", "x": -1080, "y": 0, "width": 100, "height": 300});
        for (args, measured) in [
            (json!({"full_page": true}), page),
            (json!({"selector": "#left"}), element),
        ] {
            // Given such a page on a Firefox without the port
            let mock = MockFirefox::start(false).await.unwrap();
            page_with_point(&mock, measured);
            let handler = ts::started(&mock).await;
            // When it is captured, Then it fails naming the port
            let shot = call("capture_screenshot", args.clone());
            let error = capture_screenshot(shot, &handler).await.unwrap_err();
            let error = error.to_string();
            assert!(error.contains("--no-firefox-debugger"), "{error}");
            let bidi = "browsingContext.captureScreenshot";
            assert!(mock.bidi().commands_named(bidi).is_empty());
            // And the page is where it was
            let scripts = mock.bidi().commands_named("script.evaluate");
            let restored = &scripts.last().unwrap().params["expression"];
            let restores = *restored == crate::util::js::RESTORE_SCROLL;
            assert_eq!(restores, args.get("selector").is_some());
            ts::stop(&handler).await;
        }
    }

    /// AUD-EV-12 (Firefox): an object result is held by reference and
    /// read in the page; one over the limit is described, never sent
    /// whole, and the reference is released.
    #[tokio::test]
    async fn large_objects_are_measured_in_the_page() {
        // Given a page where the expression is an array too large to return
        let mock = MockFirefox::start(false).await.unwrap();
        mock.bidi().respond_with("script.evaluate", |_| {
            evaluate_success(json!({"type": "array", "handle": "h1"}))
        });
        mock.bidi().respond_with("script.callFunction", |_| {
            ts::read_answer(&json!({"chars": 25_000_000}))
        });
        let handler = ts::handler(&mock);
        // When evaluate_js runs
        let args = json!({"expression": "big"});
        let reply = evaluate_js(call("evaluate_js", args), &handler)
            .await
            .unwrap();
        // Then the reply describes it
        let body: Value = serde_json::from_str(&ts::text(&reply)).unwrap();
        assert_eq!(body["value"], Value::Null);
        assert_eq!(body["subtype"], "array");
        assert_eq!(body["truncated"], true);
        assert!(
            body["description"].as_str().unwrap().contains("25000000"),
            "{body}"
        );
        // And the evaluation was by reference, the read measured, the handle released
        let evaluated = mock.bidi().commands_named("script.evaluate");
        let code = |c: &&bidi_browser_lite::test_support::RecordedCommand| !page::stamps(&c.params);
        let sent = &evaluated.iter().find(code).unwrap().params;
        assert_eq!(sent["resultOwnership"], "root");
        assert_eq!(sent["serializationOptions"]["maxObjectDepth"], 0);
        let read = &mock.bidi().commands_named("script.callFunction")[0].params;
        assert_eq!(read["this"], json!({"handle": "h1"}));
        assert_eq!(
            read["functionDeclaration"],
            crate::handler::evaluation::READ
        );
        assert_eq!(
            read["arguments"][1],
            json!({"type": "string", "value": "array"})
        );
        let released = &mock.bidi().commands_named("script.disown")[0].params;
        assert_eq!(released["handles"], json!(["h1"]));
        ts::stop(&handler).await;
    }

    /// #258 (Firefox): a read of the result that throws in the page is the
    /// server's, not the agent's code: the value is described, as on
    /// Chrome, and the call does not fail.
    #[tokio::test]
    async fn a_read_that_throws_describes_the_value() {
        // Given an array whose read throws (a revoked Proxy inside)
        let mock = MockFirefox::start(false).await.unwrap();
        mock.bidi().respond_with("script.evaluate", |_| {
            evaluate_success(json!({"type": "array", "handle": "h1"}))
        });
        mock.bidi().respond_with("script.callFunction", |_| {
            let error = json!({"type": "error", "handle": "e1"});
            let details = json!({"text": "TypeError: illegal operation attempted on a revoked proxy", "lineNumber": 0, "columnNumber": 1145, "exception": error, "stackTrace": {"callFrames": []}});
            json!({"type": "success", "result": {"type": "exception", "exceptionDetails": details, "realm": "r1"}})
        });
        let handler = ts::handler(&mock);
        // When evaluate_js returns it
        let args = json!({"expression": "[p]"});
        let reply = evaluate_js(call("evaluate_js", args), &handler)
            .await
            .unwrap();
        // Then it is described, without a length the server does not know
        let body: Value = serde_json::from_str(&ts::text(&reply)).unwrap();
        let described =
            json!({"value": null, "type": "object", "subtype": "array", "description": "Array"});
        assert_eq!(body, described);
        ts::stop(&handler).await;
    }

    /// #121 (Firefox): `user_gesture: true` runs the expression with user
    /// activation (`userActivation`, also when it runs as an async
    /// function); without it, and for the server's own reads, none is sent.
    #[tokio::test]
    async fn user_activation_is_sent_only_when_asked() {
        // Given a page that refuses top-level await
        let mock = MockFirefox::start(false).await.unwrap();
        mock.bidi().respond_with("script.evaluate", |params| {
            let expression = params["expression"].as_str().unwrap_or_default();
            if expression.starts_with("(async () =>") {
                return evaluate_success(json!({"type": "object", "handle": "h1"}));
            }
            let syntax = json!({"type": "error", "handle": "e1"});
            let details = json!({"text": "SyntaxError: await is only valid in async functions and the top level bodies of modules", "lineNumber": 0, "columnNumber": 0, "exception": syntax, "stackTrace": {"callFrames": []}});
            json!({"type": "success", "result": {"type": "exception", "exceptionDetails": details, "realm": "r1"}})
        });
        mock.bidi().respond_with("script.callFunction", |_| {
            evaluate_success(ts::remote(&json!({"a": 1})))
        });
        let handler = ts::handler(&mock);
        // When evaluate_js runs with user_gesture true, then without it
        let expression = "await navigator.clipboard.writeText('x')";
        for args in [
            json!({"expression": expression, "user_gesture": true}),
            json!({"expression": expression}),
        ] {
            evaluate_js(call("evaluate_js", args), &handler)
                .await
                .unwrap();
        }
        // Then only the first call's evaluations carried user activation
        let sent = |method: &str, own: bool| -> Vec<Value> {
            let commands = mock.bidi().commands_named(method);
            commands
                .iter()
                .filter(|c| page::stamps(&c.params) == own)
                .map(|c| c.params["userActivation"].clone())
                .collect()
        };
        assert_eq!(sent("script.evaluate", false), [json!(true), Value::Null]);
        // And the server's own reads (the document's stamp, the result) never did
        assert!(sent("script.evaluate", true).iter().all(Value::is_null));
        assert!(
            sent("script.callFunction", false)
                .iter()
                .all(Value::is_null)
        );
        ts::stop(&handler).await;
    }

    /// AUD-EV-02 (Firefox): an object is read through READ (its JSON form,
    /// named by its class when not a plain one); one without a JSON form
    /// (a Map) is described by the page, and a function by its source, as
    /// on Chrome.
    #[tokio::test]
    async fn objects_are_read_as_json_and_named() {
        let mock = MockFirefox::start(false).await.unwrap();
        mock.bidi().respond_with("script.evaluate", |params| {
            let expression = params["expression"].as_str().unwrap_or_default();
            let kind = match expression {
                "m" => "map",
                "f" => "function",
                _ => "object",
            };
            evaluate_success(json!({"type": kind, "handle": "h1"}))
        });
        mock.bidi().respond_with("script.callFunction", |params| {
            let read = params["functionDeclaration"] == crate::handler::evaluation::READ;
            match (read, params["arguments"][1]["value"].as_str()) {
                (true, Some("map")) => ts::read_answer(&json!({"label": "Map(1)"})),
                (true, _) => ts::read_answer(&json!({"json": "\"http://a/\"", "class": "URL"})),
                (false, _) => evaluate_success(
                    json!({"type": "string", "value": "function foo(a) { return a; }"}),
                ),
            }
        });
        let handler = ts::handler(&mock);
        let body = async |expression: &str| -> Value {
            let args = json!({"expression": expression});
            let reply = evaluate_js(call("evaluate_js", args), &handler)
                .await
                .unwrap();
            serde_json::from_str(&ts::text(&reply)).unwrap()
        };
        let url = json!({"value": "http://a/", "type": "object", "description": "URL"});
        assert_eq!(body("u").await, url);
        let map =
            json!({"value": null, "type": "object", "subtype": "map", "description": "Map(1)"});
        assert_eq!(body("m").await, map);
        let function = body("f").await;
        assert_eq!(function["description"], "function foo(a) { return a; }");
        ts::stop(&handler).await;
    }

    /// #246 (Firefox): a Date, a Proxy and a list of nodes are asked of the
    /// page for their JSON form, as on Chrome (a Date and a Proxy had
    /// `value: null`); a RegExp, whose form is `{}`, is described.
    #[tokio::test]
    async fn the_page_is_asked_for_the_json_form_of_any_kind_of_object() {
        // Given results of four kinds, each held by a handle
        let mock = MockFirefox::start(false).await.unwrap();
        mock.bidi().respond_with("script.evaluate", |params| {
            let remote = match params["expression"].as_str().unwrap_or_default() {
                "d" => {
                    json!({"type": "date", "value": "1970-01-01T00:00:00.000Z", "handle": "date"})
                }
                "p" => json!({"type": "proxy", "handle": "proxy"}),
                "n" => json!({"type": "nodelist", "handle": "nodes"}),
                _ => json!({"type": "regexp", "handle": "regexp"}),
            };
            evaluate_success(remote)
        });
        mock.bidi().respond_with("script.callFunction", |params| {
            let asked = params["functionDeclaration"] == crate::handler::evaluation::READ;
            let date = json!({"json": "\"1970-01-01T00:00:00.000Z\"", "class": "Date"});
            match (params["this"]["handle"].as_str(), asked) {
                (Some("date"), true) => ts::read_answer(&date),
                (Some("proxy"), true) => ts::read_answer(&json!({"json": "{\"a\":1}"})),
                (Some("nodes"), true) => {
                    ts::read_answer(&json!({"label": "NodeList(2)", "subtype": "array"}))
                }
                (Some("regexp"), false) => evaluate_success(
                    json!({"type": "regexp", "value": {"pattern": "x", "flags": "g"}}),
                ),
                _ => evaluate_success(json!({"type": "string", "value": "read the wrong way"})),
            }
        });
        let handler = ts::handler(&mock);
        let body = async |expression: &str| -> Value {
            let args = json!({"expression": expression});
            let reply = evaluate_js(call("evaluate_js", args), &handler)
                .await
                .unwrap();
            serde_json::from_str(&ts::text(&reply)).unwrap()
        };
        // When evaluate_js returns each, then a Date is its JSON form
        let date = json!({"value": "1970-01-01T00:00:00.000Z", "type": "object", "subtype": "date", "description": "Date"});
        assert_eq!(body("d").await, date);
        // And a Proxy its target's
        let proxy = json!({"value": {"a": 1}, "type": "object", "subtype": "proxy"});
        assert_eq!(body("p").await, proxy);
        // And a list of nodes and a RegExp are described
        let nodes = json!({"value": null, "type": "object", "subtype": "array", "description": "NodeList(2)"});
        assert_eq!(body("n").await, nodes);
        let regexp =
            json!({"value": null, "type": "object", "subtype": "regexp", "description": "/x/g"});
        assert_eq!(body("r").await, regexp);
        ts::stop(&handler).await;
    }

    /// AUD-IN-20 (Firefox): a bad format fails before any capture (Firefox
    /// answered a PNG, labelled `image/gif`).
    #[tokio::test]
    async fn bad_format_sends_nothing() {
        let mock = MockFirefox::start(false).await.unwrap();
        let handler = ts::handler(&mock);
        let args = json!({"format": "gif"});
        let error = capture_screenshot(call("capture_screenshot", args), &handler)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("Unsupported image format 'gif'"), "{error}");
        assert!(
            mock.bidi()
                .commands_named("browsingContext.captureScreenshot")
                .is_empty()
        );
        ts::stop(&handler).await;
    }

    /// AUD-IN-14: a long text is typed in batches of KEYS_PER_ACTION
    /// characters, so no `input.performActions` outlasts the command timeout
    /// (20 000 characters timed out half typed).
    #[tokio::test]
    async fn long_text_is_typed_in_batches() {
        let mock = MockFirefox::start(false).await.unwrap();
        let typed = json!({"status": "done", "matches": true, "empty": false});
        fill_page(&mock, json!({"status": "ready"}), typed);
        let handler = ts::handler(&mock);
        let text = "x".repeat(page::KEYS_PER_ACTION * 2 + 1);
        let args = json!({"selector": "#a", "text": text});
        fill_input(call("fill_input", args), &handler)
            .await
            .unwrap();
        let batches = mock.bidi().commands_named("input.performActions");
        assert_eq!(batches.len(), 3);
        let keys = |i: usize| {
            batches[i].params["actions"][0]["actions"]
                .as_array()
                .unwrap()
                .len()
        };
        assert_eq!(
            (keys(0), keys(1), keys(2)),
            (page::KEYS_PER_ACTION * 2, page::KEYS_PER_ACTION * 2, 2)
        );
        assert_eq!(mock.bidi().commands_named("input.releaseActions").len(), 1);
        ts::stop(&handler).await;
    }

    /// #216: a tab, and a newline in a one-line field, are inserted as text
    /// from script, between the key actions of the characters around them,
    /// as Chrome inserts them (`Input.insertText`): Firefox pressed a key
    /// named `"\t"`, which fired a keydown Chrome does not.
    #[tokio::test]
    async fn control_characters_are_inserted_between_the_keys() {
        // Given a one-line field
        let mock = MockFirefox::start(false).await.unwrap();
        let typed = json!({"status": "done", "matches": true, "empty": false});
        fill_page(&mock, json!({"status": "ready"}), typed);
        let handler = ts::handler(&mock);
        // When a text with a tab and a newline between two letters is typed
        let args = json!({"selector": "#a", "text": "a\t\nb"});
        fill_input(call("fill_input", args), &handler)
            .await
            .unwrap();
        // Then each letter is a key action, around one script that inserts both
        assert_eq!(
            script_and_input(&mock),
            [
                "script.evaluate",
                "input.performActions",
                "script.evaluate",
                "input.performActions",
                "input.releaseActions",
                "script.evaluate"
            ]
        );
        let actions = mock.bidi().commands_named("input.performActions");
        let press =
            |key: &str| json!([{"type": "keyDown", "value": key}, {"type": "keyUp", "value": key}]);
        assert_eq!(actions[0].params["actions"][0]["actions"], press("a"));
        assert_eq!(actions[1].params["actions"][0]["actions"], press("b"));
        let insert = &mock.bidi().commands_named("script.evaluate")[1].params;
        let expression = insert["expression"].as_str().unwrap();
        assert!(
            expression.contains(
                r#"for (const c of "\t\n") native(doc, 'execCommand')('insertText', false, c);"#
            ),
            "{expression}"
        );
        // And in the context the keys are typed into
        assert_eq!(insert["target"]["context"], actions[0].params["context"]);
        ts::stop(&handler).await;
    }

    /// #216: in a textarea a newline stays the Enter key, in the keys'
    /// action, and a text of control characters alone sends no key.
    #[tokio::test]
    async fn only_keys_go_through_key_actions() {
        // Given a textarea
        let mock = MockFirefox::start(false).await.unwrap();
        let typed = json!({"status": "done", "matches": true, "empty": false});
        fill_page(&mock, json!({"status": "ready", "multiline": true}), typed);
        let handler = ts::handler(&mock);
        // When a line break, then a tab alone, are typed
        for text in ["a\n", "\t"] {
            let args = json!({"selector": "#a", "text": text});
            fill_input(call("fill_input", args), &handler)
                .await
                .unwrap();
        }
        // Then Enter is a key of the one action, and the tab pressed none
        let actions = mock.bidi().commands_named("input.performActions");
        assert_eq!(actions.len(), 1);
        let keys = &actions[0].params["actions"][0]["actions"];
        assert_eq!(keys[2], json!({"type": "keyDown", "value": "\u{E007}"}));
        assert_eq!(mock.bidi().commands_named("input.releaseActions").len(), 1);
        ts::stop(&handler).await;
    }

    /// AUD-IN-08: on Firefox too, a non-editable element fails and no key is typed.
    #[tokio::test]
    async fn fill_non_editable_sends_no_keys() {
        // Given a page where "#d" is read-only
        let mock = MockFirefox::start(false).await.unwrap();
        let prepared = json!({"status": "not_editable", "reason": "read-only"});
        fill_page(&mock, prepared, json!(null));
        let handler = ts::handler(&mock);
        // When fill_input targets it
        let args = json!({"selector": "#d", "text": "x"});
        let error = fill_input(call("fill_input", args), &handler)
            .await
            .unwrap_err()
            .to_string();
        // Then it fails like on Chrome and no input action was sent
        assert_eq!(
            error,
            "Element '#d' is not editable (read-only); nothing was typed."
        );
        assert_eq!(script_and_input(&mock), ["script.evaluate"]);
        ts::stop(&handler).await;
    }

    /// AUD-IN-10: on Firefox too, a field left empty after typing is an error.
    #[tokio::test]
    async fn fill_rejected_text_is_an_error() {
        let mock = MockFirefox::start(false).await.unwrap();
        let typed = json!({"status": "done", "matches": false, "empty": true});
        fill_page(&mock, json!({"status": "ready"}), typed);
        let handler = ts::handler(&mock);
        let args = json!({"selector": "#num", "text": "abc"});
        let error = fill_input(call("fill_input", args), &handler)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.starts_with("'#num' is empty after typing"), "{error}");
        ts::stop(&handler).await;
    }

    /// BID-17: fill_input focuses and clears, then types every character.
    #[tokio::test]
    async fn fill_replaces_value() {
        // Given a page where "#q" exists
        let mock = MockFirefox::start(false).await.unwrap();
        let typed = json!({"status": "done", "matches": true, "empty": false});
        fill_page(&mock, json!({"status": "ready"}), typed);
        let handler = ts::handler(&mock);
        // When fill_input types "ñandú"
        let args = json!({"selector": "#q", "text": "ñandú"});
        fill_input(call("fill_input", args), &handler)
            .await
            .unwrap();
        // Then the clear snippet ran before the key actions, one down/up per char
        let commands = mock.bidi().commands();
        let clear = commands
            .iter()
            .position(|c| c.method == "script.evaluate")
            .unwrap();
        let typed = commands
            .iter()
            .position(|c| c.method == "input.performActions")
            .unwrap();
        assert!(clear < typed);
        assert!(
            commands[clear].params["expression"]
                .as_str()
                .unwrap()
                .contains("focus()")
        );
        let keys = commands[typed].params["actions"][0]["actions"]
            .as_array()
            .unwrap();
        let downs: String = keys
            .iter()
            .filter(|k| k["type"] == "keyDown")
            .map(|k| k["value"].as_str().unwrap())
            .collect();
        assert_eq!(downs, "ñandú");
        assert_eq!(keys.len(), 10);
        assert_eq!(mock.bidi().count("input.releaseActions"), 1);
        ts::stop(&handler).await;
    }

    /// BID-19: inspect_dom works on Firefox with the same output as Chrome.
    #[tokio::test]
    async fn inspect_dom_same_output_as_chrome() {
        use crate::handler::cdp_domains::runtime::inspect_dom::InspectDomTool;
        use crate::handler::cdp_domains::tests::{mock_handler, spawn_mock_chrome_server};
        // Given the HTML the Chrome mock serves, also served by the Firefox mock
        let html = "<html><body><h1>Hello World</h1><div id='test'>This is a test</div><input id='test-input' value='' /></body></html>";
        let mock = MockFirefox::start(false).await.unwrap();
        mock.bidi().respond_with("script.evaluate", move |_| {
            evaluate_success(json!({"type": "string", "value": html}))
        });
        let firefox = ts::handler(&mock);
        let chrome = mock_handler(spawn_mock_chrome_server().await);
        // When inspect_dom looks for "test" on both
        let args = json!({"query": "test", "before": 10, "after": 10});
        let on_firefox = inspect_dom(call("inspect_dom", args.clone()), &firefox)
            .await
            .unwrap();
        let on_chrome = InspectDomTool::handle(call("inspect_dom", args), &chrome)
            .await
            .unwrap();
        // Then the replies are identical
        assert_eq!(ts::text(&on_firefox), ts::text(&on_chrome));
        ts::stop(&firefox).await;
    }

    /// The `get_network_logs` reply (and the mock) for one answered request
    /// of the current navigation whose `network.getData` answers `bytes`.
    async fn body_reply(bytes: Value) -> (MockFirefox, CallToolResult) {
        let mock = MockFirefox::start(false).await.unwrap();
        mock.bidi()
            .respond_with("network.getData", move |_| json!({"bytes": bytes.clone()}));
        let handler = ts::handler(&mock);
        let session = handler.firefox(None).await.unwrap();
        let (_, tab) = session.tab(None).await.unwrap();
        {
            let mut network = tab.network.lock().await;
            for (method, fixture) in [
                (
                    "network.beforeRequestSent",
                    include_str!("../../../tests/fixtures/bidi/event-before-request-sent.json"),
                ),
                (
                    "network.responseCompleted",
                    include_str!("../../../tests/fixtures/bidi/event-response-completed.json"),
                ),
            ] {
                let event: Value = serde_json::from_str(fixture).unwrap();
                super::super::pump::on_network(method, &event["params"], &mut network);
            }
        }
        let args = json!({"include_details": true, "type_filter": "rest"});
        let reply = network_logs(call("get_network_logs", args), &handler)
            .await
            .unwrap();
        ts::stop(&handler).await;
        (mock, reply)
    }

    /// What the mock Firefox kept: request `BIN`'s body is binary.
    fn kept_body(params: &Value) -> Value {
        let bytes = match params["dataType"].as_str() {
            Some("request") if params["request"] == "BIN" => {
                json!({"type": "base64", "value": "AP8B"})
            }
            Some("request") => json!({"type": "string", "value": "{\"a\":1}"}),
            _ => json!({"type": "string", "value": "ok"}),
        };
        json!({"bytes": bytes})
    }

    /// ISSUE-78 (Firefox): request bodies are collected too and fetched
    /// with `network.getData {dataType: "request"}` for a request that has
    /// one (it was always null); a binary one says it is base64.
    #[tokio::test]
    async fn request_bodies_are_fetched() {
        // Given a session collecting request and response bodies
        let mock = MockFirefox::start(false).await.unwrap();
        mock.bidi().respond_with("network.getData", kept_body);
        let handler = ts::handler(&mock);
        let session = handler.firefox(None).await.unwrap();
        let (_, tab) = session.tab(None).await.unwrap();
        let collectors = mock.bidi().commands_named("network.addDataCollector");
        assert_eq!(
            collectors[0].params["dataTypes"],
            json!(["request", "response"])
        );
        // And two answered POSTs with a body, and a GET without one
        {
            let mut network = tab.network.lock().await;
            for (id, method, size) in [("TXT", "POST", 7), ("BIN", "POST", 3), ("GET", "GET", 0)] {
                let request = json!({"request": id, "url": "http://a/echo", "method": method, "headers": [], "bodySize": size});
                let answer =
                    json!({"request": request, "response": {"status": 200, "headers": []}});
                super::super::pump::on_network(
                    "network.beforeRequestSent",
                    &json!({"request": request}),
                    &mut network,
                );
                super::super::pump::on_network("network.responseCompleted", &answer, &mut network);
            }
        }
        // When get_network_logs asks for details with the bodies shown
        let args = json!({"include_details": true, "type_filter": "rest", "include_sensitive_headers": true});
        let reply = network_logs(call("get_network_logs", args), &handler)
            .await
            .unwrap();
        // Then each request body was asked once, and is in the reply
        let asked: Vec<String> = mock
            .bidi()
            .commands_named("network.getData")
            .into_iter()
            .filter(|c| c.params["dataType"] == "request")
            .map(|c| c.params["request"].as_str().unwrap_or_default().to_string())
            .collect();
        assert_eq!(asked.len(), 2, "{asked:?}");
        let requests = &ts::json_of(&reply)["requests"];
        assert_eq!(requests["TXT"]["request_post_data"], "{\"a\":1}");
        assert_eq!(requests["BIN"]["request_post_data"], "AP8B");
        assert_eq!(requests["BIN"]["request_post_data_encoding"], "base64");
        assert!(
            requests["GET"]
                .get("request_post_data")
                .is_none_or(Value::is_null)
        );
        ts::stop(&handler).await;
    }

    /// #301 (Firefox): a request of an earlier navigation still listed
    /// gives its bodies, request and response: Firefox keeps them across
    /// navigations (measured on Firefox 162, same site and another), and
    /// they were asked for the current navigation's requests only.
    #[tokio::test]
    async fn an_earlier_navigations_request_gives_its_bodies() {
        // Given an answered POST with a body, then a navigation
        let mock = MockFirefox::start(false).await.unwrap();
        mock.bidi().respond_with("network.getData", kept_body);
        let handler = ts::handler(&mock);
        let session = handler.firefox(None).await.unwrap();
        let (_, tab) = session.tab(None).await.unwrap();
        {
            let mut network = tab.network.lock().await;
            let request = json!({"request": "TXT", "url": "http://a/echo", "method": "POST", "headers": [], "bodySize": 7});
            let answer = json!({"request": request, "response": {"status": 200, "headers": []}});
            let sent = json!({"request": request});
            super::super::pump::on_network("network.beforeRequestSent", &sent, &mut network);
            super::super::pump::on_network("network.responseCompleted", &answer, &mut network);
            network.split_after_navigation(None);
        }
        // When get_network_logs reads it by its id
        let args = json!({"request_id": "TXT", "include_sensitive_headers": true});
        let reply = network_logs(call("get_network_logs", args), &handler)
            .await
            .unwrap();
        // Then both bodies were asked for, and are in the reply
        let one = ts::json_of(&reply);
        assert_eq!(one["request_post_data"], "{\"a\":1}", "{one}");
        assert_eq!(one["response_body"], "ok", "{one}");
        ts::stop(&handler).await;
    }

    /// BID-22: response bodies are fetched with network.getData (spike H11 ✅).
    #[tokio::test]
    async fn response_bodies_follow_spike() {
        // Given one answered request of the current navigation on tab-1
        // When get_network_logs asks for details
        let (mock, reply) = body_reply(json!({"type": "string", "value": "{\"ok\":true}"})).await;
        // Then the body came from network.getData for that request
        let sent = mock.bidi().commands_named("network.getData");
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].params["dataType"], "response");
        assert!(sent[0].params["request"].is_string());
        assert!(
            ts::text(&reply).contains("{\\\"ok\\\":true}"),
            "{}",
            ts::text(&reply)
        );
        assert!(!ts::text(&reply).contains("response_body_encoding"));
    }

    /// #435 (Firefox): a text body is given in the charset of its response, and
    /// one of another type as the base64 of its bytes: Firefox answers what is
    /// not UTF-8 with a character for each byte, and calls base64 the text of
    /// what is.
    #[tokio::test]
    async fn bodies_are_read_in_their_charset() {
        let mojibake = json!({"type": "string", "value": "\u{93}\u{fa}\u{96}{\u{8c}\u{ea}"});
        let text = json!({"type": "base64", "value": "\u{65e5}\u{672c}"});
        for (content_type, answered, body, encoding) in [
            (
                "text/plain; charset=Shift_JIS",
                mojibake,
                "\u{65e5}\u{672c}\u{8a9e}",
                json!(null),
            ),
            ("application/x-ndjson", text, "5pel5pys", json!("base64")),
        ] {
            // Given a Firefox that kept the body of a response so
            let mock = MockFirefox::start(false).await.unwrap();
            mock.bidi().respond_with(
                "network.getData",
                move |_| json!({"bytes": answered.clone()}),
            );
            let handler = ts::handler(&mock);
            let session = handler.firefox(None).await.unwrap();
            let (_, tab) = session.tab(None).await.unwrap();
            {
                let mut network = tab.network.lock().await;
                let request = json!({"request": "R", "url": "http://a/x", "method": "GET", "headers": [], "bodySize": 0});
                let headers = json!([{"name": "Content-Type", "value": {"type": "string", "value": content_type}}]);
                let answer = json!({"request": request, "response": {"status": 200, "headers": headers, "bodySize": 6}});
                let sent = json!({"request": request});
                super::super::pump::on_network("network.beforeRequestSent", &sent, &mut network);
                super::super::pump::on_network("network.responseCompleted", &answer, &mut network);
            }
            // When the request is asked for
            let args = call("get_network_logs", json!({"request_id": "R"}));
            let one = ts::json_of(&network_logs(args, &handler).await.unwrap());
            // Then its body is what the server sent
            assert_eq!(one["response_body"], body, "{one}");
            assert_eq!(one["response_body_encoding"], encoding, "{one}");
            ts::stop(&handler).await;
        }
    }

    /// AUD-OB-14 (Firefox): a response still loading (only
    /// responseStarted) is not asked for its body, and the reply says so
    /// (network.getData waited 10 s for an open event stream).
    #[tokio::test]
    async fn unfinished_responses_are_noted_not_fetched() {
        let mock = MockFirefox::start(false).await.unwrap();
        let handler = ts::handler(&mock);
        let session = handler.firefox(None).await.unwrap();
        let (_, tab) = session.tab(None).await.unwrap();
        {
            let mut network = tab.network.lock().await;
            for (method, fixture) in [
                (
                    "network.beforeRequestSent",
                    include_str!("../../../tests/fixtures/bidi/event-before-request-sent.json"),
                ),
                (
                    "network.responseStarted",
                    include_str!("../../../tests/fixtures/bidi/event-response-completed.json"),
                ),
            ] {
                let event: Value = serde_json::from_str(fixture).unwrap();
                super::super::pump::on_network(method, &event["params"], &mut network);
            }
        }
        let args = json!({"include_details": true, "type_filter": "rest"});
        let reply = network_logs(call("get_network_logs", args), &handler)
            .await
            .unwrap();
        assert!(mock.bidi().commands_named("network.getData").is_empty());
        let notes = &ts::json_of(&reply)["notes"];
        assert!(
            notes[0]
                .as_str()
                .unwrap()
                .starts_with("1 response still loading"),
            "{notes}"
        );
        ts::stop(&handler).await;
    }

    /// AUD-OB-15 (Firefox): a binary body says it is base64.
    #[tokio::test]
    async fn base64_bodies_are_marked() {
        let (_mock, reply) = body_reply(json!({"type": "base64", "value": "iVBORw0K"})).await;
        let body = ts::json_of(&reply);
        let request = body["requests"]
            .as_object()
            .unwrap()
            .values()
            .next()
            .unwrap()
            .clone();
        assert_eq!(request["response_body"], "iVBORw0K");
        assert_eq!(request["response_body_encoding"], "base64");
    }

    /// The resources of a Firefox 157 fixture packet.
    fn fixture_resources(fixture: &str) -> Vec<Value> {
        let packet: Value = serde_json::from_str(fixture).unwrap();
        packet["array"][0][1].as_array().unwrap().clone()
    }

    /// Calls `name` until its reply contains `needle` (the watcher's
    /// resources arrive asynchronously); the last reply.
    async fn until_contains(handler: &McpHandler, name: &str, args: Value, needle: &str) -> String {
        let mut reply = String::new();
        for _ in 0..100 {
            let result = match name {
                "get_network_logs" => network_logs(call(name, args.clone()), handler).await,
                "audit_page" => audit_page(call(name, args.clone()), handler).await,
                _ => console_logs(call(name, args.clone()), handler).await,
            };
            reply = ts::text(&result.unwrap());
            if reply.contains(needle) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        reply
    }

    /// FWS-01 / FWS-02 / FWS-07: frames are recorded both ways, the filters
    /// work, and frames keep flowing after a navigation.
    #[tokio::test]
    async fn firefox_websocket_frames_are_captured() {
        use bidi_browser_lite::test_support::fixtures::RDP_RESOURCES_WEBSOCKET;
        // Given a Firefox tab watched since the session started
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        let handler = ts::handler(&mock);
        handler
            .firefox(None)
            .await
            .unwrap()
            .browser()
            .await
            .unwrap();
        // When the page exchanges frames
        rdp.emit_resources("websocket", fixture_resources(RDP_RESOURCES_WEBSOCKET));
        // Then get_network_logs filters them like on Chrome
        let args = json!({"type_filter": "websocket", "ws_content_filter": "echo", "url_filter": "8808", "include_details": true});
        let reply = until_contains(&handler, "get_network_logs", args, "echo:").await;
        let body: Value = serde_json::from_str(&reply).unwrap();
        let frames = body["websocket_frames"]["38"].as_array().unwrap();
        assert_eq!(frames.len(), 1, "{reply}");
        assert!(body.get("notes").is_none(), "{reply}");
        // And after a navigation (new target) frames keep coming
        rdp.navigate();
        let mut later = fixture_resources(RDP_RESOURCES_WEBSOCKET);
        later[0]["httpChannelId"] = json!(41);
        later[1]["httpChannelId"] = json!(41);
        rdp.emit_resources("websocket", later[..2].to_vec());
        let args = json!({"type_filter": "websocket"});
        let reply = until_contains(&handler, "get_network_logs", args, "\n41 sent").await;
        assert!(reply.contains("\n41 sent ws://127.0.0.1:8808/"), "{reply}");
        ts::stop(&handler).await;
    }

    /// ISSUE-55 (Firefox): the shared checks run in the tab's page, and
    /// its console errors fail best practices.
    #[tokio::test]
    async fn audit_runs_the_checks_in_the_page() {
        // Given a page whose checks find nothing, and a script error
        let mock = MockFirefox::start(false).await.unwrap();
        let found = json!({"type": "object", "value": [
            ["url", {"type": "string", "value": "http://a/"}],
            ["notes", {"type": "array", "value": []}],
            ["audits", {"type": "array", "value": []}]]});
        mock.bidi()
            .respond_with("script.evaluate", move |_| evaluate_success(found.clone()));
        let handler = ts::handler(&mock);
        handler
            .firefox(None)
            .await
            .unwrap()
            .browser()
            .await
            .unwrap();
        let error = json!({"type": "javascript", "level": "error", "text": "boom",
            "timestamp": 1_791_822_789_737_u64, "source": {"context": "ctx-0", "realm": "r"}});
        mock.bidi().emit("log.entryAdded", error);
        // When the page is audited, Then the error fails best practices
        let reply = until_contains(&handler, "audit_page", json!({}), "boom").await;
        assert!(
            reply.starts_with("Audit of http://a/: 1 failing check(s)"),
            "{reply}"
        );
        let sent = mock.bidi().commands_named("script.evaluate");
        let expression = sent[0].params["expression"].as_str().unwrap();
        assert!(
            expression.contains("const audit = (wanted, maxElements)"),
            "{expression}"
        );
    }

    /// raultov/bidi-lite#4: a console call with a value nested over 128 levels
    /// of JSON (an array some 60 levels deep) is listed: its event was lost.
    #[tokio::test]
    async fn a_deep_console_argument_is_listed() {
        // Given a Firefox tab
        let mock = ts::firefox_with_debugger().await;
        let handler = ts::handler(&mock);
        handler
            .firefox(None)
            .await
            .unwrap()
            .browser()
            .await
            .unwrap();
        // When the page logs an array 100 levels deep
        let deep = (0..100).fold(
            json!({"type": "string", "value": "x"}),
            |value, _| json!({"type": "array", "value": [value]}),
        );
        let args = json!([{"type": "string", "value": "DEEP"}, deep]);
        let call = json!({"type": "console", "method": "log", "level": "info", "text": "DEEP",
            "args": args, "timestamp": 1_791_822_789_737_u64,
            "source": {"context": "ctx-0", "realm": "r"}});
        mock.bidi().emit("log.entryAdded", call);
        // Then it is listed, the array as the console previews it
        let reply = until_contains(&handler, "get_console_logs", json!({}), "DEEP").await;
        assert!(reply.contains("DEEP [Array(1)]"), "{reply}");
        ts::stop(&handler).await;
    }

    /// FWS-03 / FWS-04: page errors reach the console with honest labels,
    /// once even when BiDi reports them too.
    #[tokio::test]
    async fn firefox_page_errors_reach_the_console_once() {
        use bidi_browser_lite::test_support::fixtures::RDP_RESOURCES_ERROR_MESSAGE;
        // Given a watched Firefox tab
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        let handler = ts::handler(&mock);
        handler
            .firefox(None)
            .await
            .unwrap()
            .browser()
            .await
            .unwrap();
        // When BiDi and the watcher both report one script error
        let text = "ReferenceError: nonExistentFunctionCallHere is not defined";
        let bidi = json!({"type": "javascript", "level": "error", "text": text,
            "timestamp": 1_791_822_789_737_u64, "source": {"context": "ctx-0", "realm": "r"}});
        mock.bidi().emit("log.entryAdded", bidi);
        let errors = fixture_resources(RDP_RESOURCES_ERROR_MESSAGE);
        rdp.emit_resources("error-message", errors);
        // Then it is listed once, as a javascript error with its stack
        // (#204), next to the cookie warning
        let details = json!({"include_details": true});
        let reply = until_contains(&handler, "get_console_logs", details, "security").await;
        let body: Value = serde_json::from_str(&reply).unwrap();
        let messages = body["messages"].as_array().unwrap();
        let first_line =
            |m: &&Value| m["text"].as_str().unwrap_or_default().lines().next() == Some(text);
        let script: Vec<&Value> = messages.iter().filter(first_line).collect();
        assert_eq!(script.len(), 1, "{reply}");
        assert_eq!(script[0]["source"], "javascript");
        let stack = "\n    at https://example.com/test.html:43:7";
        assert!(
            script[0]["text"].as_str().unwrap().ends_with(stack),
            "{reply}"
        );
        assert!(
            messages.iter().any(|m| m["source"] == "security"),
            "{reply}"
        );
        ts::stop(&handler).await;
    }

    /// Firefox: an iframe is a target of its own, whose page errors only it
    /// reports: an unhandled rejection in one is listed once, as the
    /// watcher words it (`Uncaught (in promise)`), not as BiDi's copy,
    /// which does not say it was a rejection.
    #[tokio::test]
    async fn a_frames_rejection_is_listed_as_one() {
        use bidi_browser_lite::test_support::fixtures::RDP_RESOURCES_ERROR_MESSAGE;
        // Given a watched Firefox tab with an iframe of its own target
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        let handler = ts::handler(&mock);
        let session = handler.firefox(None).await.unwrap();
        session.browser().await.unwrap();
        let frame = rdp.add_frame("http://localhost:8765/inner.html");
        // When the iframe rejects a promise, reported by BiDi and by the
        // iframe's target
        let text = "Error: frame-rej";
        let at = 1_791_822_789_737_u64;
        let bidi = json!({"type": "javascript", "level": "error", "text": text,
            "timestamp": at, "source": {"context": "ctx-0", "realm": "r"}});
        mock.bidi().emit("log.entryAdded", bidi);
        let mut error = fixture_resources(RDP_RESOURCES_ERROR_MESSAGE)[0].clone();
        error["pageError"]["isPromiseRejection"] = json!(true);
        error["pageError"]["errorMessage"] = json!(text);
        rdp.emit_packet(json!({"type": "resources-available-array", "from": frame,
            "array": [["error-message", [error]]]}));
        // Then it is listed once, as a rejection
        let details = json!({"include_details": true});
        let rejected = format!("Uncaught (in promise) {text}");
        let reply = until_contains(&handler, "get_console_logs", details, &rejected).await;
        let body: Value = serde_json::from_str(&reply).unwrap();
        let messages = body["messages"].as_array().unwrap();
        let listed = |m: &&Value| m["text"].as_str().unwrap_or_default().contains(text);
        let found: Vec<&Value> = messages.iter().filter(listed).collect();
        assert_eq!(found.len(), 1, "{reply}");
        assert!(
            found[0]["text"].as_str().unwrap().starts_with(&rejected),
            "{reply}"
        );
        ts::stop(&handler).await;
    }

    /// A watched Firefox tab whose watcher was asked to follow the service
    /// workers, the last of the watch requests.
    async fn watching_workers() -> (bidi_browser_lite::test_support::MockFirefox, McpHandler) {
        let mock = ts::firefox_with_debugger().await;
        let handler = ts::handler(&mock);
        handler
            .firefox(None)
            .await
            .unwrap()
            .browser()
            .await
            .unwrap();
        let rdp = mock.rdp().unwrap();
        for _ in 0..100 {
            let watched = rdp.requests().into_iter().any(|r| {
                r.request_type == "watchTargets" && r.params["targetType"] == "service_worker"
            });
            if watched {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        (mock, handler)
    }

    /// #213: a watched tab asks the watcher to follow its dedicated and
    /// service workers, and the console calls their targets report.
    #[tokio::test]
    async fn the_watcher_follows_the_workers_console() {
        // Given a watched Firefox tab
        let (mock, handler) = watching_workers().await;
        // Then the watcher was asked for both kinds of worker and the console
        let asked = mock.rdp().unwrap().requests();
        let watched = |kind: &str| {
            asked
                .iter()
                .any(|r| r.request_type == "watchTargets" && r.params["targetType"] == kind)
        };
        assert!(watched("worker") && watched("service_worker"), "{asked:?}");
        let resources = asked.iter().any(|r| {
            r.request_type == "watchResources"
                && r.params["resourceTypes"]
                    .as_array()
                    .is_some_and(|types| types.contains(&json!("console-message")))
        });
        assert!(resources, "{asked:?}");
        ts::stop(&handler).await;
    }

    /// #213: a watched tab lists its workers' console from their own
    /// targets: the service worker's marked as its, each message once
    /// though an announcement sends it again, and none of the page's
    /// target's copies (BiDi has the page's console).
    #[tokio::test]
    async fn workers_console_is_read_from_their_targets() {
        use bidi_browser_lite::test_support::fixtures::{
            RDP_SERVICE_WORKER_RESOURCES_CONSOLE_MESSAGE, RDP_WORKER_RESOURCES_CONSOLE_MESSAGE,
        };
        // Given a watched Firefox tab running a worker and a service worker
        let (mock, handler) = watching_workers().await;
        let rdp = mock.rdp().unwrap();
        let worker = rdp.add_worker("http://127.0.0.1:38241/dw/worker.js");
        let service = rdp.add_service_worker("http://127.0.0.1:36631/sw/sw.js");
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        // When each logs, the worker's messages sent twice, and the page's
        // target sends its copy of a page message
        let dedicated = fixture_resources(RDP_WORKER_RESOURCES_CONSOLE_MESSAGE);
        rdp.emit_target_resources(&worker, "console-message", dedicated.clone());
        rdp.emit_target_resources(&worker, "console-message", dedicated);
        let sw = fixture_resources(RDP_SERVICE_WORKER_RESOURCES_CONSOLE_MESSAGE);
        rdp.emit_target_resources(&service, "console-message", sw);
        let page = json!({"level": "log", "arguments": ["page copy"], "timeStamp": 1.0});
        rdp.emit_resources("console-message", vec![page]);
        // Then each worker message is listed once, the service worker's
        // marked, the page's copy left out
        let reply =
            until_contains(&handler, "get_console_logs", json!({}), "sw console error").await;
        let count = |text: &str| reply.lines().filter(|l| l.contains(text)).count();
        assert_eq!(count("dw warn {a: 1}"), 1, "{reply}");
        let error = "[error] dw error @ http://127.0.0.1:38241/dw/worker.js:5";
        assert_eq!(count(error), 1, "{reply}");
        assert_eq!(count("sw.js:7 (service worker)"), 1, "{reply}");
        assert_eq!(count("page copy"), 0, "{reply}");
        ts::stop(&handler).await;
    }

    /// BKD-06: Tab ids are MCP-level and map to native ids.
    #[tokio::test]
    async fn tab_ids_map_to_native_ids() {
        // Given a Firefox instance over the mock (tab-1 is its first context)
        let mock = MockFirefox::start(false).await.unwrap();
        let handler = ts::handler(&mock);
        // When open_tab creates a page
        let opened = ts::json_of(
            &open_tab(call("open_tab", json!({})), &handler)
                .await
                .unwrap(),
        );
        // Then the reply has an MCP tab id and the native context id
        assert_eq!(opened["tab_id"], "tab-2");
        let context = opened["target_id"].as_str().unwrap().to_string();
        // And a later call with that tab id reaches the native context
        let args = json!({"tab_id": "tab-2", "url": "http://127.0.0.1:8/"});
        navigate(call("navigate", args), &handler).await.unwrap();
        let sent = mock.bidi().commands_named("browsingContext.navigate");
        assert_eq!(sent.last().unwrap().params["context"], context.as_str());
        ts::stop(&handler).await;
    }

    /// The contexts `browsingContext.activate` was sent for, in order.
    fn activated(mock: &MockFirefox) -> Vec<String> {
        mock.bidi()
            .commands_named("browsingContext.activate")
            .iter()
            .filter_map(|c| c.params["context"].as_str().map(str::to_string))
            .collect()
    }

    /// The native context of tab `id`.
    async fn context_of(handler: &McpHandler, id: &str) -> String {
        let session = handler.firefox(None).await.unwrap();
        let (_, tab) = session.tab(Some(id)).await.unwrap();
        tab.tab.context_id().to_string()
    }

    /// ISSUE-68 (Firefox): open_tab makes the new tab the active one, in
    /// front, as the browser shows it.
    #[tokio::test]
    async fn opened_tab_becomes_active_in_front() {
        // Given a Firefox instance with tab-1
        let mock = MockFirefox::start(false).await.unwrap();
        let handler = ts::handler(&mock);
        // When open_tab creates a page
        let reply = open_tab(call("open_tab", json!({})), &handler).await;
        let opened = ts::json_of(&reply.unwrap());
        // Then it is the active tab and in front
        let session = handler.firefox(None).await.unwrap();
        assert_eq!(read(&session.tabs).active.as_deref(), Some("tab-2"));
        let context = opened["target_id"].as_str().unwrap().to_string();
        assert_eq!(activated(&mock).last(), Some(&context));
        ts::stop(&handler).await;
    }

    /// ISSUE-68 (Firefox): closing the active tab brings the next active
    /// one to the front, so its page is not left hidden.
    #[tokio::test]
    async fn closing_the_active_tab_fronts_the_next_one() {
        // Given tab-1 and the active tab-2
        let mock = MockFirefox::start(false).await.unwrap();
        let handler = ts::handler(&mock);
        open_tab(call("open_tab", json!({})), &handler)
            .await
            .unwrap();
        let args = json!({"tab_id": "tab-2"});
        switch_tab(call("switch_tab", args.clone()), &handler)
            .await
            .unwrap();
        // When the active tab is closed
        close_tab(call("close_tab", args), &handler).await.unwrap();
        // Then tab-1 is active and in front
        let first = context_of(&handler, "tab-1").await;
        let session = handler.firefox(None).await.unwrap();
        assert_eq!(read(&session.tabs).active.as_deref(), Some("tab-1"));
        assert_eq!(activated(&mock).last(), Some(&first));
        ts::stop(&handler).await;
    }

    /// ISSUE-69 (Firefox): close_tab without tab_id closes the active tab,
    /// and the next active one is the most recently active (tab-2, not the
    /// highest id), as on Chrome; list_tabs lists them by number.
    #[tokio::test]
    async fn close_tab_defaults_to_the_active_tab() {
        // Given tab-1..tab-3, used in the order 1, 2, 3, 2
        let mock = MockFirefox::start(false).await.unwrap();
        let handler = ts::handler(&mock);
        for _ in 0..2 {
            open_tab(call("open_tab", json!({})), &handler)
                .await
                .unwrap();
        }
        let to = |id: &str| call("switch_tab", json!({"tab_id": id}));
        switch_tab(to("tab-2"), &handler).await.unwrap();
        // When close_tab runs without tab_id
        let reply = close_tab(call("close_tab", json!({})), &handler).await;
        // Then tab-2 is closed and tab-3, used before it, is active
        let body = ts::json_of(&reply.unwrap());
        assert_eq!(body["closed_tab_id"], "tab-2");
        assert_eq!(body["active_tab_id"], "tab-3");
        let listed = ts::json_of(
            &list_tabs(call("list_tabs", json!({})), &handler)
                .await
                .unwrap(),
        );
        let ids: Vec<&str> = listed["tabs"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["tab_id"].as_str())
            .collect();
        assert_eq!(ids, ["tab-1", "tab-3"]);
        ts::stop(&handler).await;
    }

    /// #375 (Firefox): `list_tabs` answers the URL Firefox gives for the
    /// tab, not the one its last event did: Firefox announces no event for a
    /// move back from a `#fragment` to the page without one.
    #[tokio::test]
    async fn list_tabs_asks_firefox_for_the_urls() {
        // Given a tab whose last event took it to /page#frag
        let mock = MockFirefox::start(false).await.unwrap();
        let handler = ts::handler(&mock);
        let session = handler.firefox(None).await.unwrap();
        session.browser().await.unwrap();
        let page = "http://127.0.0.1:8/page";
        let hash = format!("{page}#frag");
        write(&session.tabs).tabs.get_mut("tab-1").unwrap().url = hash.clone();
        // When it is back at /page, and its tabs are listed
        let url = Arc::new(std::sync::RwLock::new(page.to_string()));
        let now = url.clone();
        mock.bidi().respond_with("browsingContext.getTree", move |_| {
            json!({"contexts": [{"context": "ctx-0", "url": *read(&now), "children": null}]})
        });
        let listed = async || {
            let reply = list_tabs(call("list_tabs", json!({})), &handler).await;
            ts::json_of(&reply.unwrap())["tabs"][0]["url"].clone()
        };
        // Then the list has the URL it is at
        assert_eq!(listed().await, page);
        // And what reads one tab's URL gets that one too
        let (_, tab) = session.tab(None).await.unwrap();
        assert_eq!(session.url_now(&tab).await, page);
        // And a context Firefox does not list keeps its last known URL
        mock.bidi()
            .respond_with("browsingContext.getTree", |_| json!({"contexts": []}));
        assert_eq!(listed().await, hash.as_str());
        ts::stop(&handler).await;
    }

    /// ISSUE-68 (Firefox): when the page or the user closes the active tab,
    /// the next active one is brought to the front.
    #[tokio::test]
    async fn a_tab_closed_by_the_page_fronts_the_next_one() {
        // Given tab-1 and the active tab-2
        let mock = MockFirefox::start(false).await.unwrap();
        let handler = ts::handler(&mock);
        open_tab(call("open_tab", json!({})), &handler)
            .await
            .unwrap();
        let (first, second) = (
            context_of(&handler, "tab-1").await,
            context_of(&handler, "tab-2").await,
        );
        // When Firefox reports tab-2's context destroyed
        mock.bidi().emit(
            "browsingContext.contextDestroyed",
            json!({"context": second, "url": "about:blank", "children": [], "userContext": "default"}),
        );
        // Then tab-1 is brought to the front
        for _ in 0..100 {
            if activated(&mock).last() == Some(&first) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(activated(&mock).last(), Some(&first));
        ts::stop(&handler).await;
    }

    /// BID-10: Lost events are reported, not hidden.
    #[test]
    fn lagged_events_are_reported() {
        let session = FirefoxSession::new(Default::default());
        session
            .lagged
            .store(7, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(
            session.lag_note().as_deref(),
            Some("7 browser events were lost (the server fell behind)")
        );
        assert_eq!(session.lag_note(), None, "reported once");
    }
}
