use super::documents::Documents;
use super::frame_moves;
use crate::backend::BackendError;
use crate::handler::NetworkState;
use crate::handler::cdp_domains::cdp_target::CdpTarget;
use crate::handler::frame_moves::{FrameEvents, FrameMoves};
use crate::handler::interruption::Interruption;
use crate::handler::navigation::{
    DOWNLOAD, LOAD_TIMEOUT, NavigationOutcome, document_response, load_before, told_status,
};
use crate::handler::{BrowserSession, McpHandler, is_local_address};
use rust_mcp_sdk::{
    macros,
    schema::{CallToolError, CallToolRequestParams, CallToolResult},
};
use serde_json::{Value, json};
use tokio::sync::Mutex;

#[macros::mcp_tool(
    name = "navigate",
    description = "Loads a URL in the tab, or goes back or forward in its history, and waits for the load (at most 30 s). Returns the final URL and the HTTP status. A network error, a download or a page behind HTTP authentication fails saying so (log in with http://user:password@host/path). Note: copy_cookies imports the user's real Chrome cookies: ask the user first. On a running instance it relaunches it, closing its tabs: the call first fails listing them, then re-issue it with confirm_restart: true."
)]
#[derive(Debug, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema)]
pub struct NavigateTool {
    /// Default: 'default'.
    pub instance_id: Option<String>,
    /// Default: the active tab.
    pub tab_id: Option<String>,
    /// Absolute URL (http, https or file).
    pub url: Option<String>,
    /// 'back' or 'forward' in the tab's history, instead of a 'url'.
    pub history: Option<HistoryStep>,
    /// JavaScript to run before the scripts of each page the tab loads, from this one on, until replaced ('' removes it).
    pub init_script: Option<String>,
    /// Import the user's Chrome cookies (needs --allow-cookie-import; Chrome only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_cookies: Option<bool>,
    /// Chrome profile to import from (e.g. 'Profile 1'). Default: the last used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_profile: Option<String>,
    /// Allow relaunching a running instance to import cookies (closes its tabs). Default: false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm_restart: Option<bool>,
}

/// A move in the tab's history: one entry back or forward.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema,
)]
pub enum HistoryStep {
    /// The previous entry.
    #[serde(rename = "back")]
    Back,
    /// The next entry.
    #[serde(rename = "forward")]
    Forward,
}

impl HistoryStep {
    /// The history offset: -1 back, 1 forward.
    pub(crate) fn delta(self) -> i64 {
        match self {
            Self::Back => -1,
            Self::Forward => 1,
        }
    }

    /// The reply's opening words, before the URL arrived at.
    pub(crate) fn went(self) -> &'static str {
        match self {
            Self::Back => "Went back to",
            Self::Forward => "Went forward to",
        }
    }

    /// The error when there is no entry that way.
    pub(crate) fn missing(self) -> String {
        let page = match self {
            Self::Back => "previous",
            Self::Forward => "next",
        };
        format!("There is no {page} page in the tab's history; nothing moved.")
    }
}

/// Where a `navigate` call goes.
pub(crate) enum Destination<'a> {
    /// A URL to load.
    Url(&'a str),
    /// One entry back or forward in the tab's history.
    History(HistoryStep),
}

impl NavigateTool {
    /// The URL or the history move this call asks for (exactly one).
    pub(crate) fn destination(&self) -> Result<Destination<'_>, CallToolError> {
        match (self.url.as_deref(), self.history) {
            (Some(url), None) => crate::handler::navigation::checked_url(url)
                .map(|()| Destination::Url(url))
                .map_err(CallToolError::from_message),
            (None, Some(step)) => Ok(Destination::History(step)),
            _ => Err(CallToolError::from_message(
                "Pass either 'url' or 'history' ('back' or 'forward'), not both.",
            )),
        }
    }

    pub async fn handle(
        params: CallToolRequestParams,
        handler: &McpHandler,
    ) -> Result<CallToolResult, CallToolError> {
        let args: NavigateTool = crate::handler::parse_args(params)?;
        let destination = args.destination()?;
        let session = handler.session(args.instance_id.clone()).await?;

        if let Destination::Url(url) = destination
            && handler.flags.local
            && !is_local_address(url)
        {
            return Err(CallToolError::from_message(format!(
                "Navigation to '{url}' is blocked. This MCP server is running with the 'local' argument, which restricts navigation to local addresses only (localhost, 127.0.0.1, 192.168.x.x, or *.local). To allow navigation to external addresses, restart the MCP server without the 'local' argument."
            )));
        }
        if args.copy_cookies == Some(true) {
            args.import_cookies(handler, &session).await?;
        }
        let target = session.target_to_load(args.tab_id.clone()).await?;
        let script = args.init_script.as_deref();
        // A move past the end stops nothing, and sets no script.
        if let (Some(_), Destination::History(step)) = (script, &destination) {
            entry_of(&target, *step).await?;
        }
        super::init_script::set(&session, args.tab_id.as_ref(), &target, script).await?;
        let network = session.network_state(args.tab_id.clone())?;
        let navigation = async {
            match &destination {
                Destination::Url(url) => load_and_wait(&target, &network, url).await,
                Destination::History(step) => traverse_and_wait(&target, &network, *step).await,
            }
        };
        let call = ("navigate", handler.flags.local);
        let outcome = unless_stopped(&target, call, Box::pin(navigation)).await?;
        let state = session.init_script_state(args.tab_id.clone())?;
        let outcome = outcome.noting(state.lock().await.note(script));
        let tab_id = session.tab_id_of(args.tab_id.as_deref());
        let went = match destination {
            Destination::Url(_) => "Navigated to",
            Destination::History(step) => step.went(),
        };
        Ok(outcome.reply(&format!("{went} {}.", outcome.url), tab_id.as_deref()))
    }

    /// Seeds the instance's profile with the user's cookies: on the next
    /// launch if it is not running, else by relaunching it (only after the
    /// user confirmed, because every tab is closed).
    async fn import_cookies(
        &self,
        handler: &McpHandler,
        session: &std::sync::Arc<BrowserSession>,
    ) -> Result<(), CallToolError> {
        use crate::handler::chrome_instance::cookie_seed::{
            RealEnvProvider, RealFsProbe, resolve_source, seed_cookies,
        };
        if !handler.flags.allow_cookie_import {
            return Err(CallToolError::from_message(
                "Cookie import is disabled. Restart the MCP server with the '--allow-cookie-import' argument to enable it.",
            ));
        }
        if handler.base_params.browser.user_profile {
            return Err(CallToolError::from_message(
                "Cookie import is redundant when running in --user-profile mode, as the user's real profile is already in use.",
            ));
        }
        let source = resolve_source(
            self.source_profile.as_deref(),
            &RealEnvProvider,
            &RealFsProbe,
        )
        .map_err(CallToolError::from_message)?;
        let is_running = session.chrome_manager.lock().await.is_running().await;
        if is_running && self.confirm_restart != Some(true) {
            let instance_id = self.instance_id.as_deref().unwrap_or("default");
            let warning = restart_warning(instance_id, session).await;
            return Err(CallToolError::from_message(warning));
        }
        let report = seed_cookies(&source, &RealEnvProvider, &RealFsProbe)
            .map_err(CallToolError::from_message)?;
        if is_running {
            crate::handler::chrome_instance::seeded_relaunch::relaunch_seeded(session, report)
                .await
                .map_err(CallToolError::from_message)
        } else {
            session
                .chrome_manager
                .lock()
                .await
                .set_seed_profile(Some(report));
            Ok(())
        }
    }
}

/// What `navigation` ends with, one of `target` that the tool `call` waits
/// for. A page paused in the debugger (or showing a dialog) while it loads
/// never fires `load`: the call ends saying so, as on Firefox ([`interrupted`];
/// #429: `open_tab` waited 30 s, and answered as if the page had opened). With
/// `local` (the server runs with `--local`), one that ends on an address that
/// is not local fails ([`stay_local`]): a redirect may have taken the tab
/// there, or a history entry be one a redirect left. `navigation` is boxed:
/// each function it goes through would hold it, and the tools that load a page
/// outgrew a thread's stack.
pub(crate) async fn unless_stopped(
    target: &CdpTarget,
    (call, local): (&str, bool),
    navigation: std::pin::Pin<Box<impl Future<Output = Result<NavigationOutcome, CallToolError>>>>,
) -> Result<NavigationOutcome, CallToolError> {
    // Bound first: the call's error is not Send, so it must not live across
    // the await of `interrupted`.
    let raced = match target.race_interruptions(call, navigation).await {
        Ok(navigated) => Ok(navigated?),
        Err(stopped) => Err(stopped),
    };
    let outcome = match raced {
        Ok(outcome) => outcome,
        Err(stopped) => return Err(interrupted(target, local, &stopped, call).await),
    };
    // Checked once the race is over: a dialog the page opens while the tab is
    // sent back to about:blank must not end the call before that is done.
    stay_local(target, local, &outcome.url).await?;
    Ok(outcome)
}

/// With `local` (the server runs with `--local`), fails when the tab ended
/// on `landed`, an address that is not local, after sending it back to
/// about:blank ([`crate::handler::navigation::LEFT_LOCAL`], [`blank`]).
pub(crate) async fn stay_local(
    target: &CdpTarget,
    local: bool,
    landed: &str,
) -> Result<(), CallToolError> {
    if !crate::handler::navigation::left_local(local, landed) {
        return Ok(());
    }
    let blanked = blank(target).await;
    Err(crate::handler::navigation::left_local_error(landed, blanked).into())
}

/// The error of `call` (a navigation, a reload), which `stopped` left
/// unfinished. With `local`, a dialog a page that is not local opened while
/// loading (a redirect's target), or a debugger pause it hit, does not keep
/// it: the tab is sent back to about:blank, as when it loads
/// ([`stay_local`]), and the error is the `--local` one, never the dialog's
/// text or the pause, so no later tool reads the page (#117:
/// `handle_dialog` let it finish loading; #124: `resume` did). A
/// `beforeunload` is the dialog of the page being left: the tab is still on
/// it, though Chrome's history already gives the entry it goes to, and
/// accepting it checks where the tab ends (#360).
pub(crate) async fn interrupted(
    target: &CdpTarget,
    local: bool,
    stopped: &Interruption,
    call: &str,
) -> CallToolError {
    let blocked = match stopped {
        Interruption::Dialog(dialog) => dialog.kind != "beforeunload",
        other => matches!(other, Interruption::Paused(_)),
    };
    if local
        && blocked
        && let Some(landed) = committed_url(target).await
        && let Err(error) = stay_local(target, local, &landed).await
    {
        return error;
    }
    CallToolError::from_message(stopped.during(call))
}

/// How long [`blank`] waits for about:blank to load (it loads nothing).
const BLANK_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// How many times [`blank`] tries: a page can open another dialog, or
/// pause again, between the closing of one and the navigation.
const BLANK_TRIES: usize = 3;

/// Sends the tab of `target` to about:blank; whether it got there. Each
/// try first closes what blocks the page ([`unblock`]): an open dialog
/// made the navigation fail, and a pause would hold it. A dialog or a pause
/// the page starts during a try (a burst of alerts, a second `debugger;`)
/// ends that try, and the next one closes it (#123: one failed blanking
/// left the remote page readable).
pub(crate) async fn blank(target: &CdpTarget) -> bool {
    // It closes what blocks the page itself, then navigates at once: the
    // tab's state may still hold the dialog it dismissed.
    let target = &target.unguarded();
    for _ in 0..BLANK_TRIES {
        unblock(target).await;
        if let Ok(Some(blanked)) = target
            .race_interruptions("navigate", load_blank(target))
            .await
        {
            return blanked;
        }
    }
    false
}

/// Closes what may block the page of `target`, whose content no tool may
/// read: dismisses an open dialog, and resumes a pause, ending the script
/// that paused (`terminateOnResume`), on the tab or the frame it is in.
/// Both are sent whatever the tab's state says (its listeners may not have
/// seen the dialog or the pause yet); Chrome refuses the ones with nothing
/// to close, which is fine.
async fn unblock(target: &CdpTarget) {
    let dismiss = json!({"accept": false});
    let _ = target
        .send_raw_command("Page.handleJavaScriptDialog", dismiss)
        .await;
    let resume = json!({"terminateOnResume": true});
    let paused = target.paused_target().await;
    let _ = paused.send_raw_command("Debugger.resume", resume).await;
}

/// Navigates `target` to about:blank and waits (at most [`BLANK_WAIT`])
/// for it to load: Chrome answers `Page.navigate` before that, and a tool
/// called right after met "Not attached to an active page". Whether Chrome
/// took the navigation; `None` when a dialog or a pause of the page
/// interrupted the command.
async fn load_blank(target: &CdpTarget) -> Option<bool> {
    let mut documents = Documents::of(target);
    let blank = json!({"url": "about:blank"});
    let result = match target.send_raw_command("Page.navigate", blank).await {
        Ok(reply) => reply.result,
        Err(error) if crate::handler::dialogs::interrupted(&error) => return None,
        Err(_) => return Some(false),
    };
    // Chrome reports a failed navigation as `errorText` in a success.
    let blanked = result
        .as_ref()
        .is_some_and(|r| r.get("errorText").is_none());
    if let Some(loader) = result.as_ref().and_then(|r| r["loaderId"].as_str()) {
        documents.awaiting(loader);
        let deadline = tokio::time::Instant::now() + BLANK_WAIT;
        documents.finished(deadline).await;
    }
    Some(blanked)
}

/// `Page.navigate` to `url`, the tab's Network domain enabled first: a
/// fresh tab is registered, and so navigated, while its domains are still
/// being enabled (#133: the first page's requests went unseen). Chrome
/// answers a session's commands in order: once this (idempotent)
/// `Network.enable` replies, the page's requests are recorded. A page that
/// crashed has it from before, and answers nothing until the next one
/// loads: waiting for it took the command timeout.
async fn send_navigation(
    target: &CdpTarget,
    url: &str,
) -> cdp_browser_lite::CdpResult<cdp_browser_lite::WsResponse> {
    if !target.is_crashed().await {
        let _ = target.send_raw_command("Network.enable", json!({})).await;
    }
    target
        .send_raw_command("Page.navigate", json!({"url": url}))
        .await
}

/// Navigates `target` and waits (at most [`LOAD_TIMEOUT`]) for the document
/// the tab ends on to load ([`Documents`]). Chrome answers `Page.navigate`
/// as soon as the navigation starts and reports a network error only as
/// `errorText` inside a successful reply: that becomes a tool error here
/// ([`check_error`]). `network` is the tab's request log, where the
/// document's HTTP status is.
pub(crate) async fn load_and_wait(
    target: &CdpTarget,
    network: &Mutex<NetworkState>,
    url: &str,
) -> Result<NavigationOutcome, CallToolError> {
    // The page is left anyway, and asked for things first.
    target.stay().await;
    // Subscribed first: `load` can fire before the reply is read.
    let mut documents = Documents::of(target);
    let deadline = tokio::time::Instant::now() + LOAD_TIMEOUT;
    let browser = match send_navigation(target, url).await {
        Ok(reply) => reply.result.unwrap_or_else(|| json!({})),
        // Chrome answers once the response headers arrive: a slow server
        // outlasts the command timeout while the navigation goes on.
        Err(cdp_browser_lite::CdpError::Timeout { .. }) => {
            let loaded = documents.finished(deadline).await;
            let outcome = documents.outcome(target, (url, json!({})), loaded);
            return with_status(target, outcome.await, network).await;
        }
        Err(e) => return Err(refused(e)),
    };
    shown_failure(&mut documents.events, &browser, network, url).await?;
    let loaded = match browser["loaderId"].as_str() {
        Some(loader) => {
            documents.awaiting(loader);
            documents.finished(deadline).await
        }
        // Same-document navigations (fragment, history) have no loader and
        // fire no `load`. The tab's history may hold the previous URL still
        // (ISSUE-70): the page itself tells, once it has moved.
        None => {
            moved_within_document(&mut documents.events, browser["frameId"].as_str()).await;
            true
        }
    };
    let outcome = documents.outcome(target, (url, browser), loaded).await;
    with_status(target, outcome, network).await
}

/// How long a same-document navigation waits for Chrome's
/// `navigatedWithinDocument` (it comes with or right after the reply).
const WITHIN_DOCUMENT_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

/// Waits (at most [`WITHIN_DOCUMENT_WAIT`]) for `frame` (the page's frame,
/// from the `Page.navigate` reply; any frame when unknown) to move within
/// its document (`Page.navigatedWithinDocument`).
async fn moved_within_document(events: &mut cdp_browser_lite::EventFilter, frame: Option<&str>) {
    let deadline = tokio::time::Instant::now() + WITHIN_DOCUMENT_WAIT;
    load_before(events, deadline, |event| {
        event.as_ref().is_ok_and(|e| {
            e.method.as_deref() == Some("Page.navigatedWithinDocument")
                && frame.is_none_or(|f| e.params.as_ref().is_some_and(|p| p["frameId"] == f))
        })
    })
    .await;
}

/// Moves `target` one entry `step` in its history and waits (at most
/// [`LOAD_TIMEOUT`]) for the entry's document to be committed, then for the
/// one the tab ends on to load, as a URL's ([`Documents::finished`]). An
/// entry of the same document (`pushState`, a fragment) commits none: it is
/// asked whether it has loaded, and so is the page an entry a frame added
/// leaves as it is, once the frame has loaded its own ([`frame_moves`]).
async fn traverse_and_wait(
    target: &CdpTarget,
    network: &Mutex<NetworkState>,
    step: HistoryStep,
) -> Result<NavigationOutcome, CallToolError> {
    let (history, entry) = entry_of(target, step).await?;
    // The page is left anyway, and asked for things first.
    target.stay().await;
    // Subscribed first: what the move does can come before its reply is read.
    let mut documents = Documents::of(target);
    let mut frames = frame_moves::of(target).await;
    let deadline = tokio::time::Instant::now() + LOAD_TIMEOUT;
    let move_to = json!({"entryId": entry["id"]});
    let moving = once_active(target, "Page.navigateToHistoryEntry", move_to);
    frames.during(moving).await.map_err(refused)?;
    let moved = moved(target, &history, (&mut documents, &mut frames), deadline).await?;
    let (loaded, note) = match moved {
        true => arrived(target, (&mut documents, &mut frames), deadline).await?,
        false => (false, None),
    };
    let requested = entry["url"].as_str().unwrap_or_default();
    let outcome = documents.outcome(target, (requested, json!({})), loaded);
    let mut outcome = outcome.await.noting(note);
    if !moved {
        let renamed = documents.renamed();
        outcome.url = renamed.unwrap_or_else(|| still_at(&history, outcome.url));
    }
    with_status(target, outcome, network).await
}

/// Waits, until `deadline`, for what a history move of `target` took to load:
/// the page the tab shows since, or the one it was at, and its frames.
/// Whether the page has, and the note of a frame that has not.
async fn arrived(
    target: &CdpTarget,
    (documents, frames): (&mut Documents, &mut FrameMoves<impl FrameEvents>),
    deadline: tokio::time::Instant,
) -> Result<(bool, Option<String>), BackendError> {
    if documents.shows_another() {
        return Ok((documents.finished(deadline).await, None));
    }
    let loaded = document_loaded(target, deadline).await;
    let note = match frames.settled(deadline, by_its_events).await {
        // The page moved: one the back-forward cache kept stops before it is
        // shown, and may have given itself another URL by then.
        Err(_) if !of_frames_only(target, frames) => None,
        settled => settled?,
    };
    Ok((loaded, note))
}

/// Whether a history move of `target` took `frames` of the page alone, which
/// stays: a Chrome that tells of none is taken to move the page.
fn of_frames_only(target: &CdpTarget, frames: &FrameMoves<impl FrameEvents>) -> bool {
    let page = target.tab_target_id();
    frames.any() && !page.is_some_and(|page| frames.went(page))
}

/// The URL a tab is at while its server does not answer a history move, by
/// its history `before` it (its page may have given itself another since):
/// Chrome's gives by then the entry the tab waits for, `awaited`.
fn still_at(before: &Value, awaited: String) -> String {
    let there = current_entry(before)["url"].as_str();
    there.map_or(awaited, str::to_string)
}

/// The tool error of a command Chrome refused.
fn refused(error: cdp_browser_lite::CdpError) -> CallToolError {
    CallToolError::from_message(crate::handler::cdp_failure("CDP Error", &error))
}

/// The history of the tab of `target`, and its entry one `step` away, or why
/// there is none.
async fn entry_of(target: &CdpTarget, step: HistoryStep) -> Result<(Value, Value), CallToolError> {
    let history = once_active(target, "Page.getNavigationHistory", json!({})).await;
    let history = history.map_err(refused)?.result.unwrap_or_default();
    let entry = entry_at(&history, step)?.clone();
    Ok((history, entry))
}

/// The entry of `history` one `step` away, or why there is none.
fn entry_at(history: &Value, step: HistoryStep) -> Result<&Value, CallToolError> {
    let index = history["currentIndex"].as_i64().unwrap_or_default() + step.delta();
    usize::try_from(index)
        .ok()
        .filter(|&index| !is_creation_page(history, index))
        .and_then(|index| history["entries"].get(index))
        .ok_or_else(|| CallToolError::from_message(step.missing()))
}

/// Waits, until `deadline`, for a history move that Chrome answered to move
/// the page of `target`, to another document or within its own; `false` when
/// it did not. There is nothing to wait for when it takes frames of the page
/// only ([`of_frames_only`]). Fails when nothing moves; `before` is the tab's
/// history before the move.
async fn moved(
    target: &CdpTarget,
    before: &Value,
    (documents, frames): (&mut Documents, &mut FrameMoves<impl FrameEvents>),
    deadline: tokio::time::Instant,
) -> Result<bool, BackendError> {
    if of_frames_only(target, frames) {
        return Ok(true);
    }
    tokio::select! {
        biased;
        moved = documents.moved(deadline) => Ok(moved),
        stayed = stays(target, before, frames.settled(deadline, by_its_events)) => Err(stayed),
    }
}

/// How a frame is known to have loaded: Chrome tells it, none is asked.
async fn by_its_events(_frame: String) {
    std::future::pending().await
}

/// The failure of a move of the page of `target`, once `settled` says that it
/// stopped with no other shown and the tab is at the entry it was in `before`,
/// its history then: a page the back-forward cache kept stops a moment before
/// it is shown. Never ends otherwise.
async fn stays(
    target: &CdpTarget,
    before: &Value,
    settled: impl Future<Output = Result<Option<String>, BackendError>>,
) -> BackendError {
    if let Err(stayed) = settled.await
        && let Some(now) = history_of(target).await
        && current_entry(&now)["id"] == current_entry(before)["id"]
    {
        return stayed;
    }
    std::future::pending().await
}

/// What Chrome answers a reload or a command on the tab's history while the
/// tab commits a document: the error page of a navigation that failed
/// commits a few milliseconds after `Page.navigate` answered (#294, #302;
/// measured on Chrome 158), and the page another goes on to at any time.
const NOT_ACTIVE: &str = "Not attached to an active page";

/// How long a command waits for Chrome to take it ([`NOT_ACTIVE`]), and how
/// often it is sent again.
const ACTIVE_WAIT: std::time::Duration = std::time::Duration::from_secs(1);
const ACTIVE_POLL: std::time::Duration = std::time::Duration::from_millis(10);

/// Sends `method` to `target`, again while Chrome refuses it as
/// [`NOT_ACTIVE`], for at most [`ACTIVE_WAIT`]: what it refuses did nothing.
/// A history move went through the page's own `history.go` before (#294),
/// which went to the page the tab was created with (#302).
pub(super) async fn once_active(
    target: &CdpTarget,
    method: &str,
    params: Value,
) -> cdp_browser_lite::CdpResult<cdp_browser_lite::WsResponse> {
    let deadline = tokio::time::Instant::now() + ACTIVE_WAIT;
    loop {
        match target.send_raw_command(method, params.clone()).await {
            Err(e)
                if e.to_string().contains(NOT_ACTIVE) && tokio::time::Instant::now() < deadline =>
            {
                tokio::time::sleep(ACTIVE_POLL).await;
            }
            answer => return answer,
        }
    }
}

/// How long a navigation that failed waits for Chrome's error page to stop
/// loading: it commits after `Page.navigate` answered (in 15 ms, measured
/// on Chrome 158), and a call made before then met a tab whose history
/// Chrome refused to read (#302).
const ERROR_PAGE_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

/// [`check_error`] of the `Page.navigate` reply `browser`, a failure
/// answered once its error page is shown ([`error_page_shown`]).
async fn shown_failure(
    events: &mut cdp_browser_lite::EventFilter,
    browser: &Value,
    network: &Mutex<NetworkState>,
    url: &str,
) -> Result<(), CallToolError> {
    let Err(failure) = check_error(browser, network, url).await else {
        return Ok(());
    };
    error_page_shown(events, browser).await;
    Err(failure.into())
}

/// Waits (at most [`ERROR_PAGE_WAIT`]) for the top frame of the failed
/// navigation `browser` (a `Page.navigate` reply) to stop loading, on
/// `events` subscribed before it was sent. A download, or a navigation
/// Chrome aborted (`net::ERR_ABORTED`), shows no error page.
async fn error_page_shown(events: &mut cdp_browser_lite::EventFilter, browser: &Value) {
    let aborted = browser["errorText"] == "net::ERR_ABORTED" || browser["isDownload"] == true;
    let Some(frame) = browser["frameId"].as_str().filter(|_| !aborted) else {
        return;
    };
    let deadline = tokio::time::Instant::now() + ERROR_PAGE_WAIT;
    load_before(events, deadline, |event| {
        event.as_ref().is_ok_and(|e| {
            e.method.as_deref() == Some("Page.frameStoppedLoading")
                && e.params.as_ref().is_some_and(|p| p["frameId"] == frame)
        })
    })
    .await;
}

/// Whether entry `index` of `history` (`Page.getNavigationHistory`) is the
/// page the tab was created with: its first entry, on about:blank or, for
/// the tab Chrome starts with, its new-tab page (#119). It is not a page of
/// the tab's history (#116): Firefox replaces it on the first navigation,
/// and open_tab drops it when it can (#112), but not once the page pushed
/// entries of its own while loading.
pub(crate) fn is_creation_page(history: &Value, index: usize) -> bool {
    let url = history["entries"][0]["url"].as_str().unwrap_or_default();
    index == 0 && (url == "about:blank" || NEW_TAB_PAGES.iter().any(|p| url.starts_with(p)))
}

/// The new-tab pages Chrome opens a tab on (its first window's tab); none
/// is a URL `navigate` loads.
const NEW_TAB_PAGES: [&str; 4] = [
    "chrome://new-tab-page/",
    "chrome://newtab/",
    "chrome://new-tab-page-third-party/",
    "chrome-search://local-ntp/",
];

/// Whether the tab's document finished loading before `deadline`.
async fn document_loaded(target: &CdpTarget, deadline: tokio::time::Instant) -> bool {
    let read = async || {
        let loaded = crate::handler::snippet_value(target, crate::util::js::LOADED);
        loaded.await.ok()
    };
    crate::handler::page_wait::holds_before(deadline, read).await
}

/// Fails on the `errorText` of a `Page.navigate` reply, saying so for a
/// download. An error status with an empty body
/// (`ERR_HTTP_RESPONSE_CODE_FAILURE`, Chrome then shows its own page) is
/// not a failure when the response is logged: the server answered, and the
/// reply carries its status, as on Firefox.
async fn check_error(
    browser: &Value,
    network: &Mutex<NetworkState>,
    url: &str,
) -> Result<(), BackendError> {
    let text = |key: &str| browser.get(key).and_then(Value::as_str);
    let Some(reason) = text("errorText").filter(|e| !e.is_empty()) else {
        return Ok(());
    };
    if browser.get("isDownload").and_then(Value::as_bool) == Some(true) {
        return Err(navigation_error(DOWNLOAD, url));
    }
    let answered = reason == "net::ERR_HTTP_RESPONSE_CODE_FAILURE"
        && document_response(network, text("loaderId"), url)
            .await
            .is_some();
    if answered {
        return Ok(());
    }
    if reason == "net::ERR_INVALID_AUTH_CREDENTIALS" {
        // The page's 401 or the proxy's 407: Chrome has one error for both.
        let document = document_response(network, text("loaderId"), url).await;
        let reason = crate::handler::navigation::login_required(document.as_ref());
        return Err(navigation_error(&reason, url));
    }
    Err(navigation_error(reason, url))
}

fn navigation_error(reason: &str, url: &str) -> BackendError {
    BackendError::Navigation {
        reason: reason.to_string(),
        url: url.to_string(),
    }
}

fn navigation_failed(reason: &str, url: &str) -> CallToolError {
    navigation_error(reason, url).into()
}

/// `outcome` with its document's HTTP status, read from the tab's request
/// log `network` (a document's request id is its loader id), or told by the
/// page of `target` when the log has no request of it: the back-forward
/// cache keeps a page for longer than the log its navigation. A failure
/// when the document asks for a login ([`asks_login`]), as `navigate`
/// fails on Chrome's
/// `ERR_INVALID_AUTH_CREDENTIALS`: Chrome reloads such a page, or moves
/// back to it, without an error (#295); and when its request failed
/// ([`failed_document`]), as `navigate` fails on Chrome's `errorText`.
pub(crate) async fn with_status(
    target: &CdpTarget,
    outcome: NavigationOutcome,
    network: &Mutex<NetworkState>,
) -> Result<NavigationOutcome, CallToolError> {
    let loader = outcome.document.as_deref();
    let logged = match loader {
        Some(loader) => network.lock().await.document(loader).is_some(),
        None => false,
    };
    let told = match logged {
        true => None,
        false => {
            let asked = crate::handler::snippet_value(target, crate::util::js::DOCUMENT_STATUS);
            // Boxed: every load holds this rare question, and those of
            // `lighthouse_report` outgrew a thread's stack with it.
            Box::pin(told_status(&outcome.url, asked)).await
        }
    };
    let document = match told {
        Some(status) if login_header(status).is_none() => None,
        // Whether it asks for a login is in its headers.
        _ => document_response(network, loader, &outcome.url).await,
    };
    if document.is_none()
        && let Some(error) = failed_document(network, loader).await
    {
        return Err(navigation_failed(&error, &outcome.url));
    }
    if document.as_ref().is_some_and(asks_login) {
        let reason = crate::handler::navigation::login_required(document.as_ref());
        return Err(navigation_failed(&reason, &outcome.url));
    }
    let status = document.and_then(|document| document.response_status);
    Ok(outcome.with_status(status.or(told)))
}

/// The network error of the document request `loader` of the tab's log
/// when it failed without an answer: Chrome reloads a page, or moves to an
/// entry, whose server does not answer without an error of its own, and
/// shows its error page (a move onto a failed navigation said "Went
/// forward", measured on Chrome 158).
async fn failed_document(network: &Mutex<NetworkState>, loader: Option<&str>) -> Option<String> {
    let network = network.lock().await;
    let request = network.document(loader?)?;
    request
        .response_status
        .is_none()
        .then(|| request.error.clone())
        .flatten()
}

/// Whether `document` is a page's 401, or a proxy's 407 (one whose
/// credentials were rejected loads, #387), with a challenge Chrome answers
/// with a login. One with only others (`Bearer`) is a page (#303).
fn asks_login(document: &crate::handler::NetworkRequest) -> bool {
    use crate::handler::navigation::{Reading, login_challenge};
    let header = document.response_status.and_then(login_header);
    header
        .and_then(|header| document.response_header(header))
        .is_some_and(|header| login_challenge(header, Reading::FirstOfEachHeader).is_some())
}

/// The header with the challenges of an answer of `status`, when it may ask
/// for a login.
fn login_header(status: i64) -> Option<&'static str> {
    match status {
        401 => Some("www-authenticate"),
        crate::handler::navigation::PROXY_ASKS => Some("proxy-authenticate"),
        _ => None,
    }
}

/// The URL of the current history entry (the committed document, after
/// redirects), read without running script in the page.
pub(crate) async fn committed_url(target: &CdpTarget) -> Option<String> {
    let history = history_of(target).await?;
    current_entry(&history)["url"].as_str().map(str::to_string)
}

/// The history of the tab of `target` (`Page.getNavigationHistory`), which
/// Chrome's browser process tells whatever the page does.
async fn history_of(target: &CdpTarget) -> Option<Value> {
    let ask = target.send_raw_command("Page.getNavigationHistory", json!({}));
    ask.await.ok()?.result
}

/// The current entry of `history`, `null` when it has none.
fn current_entry(history: &Value) -> &Value {
    let index = history["currentIndex"].as_u64();
    let index = index.and_then(|index| usize::try_from(index).ok());
    &history["entries"][index.unwrap_or(usize::MAX)]
}

/// The message asking the agent to get the user's consent before a seeded
/// relaunch, listing the tabs that would be closed at the pages they show,
/// as `list_tabs` does (#376).
async fn restart_warning(instance_id: &str, session: &BrowserSession) -> String {
    let current = crate::handler::chrome_instance::list_tabs::urls_now(session).await;
    let registry = crate::util::sync::read(&session.tabs);
    let tab_list = registry
        .in_order()
        .into_iter()
        .map(|(id, entry)| {
            let label = entry
                .label
                .as_ref()
                .map(|l| format!(" \"{l}\""))
                .unwrap_or_default();
            let active = if registry.active_tab_id.as_ref() == Some(id) {
                " (active)"
            } else {
                ""
            };
            let url = current.get(entry.tab.target_id()).unwrap_or(&entry.url);
            format!("  - {id}{label}{active}: {url}")
        })
        .collect::<Vec<_>>()
        .join("\n");
    let tab_count = registry.tabs.len();
    let tab_info = if tab_count > 0 {
        format!(
            "its {tab_count} open tab(s), discarding their state (unsaved form input, breakpoints, and captured logs):\n{tab_list}"
        )
    } else {
        "any open tabs".to_string()
    };
    format!(
        "Cookie import requires relaunching instance '{instance_id}' with a seeded profile: a running browser cannot pick up cookies from disk.\n\nThis will CLOSE the instance and {tab_info}\n\nTell the user exactly which tabs will be closed and ask them to confirm. Only if they agree, call navigate again with the same arguments plus `confirm_restart: true`."
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::handler::cdp_domains::tests::spawn_mock_chrome_server;
    use crate::handler::chrome_instance::MockChromeManager;
    use rust_mcp_sdk::schema::CallToolRequestParams;
    use serde_json::json;
    use std::sync::Arc;
    use tokio::sync::Mutex;

    #[tokio::test]
    async fn test_navigate_params_deserialization() {
        let params: Result<CallToolRequestParams, _> = serde_json::from_value(json!({
            "name": "navigate",
            "arguments": {
                "url": "https://example.com"
            }
        }));
        assert!(params.is_ok());
    }

    #[tokio::test]
    async fn test_navigate_tool_deserialization() {
        let tool: Result<NavigateTool, _> = serde_json::from_value(json!({
            "url": "https://example.com"
        }));
        assert!(tool.is_ok());
        assert_eq!(tool.unwrap().url.as_deref(), Some("https://example.com"));
    }

    use crate::handler::cdp_domains::tests::{
        call, committed_url, fire_events_after, inactive_page, landed, mock_handler, reply_text,
        spawn_recording_mock,
    };

    /// #376: the warning before a seeded relaunch lists each tab at the page
    /// it shows, in the order of `list_tabs`: it gave the URL each tab was
    /// opened with, so the user was told that only blank tabs would close.
    #[tokio::test]
    async fn the_relaunch_warning_names_the_pages_the_tabs_show() {
        // Given an instance whose two tabs, opened blank, went to a page each
        let mock = spawn_recording_mock().await;
        let mut handler = mock_handler(mock.http_port);
        let manager = MockChromeManager::new(mock.http_port).with_browser_client();
        let session = Arc::get_mut(&mut handler.default_session).unwrap();
        session.chrome_manager = Arc::new(Mutex::new(manager));
        let session = handler.session(None).await.unwrap();
        for (target, label) in [("T-1", None), ("T-2", Some("cart".to_string()))] {
            let browser = session.browser_client().await.unwrap();
            let tab = browser.attach(target).await.unwrap();
            let new =
                crate::handler::chrome_instance::tab_registry::NewTab::new(label, "about:blank");
            crate::util::sync::write(&session.tabs)
                .register_tab(tab, new, Default::default())
                .unwrap();
        }
        mock.respond_with("Target.getTargets", |_| {
            let page = |id: &str, url: &str| json!({"targetId": id, "type": "page", "title": "", "url": url, "attached": true});
            json!({"targetInfos": [page("T-1", "http://a.test/form"), page("T-2", "http://b.test/cart")]})
        });
        drop(session.get_or_connect().await.unwrap());
        // When the user must be asked before they close
        let warning = restart_warning("default", &session).await;
        // Then each is listed at its page
        assert!(
            warning.contains(
                "  - tab-1 (active): http://a.test/form\n  - tab-2 \"cart\": http://b.test/cart\n"
            ),
            "{warning}"
        );
    }

    use crate::handler::cdp_domains::page::leaving::Leaving;
    use crate::handler::navigation::DOWNLOAD;

    /// The JSON object after the first line of a reply.
    fn body(reply: &CallToolResult) -> Value {
        let text = reply_text(reply);
        serde_json::from_str(&text[text.find('{').unwrap()..]).unwrap()
    }

    /// A tab two entries long whose current entry is `current` (0 or 1);
    /// after `Page.navigateToHistoryEntry` the entry it named is current.
    fn two_entry_history(
        mock: &'static cdp_browser_lite::test_support::mock_devtools::MockDevTools,
        current: u64,
    ) {
        history_of(
            mock,
            current,
            ["http://127.0.0.1:8/one", "http://127.0.0.1:8/two"],
        );
    }

    /// [`two_entry_history`] with the entries' `urls`.
    fn history_of(
        mock: &'static cdp_browser_lite::test_support::mock_devtools::MockDevTools,
        current: u64,
        urls: [&'static str; 2],
    ) {
        entries_of(mock, current, urls);
        let entry = urls[usize::from(current == 0)];
        fire_events_after(mock, "Page.navigateToHistoryEntry", landed("L7", entry));
    }

    /// [`history_of`], a move to an entry telling nothing of its page.
    fn entries_of(
        mock: &'static cdp_browser_lite::test_support::mock_devtools::MockDevTools,
        current: u64,
        urls: [&'static str; 2],
    ) {
        let index = Arc::new(std::sync::atomic::AtomicU64::new(current));
        let read = index.clone();
        mock.respond_with("Page.getNavigationHistory", move |_| {
            let current = read.load(std::sync::atomic::Ordering::SeqCst);
            let entries =
                [(7, urls[0]), (8, urls[1])].map(|(id, url)| json!({"id": id, "url": url}));
            json!({"currentIndex": current, "entries": entries})
        });
        mock.respond_with("Page.navigateToHistoryEntry", move |params| {
            let id = params["entryId"].as_u64().unwrap_or_default();
            index.store(id - 7, std::sync::atomic::Ordering::SeqCst);
            json!({})
        });
        mock.respond_with(
            "Runtime.evaluate",
            |_| json!({"result": {"result": {"type": "boolean", "value": true}}}),
        );
    }

    /// ISSUE-31: history 'back' moves to the previous entry, waits for the
    /// new document and answers like a URL navigation.
    #[tokio::test]
    async fn history_back_goes_to_the_previous_entry() {
        // Given a tab on its second entry
        let mock = spawn_recording_mock().await;
        two_entry_history(mock, 1);
        let handler = mock_handler(mock.http_port);
        // When it goes back
        let args = json!({"history": "back"});
        let reply = NavigateTool::handle(call("navigate", args), &handler)
            .await
            .unwrap();
        // Then the first entry is loaded and reported
        let sent = &mock.commands_named("Page.navigateToHistoryEntry")[0].params;
        assert_eq!(sent["entryId"], 7);
        assert!(
            reply_text(&reply).starts_with("Went back to http://127.0.0.1:8/one."),
            "{}",
            reply_text(&reply)
        );
        assert!(body(&reply).get("notes").is_none(), "{}", body(&reply));
    }

    /// A tab on Chrome's error page (a navigation to `http://127.0.0.1:9/`
    /// that failed after `entries`), whose history Chrome refuses to read
    /// `refusals` times, as while it commits the error page; then a move to
    /// another entry commits it.
    fn error_page_history(
        mock: &'static cdp_browser_lite::test_support::mock_devtools::MockDevTools,
        entries: &'static [&'static str],
        refusals: u64,
    ) {
        use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
        let refused = inactive_page(refusals);
        let current = Arc::new(AtomicU64::new(entries.len() as u64));
        let read = current.clone();
        mock.respond_with("Page.getNavigationHistory", move |_| {
            if let Some(refusal) = refused() {
                return refusal;
            }
            let urls = entries.iter().copied().chain(["http://127.0.0.1:9/"]);
            let entries: Vec<Value> = (1..)
                .zip(urls)
                .map(|(id, url)| json!({"id": id, "url": url}))
                .collect();
            json!({"currentIndex": read.load(SeqCst), "entries": entries})
        });
        mock.respond_with("Page.navigateToHistoryEntry", move |params| {
            let id = params["entryId"].as_u64().unwrap_or_default();
            current.store(id - 1, SeqCst);
            json!({})
        });
        mock.respond_with(
            "Runtime.evaluate",
            |_| json!({"result": {"result": {"type": "boolean", "value": true}}}),
        );
        let previous = entries.last().copied().unwrap_or_default();
        fire_events_after(mock, "Page.navigateToHistoryEntry", landed("L7", previous));
    }

    /// Chrome: a move onto the entry of a navigation whose server does not
    /// answer fails as `navigate` does, naming the network error: Chrome
    /// moves there without an error of its own and shows its error page
    /// (it said "Went forward", measured on Chrome 158).
    #[tokio::test]
    async fn a_move_onto_a_failing_entry_fails() {
        // Given a tab whose next entry's server refuses connections
        let mock = spawn_recording_mock().await;
        history_of(
            mock,
            0,
            ["http://127.0.0.1:8/one", "http://127.0.0.1:9/two"],
        );
        let url = "http://127.0.0.1:9/two";
        fire_events_after(
            mock,
            "Page.navigateToHistoryEntry",
            vec![
                (
                    "Network.requestWillBeSent",
                    json!({"requestId": "L7", "loaderId": "L7", "type": "Document", "request": {"url": url, "method": "GET", "headers": {}}}),
                ),
                (
                    "Network.loadingFailed",
                    json!({"requestId": "L7", "errorText": "net::ERR_CONNECTION_REFUSED", "canceled": false}),
                ),
            ],
        );
        let handler = mock_handler(mock.http_port);
        // When it goes forward
        let forward = json!({"history": "forward"});
        let error = NavigateTool::handle(call("navigate", forward), &handler)
            .await
            .unwrap_err()
            .to_string();
        // Then it fails with the network error and the entry's URL
        assert_eq!(
            error,
            format!("Navigation failed: net::ERR_CONNECTION_REFUSED ({url})")
        );
    }

    /// #294, #302 (Chrome): Chrome refuses to read the history while it
    /// commits the error page of a navigation that failed ("Not attached
    /// to an active page", which `navigate` with `history` returned): the
    /// move reads it once Chrome does, then goes to the entry as from any
    /// page, and never through the page's own `history.go`.
    #[tokio::test]
    async fn history_back_from_an_error_page_waits_for_its_history() {
        // Given a tab whose error page Chrome is still committing
        let mock = spawn_recording_mock().await;
        error_page_history(mock, &["about:blank", "http://127.0.0.1:8/page"], 3);
        let handler = mock_handler(mock.http_port);
        // When it goes back
        let args = json!({"history": "back"});
        let reply = NavigateTool::handle(call("navigate", args), &handler)
            .await
            .unwrap();
        // Then it went to the previous entry, which the reply names
        assert!(
            reply_text(&reply).starts_with("Went back to http://127.0.0.1:8/page."),
            "{}",
            reply_text(&reply)
        );
        let sent = &mock.commands_named("Page.navigateToHistoryEntry")[0].params;
        assert_eq!(sent["entryId"], 2);
        let evaluated = mock.commands_named("Runtime.evaluate");
        assert!(
            evaluated
                .iter()
                .all(|c| c.params["expression"] != "history.go(-1)")
        );
    }

    /// Chrome: a page that goes on to another commits it at any time, and
    /// Chrome refuses the move itself then, though it has just read the
    /// history: the move is sent again, and goes to the same entry.
    #[tokio::test]
    async fn a_move_refused_as_another_page_commits_is_sent_again() {
        // Given a tab whose page goes on to another as it is moved back
        let mock = spawn_recording_mock().await;
        two_entry_history(mock, 1);
        let refused = inactive_page(2);
        mock.respond_with("Page.navigateToHistoryEntry", move |_| {
            refused().unwrap_or_else(|| json!({}))
        });
        let handler = mock_handler(mock.http_port);
        // When it goes back
        let back = json!({"history": "back"});
        let reply = NavigateTool::handle(call("navigate", back), &handler)
            .await
            .unwrap();
        // Then it moved, once Chrome took the move
        let text = reply_text(&reply);
        assert!(text.starts_with("Went back to http://127.0.0.1:8/one."));
        let sent = mock.commands_named("Page.navigateToHistoryEntry");
        assert_eq!(sent.len(), 3);
        assert!(sent.iter().all(|move_to| move_to.params["entryId"] == 7));
    }

    /// #302 (Chrome): back from the error page of a tab's first navigation
    /// fails without moving: the page the tab was created with is no entry
    /// to go back to (the page's `history.go(-1)` went there, and failed
    /// with "Inspected target navigated or closed").
    #[tokio::test]
    async fn history_back_from_a_first_error_page_fails_without_moving() {
        // Given a tab whose first navigation failed
        let mock = spawn_recording_mock().await;
        error_page_history(mock, &["about:blank"], 1);
        let handler = mock_handler(mock.http_port);
        // When it goes back
        let back = json!({"history": "back"});
        let error = NavigateTool::handle(call("navigate", back), &handler)
            .await
            .unwrap_err()
            .to_string();
        // Then it fails saying there is no previous page, and nothing moved
        assert_eq!(error, HistoryStep::Back.missing());
        assert!(
            mock.commands_named("Page.navigateToHistoryEntry")
                .is_empty()
        );
        assert!(mock.commands_named("Runtime.evaluate").is_empty());
    }

    /// #302: a history Chrome keeps refusing to read fails the move with
    /// Chrome's error, within the wait for it, not after the load timeout.
    #[tokio::test]
    async fn history_never_read_fails_the_move_at_once() {
        // Given a tab whose history Chrome never reads
        let mock = spawn_recording_mock().await;
        error_page_history(mock, &["about:blank"], u64::MAX);
        let handler = mock_handler(mock.http_port);
        // When it goes back
        let start = std::time::Instant::now();
        let back = json!({"history": "back"});
        let error = NavigateTool::handle(call("navigate", back), &handler)
            .await
            .unwrap_err()
            .to_string();
        // Then it fails with Chrome's error, within the wait
        assert!(error.contains("Not attached to an active page"), "{error}");
        assert!(start.elapsed() < std::time::Duration::from_secs(3));
    }

    /// A tab (`T-page-1`) whose two entries are at `PAGE`, on the second, and
    /// a frame of another origin of it, `T-frame`: the frame's session.
    async fn tab_with_a_frame(
        mock: &'static cdp_browser_lite::test_support::mock_devtools::MockDevTools,
    ) -> (McpHandler, String) {
        use crate::handler::cdp_domains::tests::register_tab_on;
        entries_of(mock, 1, [PAGE, PAGE]);
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        register_tab_on(&session, mock.http_port).await;
        let frame = register_frame_on(&session, mock).await;
        (handler, frame)
    }

    /// Registers `T-frame`, of another origin, in the active tab; its session.
    async fn register_frame_on(
        session: &BrowserSession,
        mock: &cdp_browser_lite::test_support::mock_devtools::MockDevTools,
    ) -> String {
        let address = format!("127.0.0.1:{}", mock.http_port);
        let limit = std::time::Duration::from_secs(2);
        let browser = cdp_browser_lite::BrowserClient::connect(&address, limit).await;
        let frame = browser.unwrap().attach("T-frame").await.unwrap();
        let state = session.debugger_state(None).unwrap();
        let id = frame.session_id().to_string();
        state.lock().await.register_frame("T-frame", frame);
        id
    }

    /// An event of the mock: its method and its params.
    type Told = (&'static str, Value);

    const PAGE: &str = "http://127.0.0.1:8/page";
    /// Where the frame goes back to.
    const FRAMED: &str = "http://127.0.0.1:8/framed";

    /// The `Page.frameStartedNavigating` of a history move that takes `frame`
    /// to another page.
    fn taken(frame: &str) -> Value {
        json!({"frameId": frame, "url": FRAMED, "loaderId": "L9", "navigationType": "historyDifferentDocument"})
    }

    /// Has the mock tell `taken` in the session of the tab, or in `within`,
    /// before it answers a history move, and `then` 300 ms after it. It sends
    /// what a responder tells after its answer: the move is refused once, as
    /// while another page commits, and answered when it is sent again.
    fn moves_telling(
        mock: &'static cdp_browser_lite::test_support::mock_devtools::MockDevTools,
        within: Option<String>,
        (taken, then): (Value, Vec<Told>),
    ) {
        let refused = inactive_page(1);
        mock.respond_with("Page.navigateToHistoryEntry", move |_| {
            let sent = mock.commands_named("Page.navigateToHistoryEntry");
            let tab = sent.last().and_then(|sent| sent.session_id.clone());
            let session = within.clone().or(tab);
            if let Some(refusal) = refused() {
                let goes = "Page.frameStartedNavigating";
                mock.emit(goes, taken.clone(), session.as_deref());
                return refusal;
            }
            let then = then.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                for (event, params) in then {
                    mock.emit(event, params, session.as_deref());
                }
            });
            json!({})
        });
    }

    /// #427: a move over the entry a link followed in a frame added is
    /// answered once the frame has loaded its page. The tab's session tells of
    /// a frame of the page's origin, one of its own of another's; the page,
    /// which stays, tells nothing, and the call waited 30 s for it.
    #[tokio::test]
    async fn a_move_of_a_frame_is_answered_once_the_frame_has_loaded() {
        for (frame, of_another_origin) in [("F2", false), ("T-frame", true)] {
            // Given a move that takes a frame, which loads its page 300 ms later
            let mock = spawn_recording_mock().await;
            let (handler, session) = tab_with_a_frame(mock).await;
            let shows = json!({"frame": {"id": frame, "parentId": "T-page-1", "loaderId": "L9", "url": FRAMED}});
            let then = vec![
                ("Page.frameNavigated", shows),
                ("Page.frameStoppedLoading", json!({"frameId": frame})),
            ];
            let within = of_another_origin.then_some(session);
            moves_telling(mock, within, (taken(frame), then));
            // When the tab goes back
            let start = std::time::Instant::now();
            let back = json!({"history": "back"});
            let reply = NavigateTool::handle(call("navigate", back), &handler)
                .await
                .unwrap();
            // Then it is answered then, of the page, which had loaded
            let waited = start.elapsed().as_millis();
            assert!((300..2_000).contains(&waited), "{frame}: {waited} ms");
            let body = body(&reply);
            assert_eq!(body["url"], PAGE, "{body}");
            assert!(body.get("notes").is_none(), "{body}");
        }
    }

    /// #427: an entry whose server gives no page now (a 204, a download) moves
    /// nothing, and the call fails naming its URL once the frame, or the tab
    /// itself, stops: it said that it went back, after 30 s, or at once when
    /// the page it was to leave gives itself another URL meanwhile.
    #[tokio::test]
    async fn a_move_to_an_entry_without_a_page_fails() {
        for frame in ["F2", "T-page-1"] {
            // Given a move that takes a frame, or the tab, and shows nothing
            let mock = spawn_recording_mock().await;
            let (handler, _) = tab_with_a_frame(mock).await;
            let renamed = json!({"frameId": frame, "url": PAGE, "navigationType": "historyApi"});
            let renamed = ("Page.navigatedWithinDocument", renamed);
            let stops = ("Page.frameStoppedLoading", json!({"frameId": frame}));
            let then = vec![renamed.clone(), stops, renamed];
            moves_telling(mock, None, (taken(frame), then));
            // When the tab goes back
            let start = std::time::Instant::now();
            let back = json!({"history": "back"});
            let error = NavigateTool::handle(call("navigate", back), &handler)
                .await
                .unwrap_err()
                .to_string();
            // Then it fails at once, saying so
            assert!(start.elapsed().as_secs() < 3, "{frame}");
            assert!(error.contains("nothing moved"), "{frame}: {error}");
            assert!(error.ends_with(&format!("({FRAMED})")), "{frame}: {error}");
        }
    }

    /// A page the back-forward cache kept stops loading a moment before it is
    /// shown, and may give itself another URL in between (`pushState` from its
    /// `pageshow`; measured on Chrome 158): the move is to it.
    #[tokio::test]
    async fn a_kept_page_that_stops_before_it_is_shown_is_moved_to() {
        let pushed = json!({"frameId": "T-page-1", "url": FRAMED, "navigationType": "historyApi"});
        for before in [None, Some(("Page.navigatedWithinDocument", pushed))] {
            let reply = back_to_a_kept_page(before.clone()).await;
            // Then the reply is of the page kept
            let body = body(&reply.unwrap());
            assert_eq!(body["url"], FRAMED, "{before:?}: {body}");
            assert!(body.get("notes").is_none(), "{before:?}: {body}");
        }
    }

    /// What the tool says of a move to such a page, which tells `before` once
    /// it has stopped and is not shown yet.
    async fn back_to_a_kept_page(before: Option<Told>) -> Result<CallToolResult, CallToolError> {
        // Given such a move, after which the entry of the move is the current
        let mock = spawn_recording_mock().await;
        let (handler, _) = tab_with_a_frame(mock).await;
        let kept = json!({"id": "T-page-1", "loaderId": "L0", "url": FRAMED});
        let (moved, asked) = (
            json!({"id": 7, "url": FRAMED}),
            json!({"id": 8, "url": PAGE}),
        );
        let then = vec![("Page.frameStoppedLoading", json!({"frameId": "T-page-1"}))];
        moves_telling(mock, None, (taken("T-page-1"), then));
        mock.respond_with("Page.getNavigationHistory", move |_| {
            let sent = mock.commands_named("Page.navigateToHistoryEntry");
            let Some(sent) = sent.last() else {
                return json!({"currentIndex": 1, "entries": [moved, asked]});
            };
            // It is shown once Chrome is asked where the tab is.
            let shown = json!({"frame": kept, "type": "BackForwardCacheRestore"});
            let shown = ("Page.frameNavigated", shown);
            for (event, params) in before.iter().cloned().chain([shown]) {
                mock.emit(event, params, sent.session_id.as_deref());
            }
            json!({"currentIndex": 0, "entries": [moved, asked]})
        });
        // When the tab goes back
        let back = json!({"history": "back"});
        NavigateTool::handle(call("navigate", back), &handler).await
    }

    /// Has a frame, then the top frame `F1`, stop loading 300 ms after the
    /// mock's first `Page.navigate`.
    async fn stop_loading_after_navigate(
        mock: &'static cdp_browser_lite::test_support::mock_devtools::MockDevTools,
    ) {
        while mock.commands_named("Page.navigate").is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let session = mock.commands_named("Page.navigate")[0].session_id.clone();
        for frame in ["F2", "F1"] {
            let stopped = json!({"frameId": frame});
            mock.emit("Page.frameStoppedLoading", stopped, session.as_deref());
        }
    }

    /// #302 (Chrome): a navigation that failed answers once Chrome's error
    /// page stopped loading (it commits after `Page.navigate` answered,
    /// and until then the tab's history cannot be read), at most a moment.
    #[tokio::test]
    async fn a_failed_navigation_answers_once_the_error_page_is_shown() {
        for shown in [true, false] {
            // Given a navigation that fails, whose error page stops loading
            // 300 ms later (or never)
            let mock = spawn_recording_mock().await;
            mock.respond_with("Page.navigate", |_| {
                json!({"frameId": "F1", "loaderId": "L1", "errorText": "net::ERR_CONNECTION_REFUSED"})
            });
            if shown {
                tokio::spawn(stop_loading_after_navigate(mock));
            }
            let handler = mock_handler(mock.http_port);
            // When navigate runs
            let start = std::time::Instant::now();
            let args = json!({"url": "http://127.0.0.1:9/"});
            let error = NavigateTool::handle(call("navigate", args), &handler)
                .await
                .unwrap_err();
            // Then it fails once the error page stopped loading, or after
            // the wait for it
            let waited = start.elapsed();
            assert_eq!(
                error.to_string(),
                "Navigation failed: net::ERR_CONNECTION_REFUSED (http://127.0.0.1:9/)"
            );
            let ms = std::time::Duration::from_millis;
            let (least, most) = match shown {
                true => (ms(300), ms(900)),
                false => (ERROR_PAGE_WAIT, ERROR_PAGE_WAIT + ms(900)),
            };
            assert!(waited >= least && waited < most, "{waited:?}");
        }
    }

    /// NAV-09 (#116): on Chrome a blank first entry is the page the tab was
    /// created with, not a page of its history (Firefox replaces it on the
    /// first navigation): 'back' to it fails without moving, as on Firefox.
    #[tokio::test]
    async fn history_back_never_reaches_the_blank_first_entry() {
        // Given a tab on the page it loaded after its blank creation page
        let mock = spawn_recording_mock().await;
        history_of(mock, 1, ["about:blank", "http://127.0.0.1:8/one"]);
        let handler = mock_handler(mock.http_port);
        // When it goes back
        let back = json!({"history": "back"});
        let error = NavigateTool::handle(call("navigate", back), &handler)
            .await
            .unwrap_err()
            .to_string();
        // Then it fails without moving
        assert!(error.contains("no previous page"), "{error}");
        assert!(
            mock.commands_named("Page.navigateToHistoryEntry")
                .is_empty()
        );
    }

    /// NAV-10 (#119): the tab Chrome starts with begins on its new-tab page
    /// (chrome://new-tab-page/), not about:blank: 'back' to it fails too.
    #[tokio::test]
    async fn history_back_never_reaches_the_new_tab_page() {
        // Given the initial tab on the page it loaded after its new-tab page
        let mock = spawn_recording_mock().await;
        history_of(
            mock,
            1,
            ["chrome://new-tab-page/", "http://127.0.0.1:8/one"],
        );
        let handler = mock_handler(mock.http_port);
        // When it goes back
        let back = json!({"history": "back"});
        let error = NavigateTool::handle(call("navigate", back), &handler)
            .await
            .unwrap_err()
            .to_string();
        // Then it fails without moving
        assert!(error.contains("no previous page"), "{error}");
        assert!(
            mock.commands_named("Page.navigateToHistoryEntry")
                .is_empty()
        );
    }

    /// NAV-10 (#119): only a first entry on a blank or new-tab page is the
    /// tab's creation page; a page the agent loaded is not.
    #[test]
    fn creation_pages_are_blank_or_new_tab_first_entries() {
        let history = |url: &str| json!({"entries": [{"url": url}, {"url": url}]});
        for url in [
            "about:blank",
            "chrome://new-tab-page/",
            "chrome://newtab/",
            "chrome://new-tab-page-third-party/",
            "chrome-search://local-ntp/local-ntp.html",
        ] {
            assert!(is_creation_page(&history(url), 0), "{url}");
            assert!(!is_creation_page(&history(url), 1), "{url}");
        }
        for url in ["http://127.0.0.1:8/", "chrome://settings/", "about:blank#x"] {
            assert!(!is_creation_page(&history(url), 0), "{url}");
        }
    }

    /// ISSUE-31: at the last entry 'forward' fails without moving; a call
    /// with both or neither of url and history fails too.
    #[tokio::test]
    async fn history_at_its_end_does_not_move() {
        let mock = spawn_recording_mock().await;
        two_entry_history(mock, 1);
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        session.target(None).await.unwrap();
        let state = session.dialog_state(None).unwrap();
        state.lock().await.leaves = Some(Leaving::silent("http://b.test/slow"));
        for forward in [
            json!({"history": "forward"}),
            json!({"history": "forward", "init_script": "a()"}),
        ] {
            let error = NavigateTool::handle(call("navigate", forward), &handler)
                .await
                .unwrap_err()
                .to_string();
            assert!(error.contains("no next page"), "{error}");
        }
        for args in [
            json!({}),
            json!({"url": "http://127.0.0.1:8/x", "history": "back"}),
        ] {
            let error = NavigateTool::handle(call("navigate", args), &handler)
                .await
                .unwrap_err()
                .to_string();
            assert!(error.contains("either 'url' or 'history'"), "{error}");
        }
        assert!(
            mock.commands_named("Page.navigateToHistoryEntry")
                .is_empty()
        );
        assert!(mock.commands_named("Page.navigate").is_empty());
        // Nor is a tab on its way to another page stopped, or a script set (#442)
        for method in ["Page.stopLoading", "Runtime.compileScript"] {
            assert!(mock.commands_named(method).is_empty(), "{method}");
        }
    }

    /// NAV-01 / NAV-02: navigate waits for `load` and answers the final URL
    /// (after redirects) in the shared shape.
    #[tokio::test]
    async fn navigate_reports_final_url_after_load() {
        // Given a Chrome whose navigation to /start ends on /final
        let mock = spawn_recording_mock().await;
        mock.respond_with(
            "Page.navigate",
            |_| json!({"frameId": "F1", "loaderId": "L1"}),
        );
        fire_events_after(
            mock,
            "Page.navigate",
            landed("L1", "http://127.0.0.1:8/final"),
        );
        let handler = mock_handler(mock.http_port);
        // When navigate runs
        let args = json!({"url": "http://127.0.0.1:8/start"});
        let reply = NavigateTool::handle(call("navigate", args), &handler)
            .await
            .unwrap();
        // Then the reply has the final URL, the tab and the CDP ids
        assert!(reply_text(&reply).starts_with("Navigated to http://127.0.0.1:8/final."));
        let body = body(&reply);
        assert_eq!(body["url"], "http://127.0.0.1:8/final");
        assert_eq!(body["browser"]["loaderId"], "L1");
        assert!(body.get("tab_id").is_some());
        assert!(body.get("notes").is_none(), "load fired: {body}");
    }

    /// #133: the tab's Network domain is enabled on the navigation's own
    /// session right before it: a fresh tab is registered (and navigated)
    /// while its domains are still being enabled, and the first page's
    /// requests went unrecorded.
    #[tokio::test]
    async fn network_is_enabled_right_before_the_navigation() {
        // Given a Chrome that loads the page
        let mock = spawn_recording_mock().await;
        mock.respond_with(
            "Page.navigate",
            |_| json!({"frameId": "F1", "loaderId": "L1"}),
        );
        fire_events_after(mock, "Page.navigate", landed("L1", "http://127.0.0.1:8/"));
        let handler = mock_handler(mock.http_port);
        // When navigate runs
        let args = json!({"url": "http://127.0.0.1:8/"});
        NavigateTool::handle(call("navigate", args), &handler)
            .await
            .unwrap();
        // Then the navigation's session had Network enabled just before it
        let commands = mock.commands();
        let navigation = commands.iter().position(|c| c.method == "Page.navigate");
        let navigation = navigation.unwrap();
        let session = &commands[navigation].session_id;
        let before = commands[..navigation]
            .iter()
            .rev()
            .find(|c| &c.session_id == session);
        assert_eq!(before.map(|c| c.method.as_str()), Some("Network.enable"));
    }

    /// A page that crashed is asked nothing before the navigation: it has
    /// its Network domain from before, and answers only once the next page
    /// loads (navigate, which the crash's error names, took 10 s).
    #[tokio::test]
    async fn a_crashed_page_is_not_asked_before_the_navigation() {
        // Given a tab whose page crashed
        let mock = spawn_recording_mock().await;
        mock.respond_with(
            "Page.navigate",
            |_| json!({"frameId": "F1", "loaderId": "L1"}),
        );
        fire_events_after(mock, "Page.navigate", landed("L1", "http://127.0.0.1:8/"));
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        session.target(None).await.unwrap();
        session.dialog_state(None).unwrap().lock().await.crashed = true;
        mock.clear_commands();
        // When navigate runs
        let args = json!({"url": "http://127.0.0.1:8/"});
        let reply = NavigateTool::handle(call("navigate", args), &handler).await;
        // Then it is not told to record its requests first, as a live one is
        assert!(reply_text(&reply.unwrap()).starts_with("Navigated to http://127.0.0.1:8/."));
        assert_eq!(mock.commands_named("Page.navigate").len(), 1);
        assert!(mock.commands_named("Network.enable").is_empty());
    }

    /// NAV-05 (#105): with --local, a navigation that a redirect takes to an
    /// address that is not local fails naming --local and that URL, and the
    /// tab is sent back to about:blank (Chrome followed the redirect before
    /// the server could see it).
    #[tokio::test]
    async fn local_mode_refuses_a_redirect_to_a_remote_address() {
        // Given a --local Chrome whose navigation to a local URL ends remote
        // (about:blank answered without a loader: the mock fires the events
        // of the first navigation only)
        let mock = spawn_recording_mock().await;
        mock.respond_with("Page.navigate", |params| match params["url"].as_str() {
            Some("about:blank") => json!({"frameId": "F1"}),
            _ => json!({"frameId": "F1", "loaderId": "L1"}),
        });
        fire_events_after(
            mock,
            "Page.navigate",
            landed("L1", "http://127.0.0.2:8/m.html"),
        );
        let mut handler = mock_handler(mock.http_port);
        handler.flags.local = true;
        // When navigate runs
        let args = json!({"url": "http://127.0.0.1:8/redirect"});
        let error = NavigateTool::handle(call("navigate", args), &handler)
            .await
            .unwrap_err()
            .to_string();
        // Then it fails naming --local and the remote origin (not its path)
        assert!(
            error.contains("--local") && error.ends_with("(http://127.0.0.2:8)"),
            "{error}"
        );
        // And the tab was sent back to about:blank
        let sent = mock.commands_named("Page.navigate");
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[1].params["url"], "about:blank");
    }

    /// NAV-05 (#105): the tool answers only once about:blank has loaded (by
    /// its loader): a tool called right after met "Not attached to an
    /// active page" while Chrome was still committing it.
    #[tokio::test]
    async fn local_mode_answers_once_about_blank_has_loaded() {
        use std::sync::atomic::{AtomicBool, Ordering};
        // Given a --local Chrome whose navigation ends remote, and whose
        // about:blank loads 200 ms after Chrome answers its Page.navigate
        let mock = spawn_recording_mock().await;
        mock.respond_with("Page.navigate", |params| match params["url"].as_str() {
            Some("about:blank") => json!({"frameId": "F1", "loaderId": "L2"}),
            _ => json!({"frameId": "F1", "loaderId": "L1"}),
        });
        fire_events_after(
            mock,
            "Page.navigate",
            landed("L1", "http://127.0.0.2:8/m.html"),
        );
        let blank_loaded = Arc::new(AtomicBool::new(false));
        let loaded = blank_loaded.clone();
        tokio::spawn(async move {
            while mock.commands_named("Page.navigate").len() < 2 {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            let session = mock.commands_named("Page.navigate")[1].session_id.clone();
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            loaded.store(true, Ordering::SeqCst);
            for (event, params) in landed("L2", "about:blank") {
                mock.emit(event, params, session.as_deref());
            }
        });
        let mut handler = mock_handler(mock.http_port);
        handler.flags.local = true;
        // When navigate runs
        let started = std::time::Instant::now();
        let args = json!({"url": "http://127.0.0.1:8/redirect"});
        let error = NavigateTool::handle(call("navigate", args), &handler).await;
        // Then it failed after about:blank loaded, not at the wait's bound
        assert!(error.is_err());
        assert!(
            blank_loaded.load(Ordering::SeqCst),
            "answered before about:blank loaded"
        );
        assert!(started.elapsed() < BLANK_WAIT, "{:?}", started.elapsed());
    }

    /// NAV-06 (#105): with --local, a history move to an entry that is not
    /// local (left there by a redirect before the tab was sent back to
    /// about:blank) fails the same way.
    #[tokio::test]
    async fn local_mode_refuses_a_history_entry_on_a_remote_address() {
        // Given a --local tab whose previous entry is remote
        let mock = spawn_recording_mock().await;
        history_of(mock, 1, ["http://127.0.0.2:8/m.html", "about:blank"]);
        let mut handler = mock_handler(mock.http_port);
        handler.flags.local = true;
        // When it goes back
        let args = json!({"history": "back"});
        let error = NavigateTool::handle(call("navigate", args), &handler)
            .await
            .unwrap_err()
            .to_string();
        // Then it fails naming --local, and the tab is sent to about:blank
        assert!(
            error.contains("--local") && error.ends_with("(http://127.0.0.2:8)"),
            "{error}"
        );
        let sent = mock.commands_named("Page.navigate");
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].params["url"], "about:blank");
    }

    /// #360 (Chrome): with --local, the `beforeunload` of the page being
    /// left fails the call naming the dialog, though Chrome's history then
    /// gives the remote entry it goes to: the tab is still on its local
    /// page, which is neither blanked nor its dialog dismissed (accepting
    /// it checks where the tab ends).
    #[tokio::test]
    async fn local_mode_keeps_the_dialog_of_the_page_being_left() {
        // Given a --local Chrome whose history gives a remote pending entry
        let mock = spawn_recording_mock().await;
        committed_url(mock, "http://127.0.0.2:8/r.html");
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let target = session.target(None).await.unwrap();
        let before = mock.commands_named("Page.navigate").len();
        // When a beforeunload stops the move
        let leave = json!({"type": "beforeunload", "message": ""});
        let leave = crate::handler::dialogs::OpenDialog::from_chrome(&leave);
        let error = interrupted(&target, true, &Interruption::Dialog(leave), "navigate").await;
        // Then the error names the dialog, and nothing was sent to the page
        assert!(error.to_string().contains("beforeunload dialog"), "{error}");
        assert_eq!(mock.commands_named("Page.navigate").len(), before);
        assert!(
            mock.commands_named("Page.handleJavaScriptDialog")
                .is_empty()
        );
    }

    /// A --local Chrome whose navigation commits `landed`, where the page
    /// opens an alert ("PageText") while loading; about:blank answers
    /// without a loader.
    fn alert_while_loading(
        mock: &'static cdp_browser_lite::test_support::mock_devtools::MockDevTools,
        landed: &'static str,
    ) -> McpHandler {
        mock.respond_with("Page.navigate", |params| match params["url"].as_str() {
            Some("about:blank") => json!({"frameId": "F1"}),
            _ => json!({"frameId": "F1", "loaderId": "L1"}),
        });
        mock.respond_with("Page.handleJavaScriptDialog", |_| json!({}));
        committed_url(mock, landed);
        let alert = json!({"url": landed, "message": "PageText", "type": "alert", "hasBrowserHandler": false, "defaultPrompt": ""});
        let opening = "Page.javascriptDialogOpening";
        crate::handler::cdp_domains::tests::fire_after(mock, "Page.navigate", opening, alert);
        let mut handler = mock_handler(mock.http_port);
        handler.flags.local = true;
        handler
    }

    /// NAV-07 (#117): with --local, a redirect to a page that is not local
    /// and opens a dialog while loading fails as --local, not quoting the
    /// dialog (the remote page's text): the dialog is dismissed and the tab
    /// sent back to about:blank, so no later tool reads that page.
    #[tokio::test]
    async fn local_mode_refuses_a_remote_page_that_opens_a_dialog() {
        // Given a --local Chrome redirected to a remote page that alerts
        let mock = spawn_recording_mock().await;
        let handler = alert_while_loading(mock, "http://127.0.0.2:8/alert.html");
        // When navigate runs
        let args = json!({"url": "http://127.0.0.1:8/redirect"});
        let error = NavigateTool::handle(call("navigate", args), &handler)
            .await
            .unwrap_err()
            .to_string();
        // Then it fails naming --local and the remote origin, not the dialog
        assert!(
            error.contains("--local") && error.ends_with("(http://127.0.0.2:8)"),
            "{error}"
        );
        assert!(!error.contains("PageText"), "{error}");
        // And the dialog was dismissed, then the tab sent to about:blank
        let dismissed = mock.commands_named("Page.handleJavaScriptDialog");
        assert_eq!(dismissed.len(), 1);
        assert_eq!(dismissed[0].params["accept"], false);
        let sent = mock.commands_named("Page.navigate");
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[1].params["url"], "about:blank");
    }

    /// NAV-07 (#117): a local page's dialog still fails navigate quoting
    /// it, and stays open for handle_dialog.
    #[tokio::test]
    async fn local_mode_keeps_a_local_pages_dialog() {
        // Given a --local Chrome on a local page that alerts while loading
        let mock = spawn_recording_mock().await;
        let handler = alert_while_loading(mock, "http://127.0.0.1:8/alert.html");
        // When navigate runs
        let args = json!({"url": "http://127.0.0.1:8/alert.html"});
        let error = NavigateTool::handle(call("navigate", args), &handler)
            .await
            .unwrap_err()
            .to_string();
        // Then it fails quoting the dialog, which nothing closed
        assert!(error.contains("PageText"), "{error}");
        assert!(
            mock.commands_named("Page.handleJavaScriptDialog")
                .is_empty()
        );
        assert_eq!(mock.commands_named("Page.navigate").len(), 1);
    }

    /// A --local Chrome whose navigation commits `landed`, where the page
    /// pauses in the debugger while loading (a pause it keeps); about:blank
    /// answers without a loader.
    fn pause_while_loading(
        mock: &'static cdp_browser_lite::test_support::mock_devtools::MockDevTools,
        landed: &'static str,
    ) -> McpHandler {
        mock.respond_with("Page.navigate", |params| match params["url"].as_str() {
            Some("about:blank") => json!({"frameId": "F1"}),
            _ => json!({"frameId": "F1", "loaderId": "L1"}),
        });
        committed_url(mock, landed);
        pause_after(mock, "Page.navigate");
        let mut handler = mock_handler(mock.http_port);
        handler.flags.local = true;
        handler
    }

    /// The `Debugger.resume` commands that end the paused script.
    fn terminating_resumes(
        mock: &cdp_browser_lite::test_support::mock_devtools::MockDevTools,
    ) -> usize {
        let resumes = mock.commands_named("Debugger.resume");
        let ending = resumes
            .iter()
            .filter(|c| c.params["terminateOnResume"] == true);
        ending.count()
    }

    /// NAV-07 (#124): with --local, a redirect to a page that is not local
    /// and pauses in the debugger while loading fails as --local, not
    /// naming the pause: the pause is resumed, ending its script, and the
    /// tab sent back to about:blank, so `resume` does not let it load.
    #[tokio::test]
    async fn local_mode_refuses_a_remote_page_that_pauses() {
        // Given a --local Chrome redirected to a remote page that pauses
        let mock = spawn_recording_mock().await;
        let handler = pause_while_loading(mock, "http://127.0.0.2:8/pause.html");
        // When navigate runs
        let args = json!({"url": "http://127.0.0.1:8/redirect"});
        let error = NavigateTool::handle(call("navigate", args), &handler)
            .await
            .unwrap_err()
            .to_string();
        // Then it fails naming --local and the remote origin, not the pause
        assert!(
            error.contains("--local") && error.ends_with("(http://127.0.0.2:8)"),
            "{error}"
        );
        assert!(!error.contains("paused in the debugger"), "{error}");
        assert!(error.contains("sent back to about:blank"), "{error}");
        // And the pause was ended before the tab was sent to about:blank
        assert_eq!(terminating_resumes(mock), 1);
        let sent = mock.commands_named("Page.navigate");
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[1].params["url"], "about:blank");
        let all = mock.commands();
        let ended = all
            .iter()
            .position(|c| c.method == "Debugger.resume" && c.params["terminateOnResume"] == true);
        let blanked = all
            .iter()
            .position(|c| c.method == "Page.navigate" && c.params["url"] == "about:blank");
        assert!(ended.unwrap() < blanked.unwrap());
    }

    /// NAV-07 (#124): a local page's pause still fails navigate naming it,
    /// and stays for the agent to inspect.
    #[tokio::test]
    async fn local_mode_keeps_a_local_pages_pause() {
        // Given a --local Chrome on a local page that pauses while loading
        let mock = spawn_recording_mock().await;
        let handler = pause_while_loading(mock, "http://127.0.0.1:8/pause.html");
        // When navigate runs
        let args = json!({"url": "http://127.0.0.1:8/pause.html"});
        let error = NavigateTool::handle(call("navigate", args), &handler)
            .await
            .unwrap_err()
            .to_string();
        // Then it fails naming the pause, which nothing ended
        assert!(error.contains("paused in the debugger"), "{error}");
        assert_eq!(terminating_resumes(mock), 0);
        assert_eq!(mock.commands_named("Page.navigate").len(), 1);
    }

    /// NAV-07 (#123): with --local, a remote page that opens another dialog
    /// while the tab is sent back to about:blank (a burst of alerts) does
    /// not keep it there: the dialog is dismissed and the blanking tried
    /// again (one try said it failed, and the page stayed readable).
    #[tokio::test]
    async fn local_mode_blanks_again_after_a_dialog_interrupts_it() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        // Given a --local Chrome redirected to a remote page, which alerts
        // while about:blank loads the first time
        let mock = spawn_recording_mock().await;
        let blanks = AtomicUsize::new(0);
        mock.respond_with("Page.navigate", move |params| {
            if params["url"] != "about:blank" {
                return json!({"frameId": "F1", "loaderId": "L1"});
            }
            if blanks.fetch_add(1, Ordering::SeqCst) > 0 {
                return json!({"frameId": "F1"});
            }
            let sent = mock.commands_named("Page.navigate");
            let session = sent.last().and_then(|c| c.session_id.clone());
            let alert = json!({"type": "alert", "message": "PageText", "url": "http://127.0.0.2:8/burst.html"});
            mock.emit("Page.javascriptDialogOpening", alert, session.as_deref());
            json!({"frameId": "F1", "loaderId": "L-blank"})
        });
        mock.respond_with("Page.handleJavaScriptDialog", |_| json!({}));
        fire_events_after(
            mock,
            "Page.navigate",
            landed("L1", "http://127.0.0.2:8/burst.html"),
        );
        let mut handler = mock_handler(mock.http_port);
        handler.flags.local = true;
        // When navigate runs
        let started = std::time::Instant::now();
        let args = json!({"url": "http://127.0.0.1:8/redirect"});
        let error = NavigateTool::handle(call("navigate", args), &handler)
            .await
            .unwrap_err()
            .to_string();
        // Then it fails as --local, the tab sent back to about:blank
        assert!(
            error.contains("--local") && error.contains("sent back to about:blank"),
            "{error}"
        );
        assert!(!error.contains("PageText"), "{error}");
        // On the second try, after the new dialog was dismissed, at once
        let sent = mock.commands_named("Page.navigate");
        let blank: Vec<_> = sent
            .iter()
            .filter(|c| c.params["url"] == "about:blank")
            .collect();
        assert_eq!(blank.len(), 2);
        assert_eq!(mock.commands_named("Page.handleJavaScriptDialog").len(), 2);
        assert!(started.elapsed() < BLANK_WAIT, "{:?}", started.elapsed());
    }

    /// ISSUE-70: a navigation to a fragment of the current page answers
    /// the URL the page has once its own frame moved within its document,
    /// not the history entry, which may still hold the previous URL.
    #[tokio::test]
    async fn fragment_navigation_reports_the_new_url() {
        // Given a same-document navigation whose history entry is stale, and
        // an iframe that also moves within its document
        let mock = spawn_recording_mock().await;
        mock.respond_with("Page.navigate", |_| json!({"frameId": "F1"}));
        committed_url(mock, "http://127.0.0.1:8/page");
        mock.respond_with("Page.getFrameTree", |_| {
            let frame = json!({"id": "F1", "loaderId": "L1", "url": "http://127.0.0.1:8/page", "urlFragment": "#/contact"});
            json!({"frameTree": {"frame": frame}})
        });
        fire_events_after(
            mock,
            "Page.navigate",
            vec![
                (
                    "Page.navigatedWithinDocument",
                    json!({"frameId": "F2", "url": "http://127.0.0.1:8/frame#x"}),
                ),
                (
                    "Page.navigatedWithinDocument",
                    json!({"frameId": "F1", "url": "http://127.0.0.1:8/page#/contact"}),
                ),
            ],
        );
        let handler = mock_handler(mock.http_port);
        // When navigate goes to the fragment
        let args = json!({"url": "http://127.0.0.1:8/page#/contact"});
        let reply = NavigateTool::handle(call("navigate", args), &handler)
            .await
            .unwrap();
        // Then the reply has the page's new URL
        assert_eq!(body(&reply)["url"], "http://127.0.0.1:8/page#/contact");
        assert!(reply_text(&reply).starts_with("Navigated to http://127.0.0.1:8/page#/contact."));
    }

    /// The `Debugger.paused` of a page stopped at line 2 of app.js while it
    /// loads, emitted after the next `command`.
    pub(crate) fn pause_after(
        mock: &'static cdp_browser_lite::test_support::mock_devtools::MockDevTools,
        command: &'static str,
    ) {
        let location = json!({"scriptId": "7", "lineNumber": 2, "columnNumber": 4});
        let frame =
            json!({"callFrameId": "c1", "url": "http://127.0.0.1:8/app.js", "location": location});
        let paused = json!({"reason": "other", "callFrames": [frame]});
        crate::handler::cdp_domains::tests::fire_after(mock, command, "Debugger.paused", paused);
    }

    /// ISSUE-45: a page that pauses in the debugger while it loads makes
    /// navigate fail at once naming where (it waited 30 s for `load`).
    #[tokio::test]
    async fn a_pause_while_loading_ends_the_wait() {
        // Given a navigation that pauses at app.js before `load`
        let mock = spawn_recording_mock().await;
        mock.respond_with(
            "Page.navigate",
            |_| json!({"frameId": "F1", "loaderId": "L1"}),
        );
        pause_after(mock, "Page.navigate");
        let handler = mock_handler(mock.http_port);
        // When navigate runs
        let started = std::time::Instant::now();
        let args = json!({"url": "http://127.0.0.1:8/page"});
        let error = NavigateTool::handle(call("navigate", args), &handler)
            .await
            .unwrap_err()
            .to_string();
        // Then it fails at once, naming the pause and the call
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        assert!(
            error.contains("paused in the debugger at http://127.0.0.1:8/app.js line 2"),
            "{error}"
        );
        assert!(error.contains("while running navigate"), "{error}");
    }

    /// The CDP events of the document of `loader` at `url`, answered with
    /// `status`: its request, its response, its commit and its `load`.
    fn document_of(loader: &str, url: &str, status: i64) -> Vec<(&'static str, Value)> {
        let request = json!({"requestId": loader, "loaderId": loader, "type": "Document", "request": {"url": url, "method": "GET", "headers": {}}});
        let response = json!({"requestId": loader, "loaderId": loader, "type": "Document", "response": {"url": url, "status": status, "statusText": "", "headers": {}}});
        let mut events = vec![
            ("Network.requestWillBeSent", request),
            ("Network.responseReceived", response),
        ];
        events.extend(landed(loader, url));
        events
    }

    /// [`document_of`] a page on loader `L1`.
    fn document_events(status: i64) -> Vec<(&'static str, Value)> {
        document_of("L1", "http://127.0.0.1:8/page", status)
    }

    /// AUD-EV-11: the document's HTTP status is in the reply; an error
    /// status adds a note.
    #[tokio::test]
    async fn navigate_reports_the_http_status() {
        // Given a server answering 404
        let mock = spawn_recording_mock().await;
        mock.respond_with(
            "Page.navigate",
            |_| json!({"frameId": "F1", "loaderId": "L1"}),
        );
        committed_url(mock, "http://127.0.0.1:8/page");
        fire_events_after(mock, "Page.navigate", document_events(404));
        let handler = mock_handler(mock.http_port);
        // When navigate runs
        let args = json!({"url": "http://127.0.0.1:8/page"});
        let reply = NavigateTool::handle(call("navigate", args), &handler)
            .await
            .unwrap();
        // Then the reply has the status and says it is an error
        let body = body(&reply);
        assert_eq!(body["status"], 404, "{body}");
        assert_eq!(body["notes"][0], "the server answered HTTP 404");
    }

    /// #425: a page that goes on to another by script before its `load` is
    /// answered as the other, with the status the server gave that one: the
    /// reply had the URL of the second and the status of the first.
    #[tokio::test]
    async fn a_page_that_goes_on_to_another_has_the_status_of_the_other() {
        for (first, second) in [(200, 404), (404, 200)] {
            // Given a page answered `first` whose script goes to one
            // answered `second`: only the second fires `load`
            let mock = spawn_recording_mock().await;
            mock.respond_with(
                "Page.navigate",
                |_| json!({"frameId": "F1", "loaderId": "L1"}),
            );
            let mut events = document_of("L1", "http://127.0.0.1:8/first", first);
            events.pop();
            events.extend(document_of("L2", "http://127.0.0.1:8/second", second));
            fire_events_after(mock, "Page.navigate", events);
            let handler = mock_handler(mock.http_port);
            // When navigate runs
            let args = json!({"url": "http://127.0.0.1:8/first"});
            let reply = NavigateTool::handle(call("navigate", args), &handler)
                .await
                .unwrap();
            // Then all it says is of the second
            let body = body(&reply);
            assert_eq!(body["url"], "http://127.0.0.1:8/second");
            assert_eq!(body["status"], second, "{body}");
            assert_eq!(body["browser"]["loaderId"], "L2", "{body}");
            assert_eq!(body.get("notes").is_some(), second >= 400, "{body}");
        }
    }

    /// A history move to a page that goes on to another by script before its
    /// `load` is of the other, once it has loaded, as a URL's is: it answered
    /// with the first, which said that it was complete as the tab left it.
    #[tokio::test]
    async fn a_move_to_a_page_that_goes_on_is_of_the_other() {
        // Given an entry whose page goes on to one whose server answers later
        let mock = spawn_recording_mock().await;
        let urls = ["http://127.0.0.1:8/one", "http://127.0.0.1:8/two"];
        entries_of(mock, 1, urls);
        let mut first = document_of("L7", urls[0], 200);
        first.pop();
        fire_events_after(mock, "Page.navigateToHistoryEntry", first);
        tokio::spawn(async move {
            let within = std::time::Duration::from_secs(5);
            let moved = mock.wait_for_command("Page.navigateToHistoryEntry", within);
            let session = moved.await.unwrap().session_id;
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            for (event, params) in document_of("L2", "http://127.0.0.1:8/other", 404) {
                mock.emit(event, params, session.as_deref());
            }
        });
        let handler = mock_handler(mock.http_port);
        // When the tab goes back
        let back = json!({"history": "back"});
        let reply = NavigateTool::handle(call("navigate", back), &handler)
            .await
            .unwrap();
        // Then the reply is of the other alone
        let body = body(&reply);
        assert_eq!(body["url"], "http://127.0.0.1:8/other", "{body}");
        assert_eq!(body["status"], 404, "{body}");
        assert_eq!(body["notes"], json!(["the server answered HTTP 404"]));
    }

    /// A page whose script goes back, as it loads, to one the back-forward
    /// cache kept stops, and the other is shown a moment later: the reply is
    /// of that one. It named the page left, or took 30 s.
    #[tokio::test]
    async fn a_page_left_for_one_chrome_kept_is_not_the_one_named() {
        // Given such a page, the other shown by the time Chrome is asked more
        let mock = spawn_recording_mock().await;
        mock.respond_with(
            "Page.navigate",
            |_| json!({"frameId": "F1", "loaderId": "L1"}),
        );
        let mut left = document_of("L1", "http://127.0.0.1:8/left", 200);
        left.pop();
        left.push(("Page.frameStoppedLoading", json!({"frameId": "F1"})));
        fire_events_after(mock, "Page.navigate", left);
        let kept = json!({"id": "F1", "loaderId": "L0", "url": "http://127.0.0.1:8/kept"});
        mock.respond_with("Page.getFrameTree", move |_| {
            let asked = mock.commands_named("Page.getFrameTree");
            let session = asked.last().and_then(|asked| asked.session_id.clone());
            let shown = json!({"frame": kept, "type": "BackForwardCacheRestore"});
            mock.emit("Page.frameNavigated", shown, session.as_deref());
            json!({"frameTree": {"frame": kept}})
        });
        let handler = mock_handler(mock.http_port);
        // When navigate loads it
        let args = json!({"url": "http://127.0.0.1:8/left"});
        let reply = NavigateTool::handle(call("navigate", args), &handler)
            .await
            .unwrap();
        // Then the reply names the other
        let body = body(&reply);
        assert_eq!(body["url"], "http://127.0.0.1:8/kept", "{body}");
        assert_eq!(body["browser"]["loaderId"], "L0", "{body}");
        assert!(body.get("notes").is_none(), "{body}");
    }

    /// A move back to a page the back-forward cache kept for longer than the
    /// tab's log keeps a navigation has the status the page itself tells: it
    /// had none, after 0.5 s, from the third move back on.
    #[tokio::test]
    async fn a_page_kept_longer_than_the_log_has_its_status() {
        for (told, status) in [(json!(404), json!(404)), (json!(null), json!(null))] {
            // Given an entry whose page Chrome kept, its request not logged
            let mock = spawn_recording_mock().await;
            let urls = ["http://127.0.0.1:8/kept", "http://127.0.0.1:8/two"];
            entries_of(mock, 1, urls);
            let frame = json!({"id": "F1", "loaderId": "L0", "url": urls[0]});
            let shown = json!({"frame": frame, "type": "BackForwardCacheRestore"});
            fire_events_after(
                mock,
                "Page.navigateToHistoryEntry",
                vec![("Page.frameNavigated", shown)],
            );
            mock.respond_with("Runtime.evaluate", move |params| {
                let asked = params["expression"].as_str().unwrap_or_default();
                let page = json!([urls[0], told]);
                let value = match asked == crate::util::js::DOCUMENT_STATUS {
                    true => page,
                    false => json!(true),
                };
                json!({"result": {"result": {"type": "object", "value": value}}})
            });
            let handler = mock_handler(mock.http_port);
            // When the tab goes back to it
            let back = json!({"history": "back"});
            let reply = NavigateTool::handle(call("navigate", back), &handler)
                .await
                .unwrap();
            // Then the reply has the page's word, with its note
            let body = body(&reply);
            assert_eq!(body["url"], urls[0], "{body}");
            assert_eq!(body["status"], status, "{body}");
            assert_eq!(body.get("notes").is_some(), !status.is_null(), "{body}");
        }
    }

    /// AUD-EV-11: an error status with an empty body is a navigation that
    /// reached the server (Chrome reports ERR_HTTP_RESPONSE_CODE_FAILURE and
    /// shows its own page; Firefox shows the empty page).
    #[tokio::test]
    async fn empty_error_page_is_reported_with_its_status() {
        // Given a server answering 500 with no body
        let mock = spawn_recording_mock().await;
        mock.respond_with("Page.navigate", |_| {
            json!({"frameId": "F1", "loaderId": "L1", "errorText": "net::ERR_HTTP_RESPONSE_CODE_FAILURE"})
        });
        committed_url(mock, "http://127.0.0.1:8/page");
        fire_events_after(mock, "Page.navigate", document_events(500));
        let handler = mock_handler(mock.http_port);
        // When navigate runs
        let args = json!({"url": "http://127.0.0.1:8/page"});
        let reply = NavigateTool::handle(call("navigate", args), &handler)
            .await
            .unwrap();
        // Then it succeeds with the status
        let body = body(&reply);
        assert_eq!(body["status"], 500, "{body}");
        assert_eq!(body["notes"][0], "the server answered HTTP 500");
    }

    /// AUD-EV-21: a URL the browser downloads fails, saying so (same on Firefox).
    #[tokio::test]
    async fn download_fails_saying_so() {
        let mock = spawn_recording_mock().await;
        mock.respond_with("Page.navigate", |_| {
            json!({"frameId": "F1", "loaderId": "L1", "errorText": "net::ERR_ABORTED", "isDownload": true})
        });
        let handler = mock_handler(mock.http_port);
        let args = json!({"url": "http://127.0.0.1:8/a.bin"});
        let error = NavigateTool::handle(call("navigate", args), &handler)
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("Navigation failed: {DOWNLOAD} (http://127.0.0.1:8/a.bin)")
        );
    }

    /// ISSUE-50: a page behind HTTP authentication fails saying so, with
    /// its challenge from the logged response (Chrome only said
    /// net::ERR_INVALID_AUTH_CREDENTIALS).
    #[tokio::test]
    async fn authentication_fails_saying_so() {
        // Given a page answering 401 with a Basic challenge
        let mock = spawn_recording_mock().await;
        let url = "http://127.0.0.1:8/auth";
        mock.respond_with("Page.navigate", |_| {
            json!({"frameId": "F1", "loaderId": "L1", "errorText": "net::ERR_INVALID_AUTH_CREDENTIALS"})
        });
        let headers = json!({"WWW-Authenticate": "Basic realm=\"bench\""});
        fire_events_after(
            mock,
            "Page.navigate",
            vec![
                (
                    "Network.requestWillBeSent",
                    json!({"requestId": "L1", "loaderId": "L1", "type": "Document", "request": {"url": url, "method": "GET", "headers": {}}}),
                ),
                (
                    "Network.responseReceived",
                    json!({"requestId": "L1", "loaderId": "L1", "type": "Document", "response": {"url": url, "status": 401, "statusText": "Unauthorized", "headers": headers}}),
                ),
            ],
        );
        let handler = mock_handler(mock.http_port);
        // When navigate runs, Then it names the authentication
        let error = NavigateTool::handle(call("navigate", json!({"url": url})), &handler)
            .await
            .unwrap_err()
            .to_string();
        let expected = crate::handler::navigation::auth_required(Some("Basic realm=\"bench\""));
        assert_eq!(error, format!("Navigation failed: {expected} ({url})"));
    }

    /// #387: a proxy's 407 fails as the proxy's, with its challenge, also
    /// when Chrome loaded it (`enable_proxy_auth` gave credentials it
    /// rejected): the error was the page's, or none.
    #[tokio::test]
    async fn a_proxy_asking_for_credentials_is_named() {
        let challenge = "Basic realm=\"corp\"";
        for error_text in [Some("net::ERR_INVALID_AUTH_CREDENTIALS"), None] {
            // Given a proxy answering 407, which Chrome fails or shows
            let mock = spawn_recording_mock().await;
            mock.respond_with(
                "Page.navigate",
                move |_| json!({"frameId": "F1", "loaderId": "L1", "errorText": error_text}),
            );
            committed_url(mock, "http://127.0.0.1:8/page");
            let mut events = document_events(407);
            events[1].1["response"]["headers"] = json!({"Proxy-Authenticate": challenge});
            fire_events_after(mock, "Page.navigate", events);
            let handler = mock_handler(mock.http_port);
            // When navigate runs
            let url = "http://127.0.0.1:8/page";
            let error = NavigateTool::handle(call("navigate", json!({"url": url})), &handler)
                .await
                .unwrap_err()
                .to_string();
            // Then the proxy is named
            let expected = crate::handler::navigation::proxy_auth_required(Some(challenge));
            assert_eq!(error, format!("Navigation failed: {expected} ({url})"));
        }
    }

    /// #303: a loaded 401 fails as asking for a login only when a header
    /// line starts with a challenge Chrome answers with one (Chrome reads
    /// the first challenge of each line): with a Bearer challenge, or one
    /// put after it on its line, it is a page with its status.
    #[tokio::test]
    async fn only_a_login_challenge_fails_a_loaded_401() {
        for (challenge, fails) in [
            ("Bearer realm=\"api\", error=\"invalid_token\"", false),
            ("Negotiate", false),
            ("Bearer realm=\"api\", Basic realm=\"c\"", false),
            ("Bearer realm=\"api\"\nBasic realm=\"c\"", true),
            ("Digest realm=\"c\", nonce=\"n\"", true),
        ] {
            // Given a page Chrome loaded although it answered 401 with it
            let mock = spawn_recording_mock().await;
            mock.respond_with(
                "Page.navigate",
                |_| json!({"frameId": "F1", "loaderId": "L1"}),
            );
            committed_url(mock, "http://127.0.0.1:8/page");
            let mut events = document_events(401);
            events[1].1["response"]["headers"] = json!({"WWW-Authenticate": challenge});
            fire_events_after(mock, "Page.navigate", events);
            let handler = mock_handler(mock.http_port);
            // When navigate runs
            let args = json!({"url": "http://127.0.0.1:8/page"});
            let reply = NavigateTool::handle(call("navigate", args), &handler).await;
            // Then only a login challenge fails it; else the status is noted
            match reply {
                Ok(reply) => {
                    assert!(!fails, "{challenge}");
                    assert_eq!(body(&reply)["status"], 401, "{challenge}");
                }
                Err(error) => {
                    assert!(fails, "{challenge}: {error}");
                    assert!(error.to_string().contains("asks for HTTP authentication"));
                }
            }
        }
    }

    /// NAV-03: a network error fails the call (Chrome reports it inside a
    /// successful Page.navigate reply).
    #[tokio::test]
    async fn unknown_host_fails_navigation() {
        // Given a host Chrome cannot resolve
        let mock = spawn_recording_mock().await;
        mock.respond_with("Page.navigate", |_| {
            json!({"frameId": "F1", "loaderId": "L1", "errorText": "net::ERR_NAME_NOT_RESOLVED"})
        });
        let handler = mock_handler(mock.http_port);
        // When navigate runs
        let args = json!({"url": "http://nonexistent-host.invalid/"});
        let error = NavigateTool::handle(call("navigate", args), &handler)
            .await
            .unwrap_err();
        // Then it fails with the network error and the URL
        assert_eq!(
            error.to_string(),
            "Navigation failed: net::ERR_NAME_NOT_RESOLVED (http://nonexistent-host.invalid/)"
        );
    }

    #[tokio::test]
    async fn test_navigate_handle() {
        let port = spawn_mock_chrome_server().await;

        let mut handler = McpHandler::new_test();
        Arc::get_mut(&mut handler.default_session)
            .unwrap()
            .chrome_manager = Arc::new(Mutex::new(MockChromeManager::new(port)));

        let params: CallToolRequestParams = serde_json::from_value(json!({
            "name": "navigate",
            "arguments": {
                "url": "https://example.com"
            }
        }))
        .unwrap();

        let result = NavigateTool::handle(params, &handler).await;
        assert!(result.is_ok(), "Handle should succeed: {:?}", result.err());

        let call_result = result.unwrap();
        assert!(!call_result.content.is_empty());
        let content_str = format!("{:?}", call_result.content);
        assert!(
            content_str.contains("Navigated to https://example.com"),
            "Content didn't match: {}",
            content_str
        );
    }

    #[tokio::test]
    async fn test_navigate_local_only_restriction() {
        let mut handler = McpHandler::new_test();
        handler.flags.local = true;

        let params: CallToolRequestParams = serde_json::from_value(json!({
            "name": "navigate",
            "arguments": {
                "url": "https://google.com"
            }
        }))
        .unwrap();

        let result = NavigateTool::handle(params, &handler).await;
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(
            err.to_string()
                .contains("Navigation to 'https://google.com' is blocked")
        );

        // Test with local address
        let params_local: CallToolRequestParams = serde_json::from_value(json!({
            "name": "navigate",
            "arguments": {
                "url": "http://localhost:3000"
            }
        }))
        .unwrap();

        let port = spawn_mock_chrome_server().await;
        let mut handler_local = McpHandler::new_test_with_port(port);
        handler_local.flags.local = true;

        let result_local = NavigateTool::handle(params_local, &handler_local).await;
        assert!(
            result_local.is_ok(),
            "Local navigation should succeed: {:?}",
            result_local.err()
        );
    }

    #[tokio::test]
    async fn test_navigate_local_only_addresses() {
        use crate::handler::cdp_domains::tests::{fire_events_after, spawn_recording_mock};
        let mut handler = McpHandler::new_test();
        handler.flags.local = true;
        let mock = spawn_recording_mock().await;
        Arc::get_mut(&mut handler.default_session)
            .unwrap()
            .chrome_manager = Arc::new(Mutex::new(MockChromeManager::new(mock.http_port)));

        let local_urls = vec![
            "http://127.0.0.1:8080",
            "http://localhost:5173",
            "http://192.168.1.50/index.html",
            "http://myapp.local/",
        ];

        for url in local_urls {
            // The mock's navigations have no loader: same-document ones.
            let moved = json!({"url": url});
            fire_events_after(
                mock,
                "Page.navigate",
                vec![("Page.navigatedWithinDocument", moved)],
            );
            let params: CallToolRequestParams = serde_json::from_value(json!({
                "name": "navigate",
                "arguments": {
                    "url": url
                }
            }))
            .unwrap();
            let result = NavigateTool::handle(params, &handler).await;
            assert!(result.is_ok(), "URL {} should be allowed", url);
        }

        let blocked_urls = vec![
            "https://github.com",
            "http://10.0.0.1", // Currently not in my list, following prompt's specific list
            "http://1.1.1.1",
        ];

        for url in blocked_urls {
            let params: CallToolRequestParams = serde_json::from_value(json!({
                "name": "navigate",
                "arguments": {
                    "url": url
                }
            }))
            .unwrap();
            let result = NavigateTool::handle(params, &handler).await;
            assert!(result.is_err(), "URL {} should be blocked", url);
        }
    }

    #[tokio::test]
    async fn test_navigate_cookie_import_disabled_by_default() {
        let handler = McpHandler::new_test();

        let params: CallToolRequestParams = serde_json::from_value(json!({
            "name": "navigate",
            "arguments": {
                "url": "https://example.com",
                "copy_cookies": true
            }
        }))
        .unwrap();

        let result = NavigateTool::handle(params, &handler).await;
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(err.to_string().contains("Cookie import is disabled"));
    }

    #[tokio::test]
    async fn test_navigate_cookie_import_user_profile_error() {
        let mut handler = McpHandler::new_test();
        handler.flags.allow_cookie_import = true;
        handler.base_params.browser.user_profile = true;

        let params: CallToolRequestParams = serde_json::from_value(json!({
            "name": "navigate",
            "arguments": {
                "url": "https://example.com",
                "copy_cookies": true
            }
        }))
        .unwrap();

        let result = NavigateTool::handle(params, &handler).await;
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(
            err.to_string()
                .contains("redundant when running in --user-profile mode")
        );
    }

    /// TOL-08: Protocol replies are returned as JSON, not Rust Debug.
    #[tokio::test]
    async fn protocol_replies_are_json() {
        // Given a browser (mock) answering Page.navigate
        let port = spawn_mock_chrome_server().await;
        let mut handler = McpHandler::new_test();
        Arc::get_mut(&mut handler.default_session)
            .unwrap()
            .chrome_manager = Arc::new(Mutex::new(MockChromeManager::new(port)));
        // When navigate is called
        let params: CallToolRequestParams = serde_json::from_value(
            json!({"name": "navigate", "arguments": {"url": "https://example.com"}}),
        )
        .unwrap();
        let result = NavigateTool::handle(params, &handler).await.unwrap();
        // Then the text is the prefix followed by a JSON object
        let text = result.content[0].as_text_content().unwrap().text.clone();
        let (prefix, body) = text.split_once('\n').unwrap();
        assert_eq!(prefix, "Navigated to https://example.com.");
        assert!(
            serde_json::from_str::<serde_json::Value>(body)
                .unwrap()
                .is_object()
        );
        assert!(!text.contains("WsResponse"));
    }
}
