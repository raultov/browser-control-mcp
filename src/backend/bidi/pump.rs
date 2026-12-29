//! The single event pump of a Firefox instance (specs D34): one global
//! subscription, every event routed by browsing context into the state of
//! the tab that owns it (iframes included).

use super::session::FirefoxTabs;
use crate::handler::NetworkRequest;
use crate::handler::cdp_domains::log::{ConsoleMessage, bare_call_text, format};
use crate::util::json::{opt_string, str_field, string_or_empty};
use crate::util::sync::{read, write};
use bidi_browser_lite::{BrowserClient, WsResponse};
use serde_json::{Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use tokio::sync::broadcast::{self, error::RecvError};

/// The events the pump subscribes to.
pub(crate) const EVENTS: &[&str] = &[
    "browsingContext.contextCreated",
    "browsingContext.contextDestroyed",
    "browsingContext.navigationStarted",
    "browsingContext.navigationCommitted",
    "browsingContext.load",
    "browsingContext.userPromptOpened",
    "browsingContext.userPromptClosed",
    "log.entryAdded",
    "network.beforeRequestSent",
    "network.responseStarted",
    "network.responseCompleted",
    "network.fetchError",
];

/// Events subscribed when Firefox knows them: an older one refuses the
/// whole subscription that names them, which is then made without.
pub(crate) const OPTIONAL_EVENTS: &[&str] = &[
    "browsingContext.downloadWillBegin",
    "browsingContext.downloadEnd",
    "browsingContext.historyUpdated",
    "browsingContext.fragmentNavigated",
    "input.fileDialogOpened",
    "network.authRequired",
];

/// What the pump shares with its session.
#[derive(Clone)]
pub(crate) struct PumpState {
    pub(crate) tabs: Arc<RwLock<FirefoxTabs>>,
    pub(crate) lagged: Arc<AtomicU64>,
    pub(crate) custom_modules: Arc<RwLock<Vec<String>>>,
    /// The instance's downloads (#77).
    pub(crate) downloads: Arc<tokio::sync::Mutex<crate::handler::downloads::DownloadState>>,
    /// Watches the tabs the page opens, when Firefox has a debugger port.
    pub(crate) watcher: Option<Watcher>,
    /// The intercept closing the login prompts nobody sees, if there is one
    /// (`login_prompt.rs`).
    pub(crate) login_intercept: Option<String>,
}

/// Attaches the debugger of each tab the page opens (a popup, a
/// `target=_blank` link) as it opens, in a task of its own: watched only
/// once a tool read it, the tab's WebSocket frames and closes until then
/// were lost. The tasks are owned by `tasks`, which only the watcher holds
/// (never a task): they are aborted when the pump, and its state, go.
#[derive(Clone)]
pub(crate) struct Watcher {
    pub(crate) browser: Arc<bidi_browser_lite::Browser>,
    pub(crate) debuggers: Arc<super::debugger::Debuggers>,
    pub(crate) gates: Arc<super::debugger::AttachGates>,
    pub(crate) tasks:
        Arc<std::sync::Mutex<crate::handler::cdp_domains::event_pump::ListenerHandles>>,
}

impl Watcher {
    /// Starts watching the tab `id` (`tabs` holds it).
    fn watch(&self, tabs: &Arc<RwLock<super::session::FirefoxTabs>>, id: String) {
        let Some(tab) = read(tabs).tabs.get(&id).cloned() else {
            return;
        };
        // Not the watcher itself: a task holding `tasks` would keep its
        // owner, and itself, alive past the pump.
        let (browser, debuggers) = (self.browser.clone(), self.debuggers.clone());
        let (gates, tabs) = (self.gates.clone(), tabs.clone());
        self.own(tokio::spawn(async move {
            let watching = super::debugger::Watching {
                tabs: &tabs,
                debuggers: &debuggers,
                gates: &gates,
            };
            super::debugger::watch_tab_with(watching, &browser, (&id, &tab)).await;
        }));
    }

    /// Detaches the debuggers of the tabs that `tabs` no longer holds: one
    /// closed by its page leaves the others' service workers unheard until
    /// then (#392).
    fn closed(&self, tabs: &Arc<RwLock<super::session::FirefoxTabs>>) {
        let (debuggers, gates, tabs) = (self.debuggers.clone(), self.gates.clone(), tabs.clone());
        self.own(tokio::spawn(async move {
            let watching = super::debugger::Watching {
                tabs: &tabs,
                debuggers: &debuggers,
                gates: &gates,
            };
            super::debugger::prune(watching).await;
        }));
    }

    /// Keeps `task` until it ends, or the pump does.
    fn own(&self, task: tokio::task::JoinHandle<()>) {
        let mut tasks = self
            .tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        tasks.retain_running();
        tasks.push(task);
    }
}

/// Starts the pump task.
pub(crate) fn spawn(
    mut events: broadcast::Receiver<WsResponse>,
    client: BrowserClient,
    state: PumpState,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            match events.recv().await {
                Ok(event) => route(&event, &client, &state).await,
                Err(RecvError::Lagged(skipped)) => {
                    tracing::warn!(skipped, "Firefox event stream lagged");
                    state.lagged.fetch_add(skipped, Ordering::Relaxed);
                }
                Err(RecvError::Closed) => break,
            }
        }
    })
}

/// The context an event belongs to: `params.context`, or
/// `params.source.context` for `log.entryAdded` (spike H10).
pub(crate) fn event_context(params: &Value) -> Option<&str> {
    str_field(params, "context")
        .or_else(|| params.get("source").and_then(|s| str_field(s, "context")))
}

/// Routes one event into the owning tab's state, and into its custom
/// events when the agent subscribed to it (also the events the server
/// handles itself: ISSUE-71).
pub(crate) async fn route(event: &WsResponse, client: &BrowserClient, state: &PumpState) {
    let (Some(method), Some(params)) = (event.method.as_deref(), event.params.as_ref()) else {
        return;
    };
    // Read before the handler: it forgets a closed tab.
    let tab_lifecycle = is_tab_lifecycle(method, params, state);
    handle(method, params, client, state).await;
    on_custom(method, params, state, tab_lifecycle).await;
}

/// Whether `method` opens or closes a tab (a top-level context): an event
/// about the browser's tabs rather than a page's, kept on the active tab.
fn is_tab_lifecycle(method: &str, params: &Value, state: &PumpState) -> bool {
    match method {
        "browsingContext.contextCreated" => {
            str_field(params, "parent").is_none()
                && str_field(params, "context").is_some_and(super::session::is_tab_id)
        }
        "browsingContext.contextDestroyed" => str_field(params, "context").is_some_and(|c| {
            read(&state.tabs)
                .tabs
                .values()
                .any(|t| t.tab.context_id() == c)
        }),
        _ => false,
    }
}

/// The server's own handling of an event.
async fn handle(method: &str, params: &Value, client: &BrowserClient, state: &PumpState) {
    match method {
        _ if method.starts_with("browsingContext.") => {
            on_browsing_context(method, params, client, state).await;
        }
        "input.fileDialogOpened" => on_file_dialog(params, state).await,
        "log.entryAdded" => on_log(params, state).await,
        _ if method.starts_with("network.") => {
            if let Some(network) = tab_part(state, params, |t| t.network.clone()) {
                let mut network = network.lock().await;
                on_network(method, params, &mut network);
                if method == "network.authRequired" {
                    on_login(params, state.login_intercept.as_deref(), &mut network);
                }
            }
        }
        _ => {}
    }
}

/// Notes the login the navigation of `params` asks for: Firefox shows its
/// prompt and the navigation waits, or the server's intercept `own` closes
/// it (`navigate` ends on both, see `tools::unless_auth`), unless it is a
/// proxy's and another intercept holds it, `enable_proxy_auth`'s, which
/// answers it (#387).
fn on_login(params: &Value, own: Option<&str>, network: &mut crate::handler::NetworkState) {
    use crate::handler::navigation::{LoginAnswer, PROXY_ASKS};
    let request = params.pointer("/request/request").and_then(Value::as_str);
    let (Some(id), Some(_)) = (request, str_field(params, "navigation")) else {
        return;
    };
    let status = params.pointer("/response/status").and_then(Value::as_i64);
    let answer = if own.is_some_and(|own| super::login_prompt::held_alone(params, own)) {
        LoginAnswer::Closed
    } else if status == Some(PROXY_ASKS) && params["isBlocked"] == true {
        LoginAnswer::ProxyAuth
    } else {
        LoginAnswer::Prompt
    };
    network.note_auth(id, answer);
}

/// The server's own handling of a `browsingContext` event.
async fn on_browsing_context(
    method: &str,
    params: &Value,
    client: &BrowserClient,
    state: &PumpState,
) {
    match method {
        "browsingContext.contextCreated" => on_context_created(params, client, state).await,
        "browsingContext.contextDestroyed" => on_context_destroyed(params, state).await,
        "browsingContext.navigationStarted"
        | "browsingContext.navigationCommitted"
        | "browsingContext.load" => on_navigation(method, params, state).await,
        "browsingContext.userPromptOpened" | "browsingContext.userPromptClosed" => {
            on_prompt(method, params, state).await;
        }
        "browsingContext.downloadWillBegin" => on_download(params, state).await,
        "browsingContext.downloadEnd" => on_download_end(params, state).await,
        "browsingContext.historyUpdated" | "browsingContext.fragmentNavigated" => {
            on_same_document(params, state).await;
        }
        _ => {}
    }
}

/// Keeps a console message in the tab owning the event's context; a
/// CORS block it reports marks the request (see [`cors_block`]).
async fn on_log(params: &Value, state: &PumpState) {
    if prints_nothing(params) {
        return;
    }
    let message = console_message(params);
    if let Some((url, reason)) = cors_block(&message.text)
        && let Some(network) = tab_part(state, params, |t| t.network.clone())
    {
        let error = format!("blocked by CORS: {reason}");
        network.lock().await.note_blocked(url, &error);
    }
    if let Some(log) = tab_part(state, params, |t| t.log.clone()) {
        log.lock().await.push_deduplicated(message);
    }
}

/// The URL and reason of Firefox's console error for a cross-origin
/// response the page may not read (`Cross-Origin Request Blocked: … the
/// remote resource at <URL>. (Reason: <reason>). …`): Firefox reports the
/// request answered, with its body, and says so nowhere else (ISSUE-78).
fn cors_block(text: &str) -> Option<(&str, &str)> {
    let rest = text.strip_prefix("Cross-Origin Request Blocked:")?;
    let (_, rest) = rest.split_once("remote resource at ")?;
    let (url, rest) = rest.split_once(". (Reason: ")?;
    let (reason, _) = rest.split_once(')')?;
    Some((url, reason))
}

/// Notes in the tab owning the event's context that a navigation became a
/// download (`navigate` then fails saying so), and records the download
/// (#77).
async fn on_download(params: &Value, state: &PumpState) {
    let url = string_or_empty(params, "url");
    let network = tab_part(state, params, |t| t.network.clone());
    if let (Some(navigation), Some(network)) = (str_field(params, "navigation"), network) {
        network.lock().await.note_download(navigation, &url);
    }
    let Some(id) = download_id(params) else {
        return;
    };
    let tab = event_context(params).and_then(|context| read(&state.tabs).tab_of(context));
    let name = str_field(params, "suggestedFilename").unwrap_or(id);
    let download = crate::handler::downloads::Download::begun(id, &url, name, tab);
    state.downloads.lock().await.begin(download);
}

/// A download's id: `download`, or the id of the navigation that became
/// one where Firefox names no download.
fn download_id(params: &Value) -> Option<&str> {
    str_field(params, "download").or_else(|| str_field(params, "navigation"))
}

/// Completes (with its file and size) or cancels a download that ended.
async fn on_download_end(params: &Value, state: &PumpState) {
    use crate::handler::downloads::DownloadStatus;
    let Some(id) = download_id(params) else {
        return;
    };
    let path = str_field(params, "filepath").map(std::path::PathBuf::from);
    // Firefox reports no size: the file's, when the server can see it.
    let size = match &path {
        Some(path) => tokio::fs::metadata(path).await.ok().map(|m| m.len()),
        None => None,
    };
    let mut downloads = state.downloads.lock().await;
    let Some(download) = downloads.get_mut(id) else {
        return;
    };
    if str_field(params, "status") == Some("complete") {
        download.state = DownloadStatus::Completed;
        download.path = path;
        download.received_bytes = size;
        download.total_bytes = size;
    } else {
        download.state = DownloadStatus::Canceled;
    }
}

/// Counts a file chooser the tab's page opened (ISSUE-81).
async fn on_file_dialog(params: &Value, state: &PumpState) {
    if let Some(dialog) = tab_part(state, params, |t| t.dialog.clone()) {
        let mut dialog = dialog.lock().await;
        dialog.file_choosers += 1;
        dialog.chooser_multiple = params["multiple"].as_bool() == Some(true);
    }
}

/// A same-document navigation (history API, fragment) of a tab: its URL
/// and its log follow it (ISSUE-81); an iframe's is not the tab's.
async fn on_same_document(params: &Value, state: &PumpState) {
    let (Some(context), Some(url)) = (str_field(params, "context"), str_field(params, "url"))
    else {
        return;
    };
    let log = {
        let mut tabs = write(&state.tabs);
        let Some(id) = tabs.tab_of(context) else {
            return;
        };
        let Some(tab) = tabs
            .tabs
            .get_mut(&id)
            .filter(|t| t.tab.context_id() == context)
        else {
            return;
        };
        tab.url = url.to_string();
        tab.log.clone()
    };
    log.lock().await.note_same_document(url);
}

/// Keeps the open JavaScript dialog of the tab owning the event's context.
async fn on_prompt(method: &str, params: &Value, state: &PumpState) {
    if let Some(dialog) = tab_part(state, params, |t| t.dialog.clone()) {
        let opened = (method == "browsingContext.userPromptOpened")
            .then(|| crate::handler::dialogs::OpenDialog::from_firefox(params));
        dialog.lock().await.announced(opened);
    }
}

/// A piece of the state of the tab owning the event's context.
fn tab_part<T>(
    state: &PumpState,
    params: &Value,
    pick: impl Fn(&super::session::FirefoxTab) -> T,
) -> Option<T> {
    let tabs = read(&state.tabs);
    let id = tabs.tab_of(event_context(params)?)?;
    tabs.tabs.get(&id).map(pick)
}

async fn on_context_created(params: &Value, client: &BrowserClient, state: &PumpState) {
    let Some(context) = str_field(params, "context") else {
        return;
    };
    match str_field(params, "parent") {
        Some(parent) => {
            write(&state.tabs)
                .parents
                .insert(context.to_string(), parent.to_string());
        }
        None if !super::session::is_tab_id(context) => {}
        None => {
            // A tab opened by the page (or by `open_tab`, which dedupes).
            if let Ok(tab) = client.attach(context).await {
                let url = string_or_empty(params, "url");
                let user_context = str_field(params, "userContext");
                let adopted = write(&state.tabs).adopt(tab, &url, user_context);
                if let (Some(id), Some(watcher)) = (adopted, &state.watcher) {
                    watcher.watch(&state.tabs, id);
                }
            }
        }
    }
}

/// The tab whose page (not one of its iframes) the navigation event
/// `params` is about, its URL updated to the event's.
fn navigated_tab(params: &Value, state: &PumpState) -> Option<super::session::FirefoxTab> {
    let context = str_field(params, "context")?;
    let mut tabs = write(&state.tabs);
    let id = tabs.tab_of(context)?;
    let tab = tabs.tabs.get_mut(&id)?;
    if tab.tab.context_id() != context {
        return None; // an iframe navigating: not a new page
    }
    if let Some(url) = str_field(params, "url") {
        tab.url = url.to_string();
    }
    Some(tab.clone())
}

async fn on_navigation(method: &str, params: &Value, state: &PumpState) {
    let Some(tab) = navigated_tab(params, state) else {
        return;
    };
    if method != "browsingContext.load"
        && let Some(url) = str_field(params, "url")
    {
        grant_position(&tab, url).await;
    }
    let super::session::FirefoxTab { network, log, .. } = tab;
    follow_navigation(method, params, &mut *network.lock().await);
    match method {
        "browsingContext.navigationStarted" => {
            let at = params.get("timestamp").and_then(Value::as_f64);
            let (navigation, url) = (str_field(params, "navigation"), str_field(params, "url"));
            if let (Some(navigation), Some(at), Some(url)) = (navigation, at, url) {
                log.lock().await.on_navigation_started(navigation, at, url);
            }
        }
        // The final URL (after redirects) of a new document; fragment and
        // history navigations have their own events.
        "browsingContext.navigationCommitted" => {
            if let Some(url) = str_field(params, "url") {
                let at = params.get("timestamp").and_then(Value::as_f64);
                let navigation = str_field(params, "navigation");
                log.lock()
                    .await
                    .on_navigation_committed(url, navigation, at);
            }
        }
        _ => {}
    }
}

/// Starts a navigation's requests as it starts, and makes them the current
/// ones once its document is shown, by its commit or its load (#356: a
/// 204 or a download starts a navigation, and commits none).
fn follow_navigation(method: &str, params: &Value, network: &mut crate::handler::NetworkState) {
    match (method, str_field(params, "navigation")) {
        ("browsingContext.navigationStarted", Some(navigation)) => {
            network.start_navigation(navigation);
        }
        ("browsingContext.navigationStarted", None) => network.split_after_navigation(None),
        (_, Some(navigation)) => network.show_navigation(navigation),
        (_, None) => {}
    }
}

/// Grants the geolocation permission to the origin of `url`, where the tab
/// is going or went, when `emulate` emulates a position and it was not
/// granted yet (#225): before the page runs, as the navigation starts, and
/// again where it ended after a redirect. Best effort: a failure is
/// logged, and the page asks.
async fn grant_position(tab: &super::session::FirefoxTab, url: &str) {
    let mut grants = tab.geolocation.lock().await;
    let Some(origin) = grants.admit(url) else {
        return;
    };
    let params = tab.geolocation_permission("granted", &origin);
    if super::page::command(&tab.tab, "permissions.setPermission", params)
        .await
        .is_err()
    {
        tracing::debug!(
            context = tab.tab.context_id(),
            "could not grant the emulated position"
        );
    }
}

/// `log.entryAdded` as the console message Chrome's tools report.
pub(crate) fn console_message(params: &Value) -> ConsoleMessage {
    let javascript = str_field(params, "type") == Some("javascript");
    let frame = params.pointer("/stackTrace/callFrames/0");
    // Code the debugger runs (a logpoint's console.log, #205) is in no
    // page script: no location, as on Chrome.
    let located = frame.filter(|f| str_field(f, "url") != Some(DEBUGGER_EVAL));
    // A script error always has the stack of the script that threw;
    // Firefox's own messages (a cookie rejected, a CSP report) have none
    // and are not uncaught exceptions (ISSUE-80).
    let source = match (javascript, frame.is_some()) {
        (true, true) => "exception",
        (true, false) => "other",
        (false, _) => "console-api",
    };
    ConsoleMessage {
        source: source.to_string(),
        level: if javascript {
            "error".to_string()
        } else {
            let method = str_field(params, "method").or_else(|| str_field(params, "level"));
            crate::handler::cdp_domains::log::canonical_level(method.unwrap_or_default())
        },
        text: match source {
            "exception" => format!("{}{}", console_text(params), bidi_stack(params)),
            _ => console_text(params),
        },
        timestamp: params
            .get("timestamp")
            .and_then(Value::as_f64)
            .unwrap_or(0.0),
        url: located.and_then(|f| opt_string(f, "url")),
        line_number: located
            .and_then(|f| f.get("lineNumber"))
            .and_then(Value::as_i64),
        channel: Default::default(),
        document: params
            .pointer("/source/realm")
            .and_then(Value::as_str)
            .map(str::to_string),
        uncaught: source == "exception",
        commit: 0,
        target_type: None,
    }
}

/// The stack of a script error BiDi reports, as Chrome writes it (#204:
/// the debugger port's watcher, which gives it otherwise, does not see a
/// frame's errors); BiDi counts lines and columns from 0.
fn bidi_stack(params: &Value) -> String {
    let frames = params
        .pointer("/stackTrace/callFrames")
        .and_then(Value::as_array);
    let number = |frame: &Value, key: &str| frame.get(key).and_then(Value::as_u64).unwrap_or(0) + 1;
    let frames = frames
        .into_iter()
        .flatten()
        .map(|frame| super::watch::StackFrame {
            function: str_field(frame, "functionName").unwrap_or_default(),
            url: str_field(frame, "url").unwrap_or_default(),
            line: number(frame, "lineNumber"),
            column: number(frame, "columnNumber"),
        });
    super::watch::v8_stack(frames)
}

/// The URL Firefox gives code its debugger evaluates (a breakpoint's
/// condition, so a logpoint's `console.log`).
const DEBUGGER_EVAL: &str = "debugger eval code";

/// The console arguments printed as Chrome previews them (Firefox's own
/// text says `Object(3)`), the format read as Chrome's console reads it
/// ([`format::call_text`]): Firefox has substituted it already, and what
/// it leaves (`%%` alone) reads as on Chrome.
fn args_text(params: &Value) -> Option<String> {
    let args = params.get("args")?.as_array()?;
    let shown = shown_args(args, &string_or_empty(params, "text"));
    let args: Vec<format::Arg> = args.iter().zip(shown).map(bidi_arg).collect();
    Some(format::call_text(&args))
}

/// Each argument as the console shows it: as [`bidi_value`] reads it, an
/// error or a date (which BiDi gives without its message or its local
/// text) as Firefox's text shows it when it is the only one, else as
/// Chrome describes it. #347: one such argument made the whole call
/// Firefox's text, which writes an object as `Object(1)`.
fn shown_args(args: &[Value], text: &str) -> Vec<String> {
    let read: Vec<Option<String>> = args.iter().map(|arg| bidi_value(arg, true)).collect();
    let unread: Vec<usize> = (0..args.len()).filter(|&i| read[i].is_none()).collect();
    let cut = match unread.as_slice() {
        [only] => cut_from(text, args, *only),
        _ => None,
    };
    read.into_iter()
        .zip(args)
        .map(|(shown, arg)| {
            shown
                .or_else(|| cut.clone())
                .unwrap_or_else(|| described(arg))
        })
        .collect()
}

/// The part of Firefox's `text` that argument `index` of `args` is, told
/// by Firefox's own text for each other argument, one space apart; `None`
/// when one of those has no text known, or the text does not read so.
fn cut_from(text: &str, args: &[Value], index: usize) -> Option<String> {
    let own = |part: &[Value]| -> Option<String> {
        let texts: Option<Vec<String>> = part.iter().map(firefox_text).collect();
        texts.map(|texts| texts.join(" "))
    };
    let before = own(args.get(..index)?)?;
    let after = own(args.get(index + 1..)?)?;
    let rest = match index {
        0 => text,
        _ => text.strip_prefix(before.as_str())?.strip_prefix(' ')?,
    };
    let part = match index + 1 == args.len() {
        true => rest,
        false => rest.strip_suffix(after.as_str())?.strip_suffix(' ')?,
    };
    Some(part.to_string())
}

/// What Firefox's text of a console call writes for an argument, when
/// known (Firefox 162): a primitive as it is, an object or an array by its
/// size, a map or a set as Chrome describes it, and other kinds by their
/// BiDi name (`function`, `promise`).
fn firefox_text(arg: &Value) -> Option<String> {
    let value = arg.get("value");
    let count = || value.and_then(Value::as_array).map_or(0, Vec::len);
    let kind = str_field(arg, "type")?;
    match kind {
        "string" | "bigint" => value?.as_str().map(str::to_string),
        "number" => Some(match value? {
            Value::String(special) => special.clone(),
            other => format::js_number(other.as_f64()?),
        }),
        "boolean" | "null" | "undefined" => bidi_value(arg, true),
        "object" => Some(format!("Object({})", count())),
        "array" => Some(format!("Array({})", count())),
        "map" | "set" | "regexp" => Some(described(arg)),
        "function" | "symbol" | "promise" | "weakmap" | "typedarray" | "window" | "nodelist" => {
            Some(kind.to_string())
        }
        _ => None,
    }
}

/// A BiDi value BiDi gives without what the console shows of it, as Chrome
/// describes it (`Map(1)`, `Error`, `Promise`, a date's ISO text).
fn described(arg: &Value) -> String {
    let evaluation = super::remote_value::evaluation(arg);
    match (str_field(arg, "type"), evaluation.description.clone()) {
        (Some("date"), _) | (_, None) => evaluation.as_text(),
        (_, Some(description)) => description,
    }
}

/// A BiDi console argument, shown as `shown`, as a format reads it.
fn bidi_arg((arg, shown): (&Value, String)) -> format::Arg {
    let value = arg.get("value");
    let kind = str_field(arg, "type").unwrap_or_default();
    let string = value
        .and_then(Value::as_str)
        .filter(|_| kind == "string")
        .map(str::to_string);
    let number = match (kind, value) {
        ("number", Some(Value::String(special))) => format::special_number(special),
        ("number", Some(number)) => number.as_f64(),
        _ => None,
    };
    let description = match kind {
        "object" => "Object".to_string(),
        "array" => format!(
            "Array({})",
            value.and_then(Value::as_array).map_or(0, Vec::len)
        ),
        _ => string.clone().unwrap_or_else(|| shown.clone()),
    };
    format::Arg {
        shown,
        string,
        description,
        number,
    }
}

/// The console methods whose text Firefox writes (the count or the time
/// after the label), not their arguments (ISSUE-80).
const OWN_TEXT: [&str; 4] = ["count", "countReset", "timeEnd", "timeLog"];

/// The text of a `log.entryAdded`: its arguments as Chrome prints them,
/// except for `console.count` and the timers, whose arguments are only the
/// label: Firefox's text has the count or the time (ISSUE-80). A call made
/// without arguments is named as Chrome names it (`console.trace`, #259).
fn console_text(params: &Value) -> String {
    let method = str_field(params, "method").unwrap_or_default();
    if OWN_TEXT.contains(&method) {
        return string_or_empty(params, "text");
    }
    if is_bare_call(params) {
        return bare_call_text(method).unwrap_or_default();
    }
    args_text(params).unwrap_or_else(|| string_or_empty(params, "text"))
}

/// Whether a `log.entryAdded` is a console call made without arguments.
fn is_bare_call(params: &Value) -> bool {
    let args = params.get("args").and_then(Value::as_array);
    str_field(params, "type") == Some("console") && args.is_some_and(Vec::is_empty)
}

/// Whether a `log.entryAdded` is a console call that prints nothing
/// (`console.log()`): no message, as Chrome reports none (#259).
fn prints_nothing(params: &Value) -> bool {
    let method = str_field(params, "method").unwrap_or_default();
    is_bare_call(params) && !OWN_TEXT.contains(&method) && bare_call_text(method).is_none()
}

/// A BiDi remote value as the console prints it: at the top level strings
/// as is, objects and arrays previewed; inside a preview strings quoted and
/// objects and arrays by name, as Chrome's previews show them.
fn bidi_value(arg: &Value, top: bool) -> Option<String> {
    let value = arg.get("value");
    match str_field(arg, "type")? {
        "string" => {
            let text = value?.as_str()?;
            Some(if top {
                text.to_string()
            } else {
                crate::handler::cdp_domains::log::quoted(text)
            })
        }
        "number" | "boolean" => Some(match value? {
            // NaN, -0, Infinity and -Infinity come as strings.
            Value::String(special) => special.clone(),
            other => other.to_string(),
        }),
        "bigint" => Some(format!("{}n", value?.as_str()?)),
        "null" => Some("null".to_string()),
        "undefined" => Some("undefined".to_string()),
        "array" if top => bidi_array(value?),
        "object" if top => bidi_object(value?),
        "array" => Some(match value.and_then(Value::as_array) {
            Some(items) => format!("Array({})", items.len()),
            None => "Array".to_string(),
        }),
        "object" => Some("Object".to_string()),
        // Inside a preview, what BiDi does not serialize is described.
        _ if !top => Some(described(arg)),
        _ => None,
    }
}

/// A serialized array previewed: `[1, 2, 3]`.
fn bidi_array(items: &Value) -> Option<String> {
    let items: Option<Vec<String>> = items
        .as_array()?
        .iter()
        .map(|item| bidi_value(item, false))
        .collect();
    Some(crate::handler::cdp_domains::log::array_preview(
        items?, false,
    ))
}

/// A serialized object (`[[key, value], ...]`) previewed: `{n: 1}`.
fn bidi_object(pairs: &Value) -> Option<String> {
    let entries: Option<Vec<(String, String)>> = pairs
        .as_array()?
        .iter()
        .map(|pair| {
            let key = pair.get(0)?;
            let key = key
                .as_str()
                .map(str::to_string)
                .or_else(|| bidi_value(key, false))?;
            Some((key, bidi_value(pair.get(1)?, false)?))
        })
        .collect();
    Some(crate::handler::cdp_domains::log::object_preview(
        entries?, false,
    ))
}

/// BiDi headers `[{name, value: {type, value}}]` as `{name: value}`; a
/// repeated header (several Set-Cookie) keeps every value, joined by
/// newlines as Chrome reports them.
fn headers(list: Option<&Value>) -> Option<Value> {
    let list = list?.as_array()?;
    let mut map = Map::new();
    for header in list {
        let Some(name) = str_field(header, "name") else {
            continue;
        };
        let value = header
            .get("value")
            .and_then(|v| str_field(v, "value"))
            .unwrap_or_default();
        let joined = match map.get(name).and_then(Value::as_str) {
            Some(before) => format!("{before}\n{value}"),
            None => value.to_string(),
        };
        map.insert(name.to_string(), Value::String(joined));
    }
    Some(Value::Object(map))
}

/// A request's `destination` (Fetch) or `initiatorType` (Resource Timing)
/// and the name Chrome's `Network.ResourceType` gives the same request,
/// so `get_network_logs` reads alike on both browsers.
const CHROME_TYPES: &[(&str, &str)] = &[
    ("document", "Document"),
    ("frame", "Document"),
    ("iframe", "Document"),
    ("embed", "Document"),
    ("object", "Document"),
    ("style", "Stylesheet"),
    ("script", "Script"),
    ("json", "Script"),
    ("worker", "Script"),
    ("sharedworker", "Script"),
    ("serviceworker", "Script"),
    ("audioworklet", "Script"),
    ("paintworklet", "Script"),
    ("image", "Image"),
    ("audio", "Media"),
    ("video", "Media"),
    ("track", "TextTrack"),
    ("font", "Font"),
    ("manifest", "Manifest"),
    ("report", "CSPViolationReport"),
    ("webidentity", "FedCM"),
    ("fetch", "Fetch"),
    ("xmlhttprequest", "XHR"),
    ("beacon", "Ping"),
    ("ping", "Ping"),
];

/// A BiDi request's type, as Chrome names it ([`CHROME_TYPES`]): from its
/// `destination` (`document`, `script`...), else its `initiatorType`
/// (`fetch`, `xmlhttprequest`), which a fetch or an XHR has with an empty
/// `destination` (ISSUE-78). One Firefox gives neither (an `EventSource`,
/// a beacon, a prefetch) has none; one not known is `Other`, as Chrome
/// calls what it does not sort.
pub(crate) fn resource_type(request: &Value) -> Option<String> {
    let non_empty = |key: &str| opt_string(request, key).filter(|value| !value.is_empty());
    let given = non_empty("destination").or_else(|| non_empty("initiatorType"))?;
    let chrome = CHROME_TYPES
        .iter()
        .find(|(firefox, _)| *firefox == given)
        .map_or("Other", |(_, chrome)| chrome);
    Some(chrome.to_string())
}

/// Who made `request`: the browser for an image no element of the page
/// asked for (no `initiatorType`), its favicon.
fn made_by(request: &Value) -> crate::handler::MadeBy {
    let initiator = opt_string(request, "initiatorType").filter(|kind| !kind.is_empty());
    match (opt_string(request, "destination").as_deref(), initiator) {
        (Some("image"), None) => crate::handler::MadeBy::Browser,
        _ => crate::handler::MadeBy::Page,
    }
}

/// Whether a request that carries a navigation is that navigation's
/// document. Firefox 161 also gives the request of an `<object>` or an
/// `<embed>` the navigation of the page it is in (#247), by its
/// `destination`; one without a destination is taken for the document.
pub(super) fn is_document(request: &Value) -> bool {
    !matches!(
        opt_string(request, "destination").as_deref(),
        Some("object" | "embed")
    )
}

/// Applies one `network.*` event to a tab's request log (spike H13).
pub(crate) fn on_network(method: &str, params: &Value, network: &mut crate::handler::NetworkState) {
    let Some(request) = params.get("request") else {
        return;
    };
    let Some(id) = str_field(request, "request") else {
        return;
    };
    if method == "network.beforeRequestSent" {
        if let Some(navigation) = str_field(params, "navigation").filter(|_| is_document(request)) {
            network.note_document(navigation.to_string(), id.to_string());
        }
        network.insert_request(
            id.to_string(),
            NetworkRequest {
                url: string_or_empty(request, "url"),
                method: string_or_empty(request, "method"),
                resource_type: resource_type(request),
                request_headers: headers(request.get("headers")),
                has_request_body: request.get("bodySize").and_then(Value::as_u64) > Some(0),
                made_by: made_by(request),
                ..Default::default()
            },
        );
        return;
    }
    let Some(entry) = network.find_request_mut(id) else {
        return;
    };
    if method == "network.fetchError" {
        entry.error = opt_string(params, "errorText");
        entry.finished = true;
        return;
    }
    if method == "network.responseCompleted" {
        entry.finished = true;
        entry.body_size = params["response"].get("bodySize").and_then(Value::as_u64);
    }
    if let Some(response) = params.get("response") {
        entry.response_status = response.get("status").and_then(Value::as_i64);
        entry.response_status_text = opt_string(response, "statusText");
        entry.response_headers = headers(response.get("headers"));
    }
}

/// Forgets a destroyed context; when it was a tab, the browser picked its
/// own front tab, so the active one is brought back to the front.
async fn on_context_destroyed(params: &Value, state: &PumpState) {
    let Some(context) = str_field(params, "context") else {
        return;
    };
    let closed = write(&state.tabs).remove_context(context);
    if closed.is_some() {
        if let Some(watcher) = &state.watcher {
            watcher.closed(&state.tabs);
        }
        super::session::tab_closed(&state.tabs, closed).await;
    }
}

/// Events of modules the agent subscribed to, kept per tab: the tab
/// owning their context; the active tab for a tab opening or closing
/// (`tab_lifecycle`) and for an event no tab owns (no context, such as
/// `script.realmDestroyed`, or a context already gone).
async fn on_custom(method: &str, params: &Value, state: &PumpState, tab_lifecycle: bool) {
    let module = method.split('.').next().unwrap_or_default();
    if !read(&state.custom_modules)
        .iter()
        .any(|m| m == module || m == method)
    {
        return;
    }
    let owner = match tab_lifecycle {
        true => None,
        false => tab_part(state, params, |t| t.custom.clone()),
    };
    let Some(custom) = owner.or_else(|| active_custom(state)) else {
        return;
    };
    crate::handler::cdp_domains::custom::push_event(&mut *custom.lock().await, method, params);
}

/// The active tab's custom events.
fn active_custom(
    state: &PumpState,
) -> Option<Arc<tokio::sync::Mutex<crate::handler::CustomState>>> {
    let tabs = read(&state.tabs);
    let active = tabs.active.as_ref()?;
    tabs.tabs.get(active).map(|t| t.custom.clone())
}

#[cfg(test)]
mod tests {
    use crate::handler::navigation::LoginAnswer;
    /// ISSUE-19: Firefox console arguments print as on Chrome (its own
    /// text says "Object(3) Array(3)"); an argument BiDi does not serialize
    /// (an error) keeps Firefox's text.
    #[test]
    fn console_arguments_print_as_on_chrome() {
        let events: Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/bidi/event-log-console-args.json"
        ))
        .unwrap();
        let first = console_message(&events[0]["params"]);
        assert_eq!(
            first.text,
            "hello from page {n: 1, s: 'x', nested: Object} [1, 2, 3] 42 null"
        );
        let location = (first.url.as_deref(), first.line_number);
        assert_eq!(location, (Some("http://127.0.0.1:8765/form.html"), Some(0)));
        assert_eq!(
            console_message(&events[2]["params"]).text,
            "Error: boom-error"
        );
    }

    /// #347 (Firefox): an object logged with an argument BiDi does not
    /// serialize (a Map, an Error) keeps its preview, the other argument
    /// read as Firefox shows it; #344: the format Firefox substituted reads
    /// as on Chrome (the events as Firefox 162 reported them).
    #[test]
    fn console_arguments_print_one_by_one() {
        // Given console calls mixing objects with a Map or Errors
        let events: Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/bidi/event-log-console-formats.json"
        ))
        .unwrap();
        // When they are read
        let texts: Vec<String> = events
            .as_array()
            .unwrap()
            .iter()
            .map(|params| console_message(params).text)
            .collect();
        // Then each argument keeps its own text
        assert_eq!(
            texts,
            [
                "{k: 'alpha7'} Map(0)",
                "{k: 'alpha7'} Error: e",
                "T2 {k1: 'alpha7', k2: 4242} Map(1) SENTINEL9",
                // (two errors cannot be told apart in Firefox's text)
                "Error Error {k: 1}",
                "{k: Object}",
                "Bob is 42 years",
                "obj  {a: 1}  end",
                "100%",
            ]
        );
    }

    /// #347: an argument is cut from Firefox's text only when that text
    /// reads as the other arguments' text around it.
    #[test]
    fn an_argument_is_cut_from_firefoxs_text_only_when_it_fits() {
        let string = |text: &str| json!({"type": "string", "value": text});
        let error = json!({"type": "error", "value": {}});
        let args = [string("a b"), error.clone(), string("c")];
        assert_eq!(
            cut_from("a b TypeError: x y c", &args, 1).as_deref(),
            Some("TypeError: x y")
        );
        assert_eq!(cut_from("something else", &args, 1), None);
        // An argument whose own text is not known leaves it described
        let node = json!({"type": "node", "value": {"localName": "div"}});
        assert_eq!(cut_from("div Error: e", &[node, error], 1), None);
    }

    use super::*;
    use crate::handler::chrome_instance::tab_registry::NewTab;
    use bidi_browser_lite::test_support::{MockBidi, MockBidiBehavior};
    use serde_json::json;

    fn event(method: &str, params: Value) -> WsResponse {
        serde_json::from_value(json!({"type": "event", "method": method, "params": params}))
            .unwrap()
    }

    /// A watch task the pump started is aborted when the pump's state (its
    /// watcher) goes: the task never holds the list that owns it, which
    /// kept it, its browser and the session's debuggers alive past a
    /// session's reset.
    #[tokio::test]
    async fn watch_tasks_end_with_the_watcher() {
        use super::super::test_support as ts;
        let mock = ts::firefox_with_debugger().await;
        let handler = ts::handler(&mock);
        let session = handler.firefox(None).await.unwrap();
        let browser = session.browser().await.unwrap();
        super::super::debugger::detach_all(&session).await;
        let watcher = Watcher {
            browser,
            debuggers: session.debuggers.clone(),
            gates: session.attach_gates.clone(),
            tasks: Arc::default(),
        };
        // Given a watch of tab-1 waiting at its attach gate
        let gate = super::super::debugger::attach_gate(&session.attach_gates, "tab-1");
        let held = gate.lock().await;
        watcher.watch(&session.tabs, "tab-1".into());
        let tasks = watcher.tasks.lock().unwrap().abort_handles();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(!tasks[0].is_finished());
        // When the watcher goes
        drop(watcher);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        // Then its task was aborted
        assert!(tasks[0].is_finished());
        drop(held);
        ts::stop(&handler).await;
    }

    /// A pump state with tab-1 on the mock's context "ctx-0".
    async fn one_tab(mock: &MockBidi) -> (BrowserClient, PumpState) {
        let client = BrowserClient::connect(
            &format!("127.0.0.1:{}", mock.port()),
            std::time::Duration::from_secs(5),
        )
        .await
        .unwrap();
        let state = PumpState {
            tabs: Default::default(),
            lagged: Default::default(),
            custom_modules: Default::default(),
            downloads: Default::default(),
            watcher: None,
            login_intercept: Some("own".into()),
        };
        let tab = client.attach("ctx-0").await.unwrap();
        write(&state.tabs)
            .register(tab, NewTab::new(None, "about:home"))
            .unwrap();
        (client, state)
    }

    fn fixture(text: &str, context: &str) -> Value {
        let text = text.replace("0eb3f315-4513-4c76-9af3-5d0ab1823fac", context);
        let value: Value = serde_json::from_str(&text).unwrap();
        value["params"].clone()
    }

    /// BID-07: Console events are routed by params.source.context.
    #[tokio::test]
    async fn console_routed_by_source_context() {
        let mock = MockBidi::start(MockBidiBehavior::Ready).await.unwrap();
        let (client, state) = one_tab(&mock).await;
        let params = fixture(
            include_str!("../../../tests/fixtures/bidi/event-log-console-probe.json"),
            "ctx-0",
        );
        route(&event("log.entryAdded", params), &client, &state).await;
        let log = read(&state.tabs).tabs["tab-1"].log.clone();
        let messages = log.lock().await.messages.clone();
        assert_eq!(messages.len(), 1);
        assert!(messages[0].text.contains("hello from probe"));
        assert_eq!(messages[0].source, "console-api");
    }

    /// #259 (Firefox): a console call made without arguments is named as
    /// Chrome names it (`console.trace`, `console.assert`), or, when it
    /// prints nothing (`console.log()`), is no message, as on Chrome; a
    /// call with arguments, and a bare counter, keep their text.
    #[test]
    fn bare_console_calls_read_as_on_chrome() {
        // Given console calls made without arguments, as Firefox reports them
        let bare = |method: &str, text: &str| {
            json!({"type": "console", "method": method, "level": "info", "text": text,
            "args": [], "source": {"realm": "r", "context": "c"}, "timestamp": 1})
        };
        // Then trace, assert and group are named, log prints nothing
        assert_eq!(console_message(&bare("trace", "")).text, "console.trace");
        assert_eq!(console_message(&bare("assert", "")).text, "console.assert");
        assert_eq!(console_message(&bare("group", "")).text, "console.group");
        assert!(!prints_nothing(&bare("trace", "")));
        assert!(prints_nothing(&bare("log", "")));
        assert!(prints_nothing(&bare("table", "")));
        // And a bare counter, a call with arguments and an error keep theirs
        assert!(!prints_nothing(&bare("count", "default: 1")));
        assert_eq!(
            console_message(&bare("count", "default: 1")).text,
            "default: 1"
        );
        let with_label = json!({"type": "console", "method": "trace", "level": "debug", "text": "T1",
            "args": [{"type": "string", "value": "T1"}], "source": {"realm": "r", "context": "c"}, "timestamp": 1});
        assert_eq!(console_message(&with_label).text, "T1");
        let error = json!({"type": "javascript", "level": "error", "text": "Error: x",
            "source": {"realm": "r", "context": "c"}, "timestamp": 1});
        assert!(!prints_nothing(&error));
    }

    /// ISSUE-80 (Firefox): `console.count` and `console.timeEnd` keep
    /// Firefox's text, with the count and the time (the arguments are only
    /// the label), so two counts are two messages; Firefox's own messages
    /// (a cookie rejected, a CSP report), a `javascript` entry with no
    /// stack, are not uncaught exceptions.
    #[test]
    fn counters_timers_and_browser_messages() {
        let entry = |method: &str, text: &str| {
            json!({"type": "console", "method": method, "level": "info", "text": text,
            "args": [{"type": "string", "value": "counter"}], "source": {"realm": "r", "context": "c"}, "timestamp": 1})
        };
        assert_eq!(
            console_message(&entry("count", "counter: 2")).text,
            "counter: 2"
        );
        assert_eq!(
            console_message(&entry("timeEnd", "timer-a: 3ms - timer ended")).text,
            "timer-a: 3ms - timer ended"
        );
        assert_eq!(console_message(&entry("log", "counter")).text, "counter");
        let cookie = json!({"type": "javascript", "level": "error", "text": "Cookie \u{201c}srv\u{201d} has been rejected", "source": {"realm": "r", "context": "c"}, "timestamp": 1});
        let cookie = console_message(&cookie);
        assert_eq!(
            (
                cookie.source.as_str(),
                cookie.level.as_str(),
                cookie.uncaught
            ),
            ("other", "error", false)
        );
        let thrown = json!({"type": "javascript", "level": "error", "text": "Error: x", "source": {"realm": "r", "context": "c"}, "timestamp": 1,
            "stackTrace": {"callFrames": [{"url": "http://a/", "lineNumber": 1, "columnNumber": 0, "functionName": ""}]}});
        let thrown = console_message(&thrown);
        // #210: an uncaught error, as BiDi says it
        assert_eq!(
            (thrown.source.as_str(), thrown.uncaught),
            ("exception", true)
        );
    }

    /// #204 (Firefox): a script error BiDi reports (a frame's, which the
    /// debugger port's watcher does not see) carries its stack as Chrome
    /// writes it, BiDi's 0-based lines and columns counted from 1, without
    /// Firefox's own frames.
    #[test]
    fn bidi_script_errors_carry_their_stack() {
        let frames = json!([
            {"functionName": "probeThrower", "url": "http://b/probe.html", "lineNumber": 29, "columnNumber": 47},
            {"functionName": "executeInRealm", "url": "chrome://remote/content/shared/Realm.sys.mjs", "lineNumber": 305, "columnNumber": 39},
            {"functionName": "", "url": "http://b/probe.html", "lineNumber": 21, "columnNumber": 16}]);
        let thrown = json!({"type": "javascript", "level": "error", "text": "Error: probe-throw FRAME",
            "timestamp": 1, "stackTrace": {"callFrames": frames}});
        let message = console_message(&thrown);
        assert_eq!(
            message.text,
            "Error: probe-throw FRAME\n    at probeThrower (http://b/probe.html:30:48)\n    at http://b/probe.html:22:17"
        );
        assert_eq!(
            (message.source.as_str(), message.line_number),
            ("exception", Some(29))
        );
    }

    /// #205 (Firefox): a logpoint's message, which Firefox writes from the
    /// debugger's own code (`debugger eval code`), has no location, as on
    /// Chrome: that place is in no page script.
    #[test]
    fn logpoint_messages_have_no_location() {
        let logged = json!({"type": "console", "method": "log", "level": "info", "text": "logpoint http://a/app2.js:1: i=0",
            "args": [{"type": "string", "value": "logpoint http://a/app2.js:1:"}, {"type": "string", "value": "i=0"}],
            "timestamp": 1, "stackTrace": {"callFrames": [{"url": "debugger eval code", "lineNumber": 0, "columnNumber": 0, "functionName": ""}]}});
        let message = console_message(&logged);
        assert_eq!((message.url, message.line_number), (None, None));
    }

    /// AUD-OB-02: `console.warn` is level `warning`, as on Chrome and as
    /// Firefox's own warnings (BiDi names the method `warn`).
    #[test]
    fn console_warn_is_level_warning() {
        let params = json!({"type": "console", "method": "warn", "level": "warn", "text": "w", "timestamp": 1});
        assert_eq!(console_message(&params).level, "warning");
        let params = json!({"type": "console", "method": "log", "level": "info", "text": "l", "timestamp": 1});
        assert_eq!(console_message(&params).level, "log");
    }

    /// BKD-08: tab events register and drop tabs.
    #[tokio::test]
    async fn tab_events_register_and_drop_tabs() {
        // Given one known tab
        let mock = MockBidi::start(MockBidiBehavior::Ready).await.unwrap();
        let (client, state) = one_tab(&mock).await;
        // When the page opens a top-level context
        let created = json!({"context": "ctx-7", "url": "http://127.0.0.1/"});
        route(
            &event("browsingContext.contextCreated", created),
            &client,
            &state,
        )
        .await;
        // Then it becomes a tab
        assert_eq!(read(&state.tabs).tabs.len(), 2);
        // And when it is destroyed, the tab goes away
        let destroyed = json!({"context": "ctx-7"});
        route(
            &event("browsingContext.contextDestroyed", destroyed),
            &client,
            &state,
        )
        .await;
        assert_eq!(read(&state.tabs).tabs.len(), 1);
    }

    /// A top-level context with a numeric id is not a tab: Firefox names
    /// so the static copies of a page's iframes it makes to print it
    /// (`save_pdf`), never reports them destroyed and refuses to close
    /// them. They were adopted as tabs that could not be closed, one per
    /// iframe per print, filling the instance's 16 tabs.
    #[tokio::test]
    async fn print_copies_of_iframes_are_not_tabs() {
        // Given one known tab
        let mock = MockBidi::start(MockBidiBehavior::Ready).await.unwrap();
        let (client, state) = one_tab(&mock).await;
        // When printing announces a top-level context with a numeric id
        let created = json!({"context": "15032385542", "parent": null, "url": "about:blank"});
        let created = event("browsingContext.contextCreated", created);
        route(&created, &client, &state).await;
        // Then it is neither a tab nor counted as one beyond the cap
        let tabs = read(&state.tabs);
        assert_eq!((tabs.tabs.len(), tabs.untracked), (1, 0));
        assert!(!is_tab_lifecycle(
            "browsingContext.contextCreated",
            &created.params.clone().unwrap_or_default(),
            &state
        ));
    }

    /// The methods in tab `id`'s custom buffer, in order.
    async fn custom_methods(state: &PumpState, id: &str) -> Vec<String> {
        let custom = read(&state.tabs).tabs[id].custom.clone();
        let events = custom.lock().await.events.clone();
        events.into_iter().map(|e| e.method).collect()
    }

    /// ISSUE-71 (Firefox): an event the agent subscribed to reaches
    /// get_custom_events even when the server handles it too; an event no
    /// tab owns (a tab opening or closing, a realm destroyed) goes to the
    /// active tab instead of being dropped.
    #[tokio::test]
    async fn subscribed_events_reach_the_custom_buffer() {
        // Given tab-1, active, and an agent subscribed to two modules
        let mock = MockBidi::start(MockBidiBehavior::Ready).await.unwrap();
        let (client, state) = one_tab(&mock).await;
        write(&state.custom_modules).extend(["browsingContext".into(), "script".into()]);
        // When tab-1 loads, a tab opens and closes, and a realm is destroyed
        let load =
            json!({"context": "ctx-0", "navigation": "n1", "timestamp": 1, "url": "http://a/"});
        let events = [
            ("browsingContext.load", load),
            (
                "browsingContext.contextCreated",
                json!({"context": "ctx-7", "url": "about:blank"}),
            ),
            (
                "browsingContext.contextDestroyed",
                json!({"context": "ctx-7"}),
            ),
            ("script.realmDestroyed", json!({"realm": "r1"})),
        ];
        for (method, params) in events {
            route(&event(method, params), &client, &state).await;
        }
        // Then the server handled them, and the agent sees them all on tab-1
        assert_eq!(read(&state.tabs).tabs["tab-1"].url, "http://a/");
        assert_eq!(read(&state.tabs).tabs.len(), 1);
        assert_eq!(
            custom_methods(&state, "tab-1").await,
            [
                "browsingContext.load",
                "browsingContext.contextCreated",
                "browsingContext.contextDestroyed",
                "script.realmDestroyed"
            ]
        );
    }

    /// BID-08 / BID-09: iframe events route to their tab; iframes are not tabs.
    #[tokio::test]
    async fn iframe_events_route_to_top_level() {
        let mock = MockBidi::start(MockBidiBehavior::Ready).await.unwrap();
        let (client, state) = one_tab(&mock).await;
        let created = json!({"context": "frame-1", "parent": "ctx-0", "url": "about:blank"});
        route(
            &event("browsingContext.contextCreated", created),
            &client,
            &state,
        )
        .await;
        assert_eq!(read(&state.tabs).tabs.len(), 1, "an iframe is not a tab");
        let params = fixture(
            include_str!("../../../tests/fixtures/bidi/event-before-request-sent.json"),
            "frame-1",
        );
        let params =
            serde_json::from_str::<Value>(&params.to_string().replace("17179869", "frame-1"))
                .unwrap();
        let mut params = params;
        params["context"] = json!("frame-1");
        route(&event("network.beforeRequestSent", params), &client, &state).await;
        let network = read(&state.tabs).tabs["tab-1"].network.clone();
        assert_eq!(network.lock().await.iter_all().len(), 1);
    }

    /// AUD-OB-14 (Firefox): only network.responseCompleted finishes a
    /// request (responseStarted only brings the headers).
    #[test]
    fn response_completed_finishes_the_request() {
        let mut network = crate::handler::NetworkState::default();
        let request =
            json!({"request": "R1", "url": "http://a/sse", "method": "GET", "headers": []});
        on_network(
            "network.beforeRequestSent",
            &json!({"request": request.clone()}),
            &mut network,
        );
        let answer = json!({"request": request, "response": {"status": 200, "headers": []}});
        on_network("network.responseStarted", &answer, &mut network);
        assert!(!network.find_request_mut("R1").unwrap().finished);
        on_network("network.responseCompleted", &answer, &mut network);
        assert!(network.find_request_mut("R1").unwrap().finished);
    }

    /// #278 (Firefox): a completed response has the size of its body
    /// (`bodySize`, as received: Firefox 161 gave 2 500 000 for a body sent
    /// in chunks without `Content-Length`); a started one has none yet.
    #[test]
    fn a_completed_response_has_the_size_of_its_body() {
        let mut network = crate::handler::NetworkState::default();
        let request =
            json!({"request": "R1", "url": "http://a/big", "method": "GET", "headers": []});
        on_network(
            "network.beforeRequestSent",
            &json!({"request": request.clone()}),
            &mut network,
        );
        let response = |size: u64| json!({"request": request.clone(), "response": {"status": 200, "headers": [], "bodySize": size}});
        on_network("network.responseStarted", &response(0), &mut network);
        assert_eq!(network.find_request_mut("R1").unwrap().body_size, None);
        on_network(
            "network.responseCompleted",
            &response(2500000),
            &mut network,
        );
        assert_eq!(
            network.find_request_mut("R1").unwrap().body_size,
            Some(2500000)
        );
    }

    /// #247 (Firefox 161): the request of an `<object>` or `<embed>`
    /// carries the navigation of the page it is in, and no event follows
    /// it: the page's document keeps its place (`navigate` lost the status
    /// of a page with an `<object>`), and the request stays pending.
    #[test]
    fn an_object_request_is_not_the_navigation_document() {
        // Given a page's document, answered 404
        let mut network = crate::handler::NetworkState::default();
        let sent = |id: &str, url: &str, destination: &str| {
            let request = json!({"request": id, "url": url, "method": "GET", "headers": [], "destination": destination});
            json!({"request": request, "navigation": "nav-1", "context": "top"})
        };
        let page = sent("R1", "http://a/page", "document");
        on_network("network.beforeRequestSent", &page, &mut network);
        let mut answer = page.clone();
        answer["response"] = json!({"status": 404, "headers": []});
        on_network("network.responseCompleted", &answer, &mut network);
        // When its <object> and <embed> are requested, with the page's navigation
        for (id, destination) in [("R2", "object"), ("R3", "embed")] {
            let inner = sent(id, "http://a/inner.html", destination);
            on_network("network.beforeRequestSent", &inner, &mut network);
        }
        // Then the navigation's document is still the page's
        let document = network.document("nav-1").unwrap();
        assert_eq!(
            (document.url.as_str(), document.response_status),
            ("http://a/page", Some(404))
        );
        // And the inner requests are listed, as documents, not finished
        let inner = network.find_request_mut("R2").unwrap();
        assert_eq!(inner.resource_type.as_deref(), Some("Document"));
        assert!(!inner.finished);
        // And an iframe's request is the document of its own navigation
        let mut frame = sent("R4", "http://a/frame.html", "iframe");
        frame["navigation"] = json!("nav-2");
        on_network("network.beforeRequestSent", &frame, &mut network);
        assert_eq!(
            network.document("nav-2").unwrap().url,
            "http://a/frame.html"
        );
    }

    /// ISSUE-78 (Firefox): each redirect hop keeps its status and
    /// `Location` (Firefox reuses the request id: a 302 `responseCompleted`,
    /// then a `beforeRequestSent` with `redirectCount` 1).
    #[test]
    fn redirect_hops_keep_status_and_location() {
        let mut network = crate::handler::NetworkState::default();
        let request = |url: &str| json!({"request": "R1", "url": url, "method": "GET", "headers": [], "destination": "", "initiatorType": "fetch"});
        let sent = |url: &str, count: u64| json!({"request": request(url), "redirectCount": count});
        let location =
            json!([{"name": "Location", "value": {"type": "string", "value": "/api/json"}}]);
        let hop = json!({"request": request("http://a/redirect"), "redirectCount": 0, "response": {"status": 302, "statusText": "Found", "headers": location}});
        on_network(
            "network.beforeRequestSent",
            &sent("http://a/redirect", 0),
            &mut network,
        );
        on_network("network.responseCompleted", &hop, &mut network);
        on_network(
            "network.beforeRequestSent",
            &sent("http://a/api/json", 1),
            &mut network,
        );
        let entry = network.find_request_mut("R1").unwrap().clone();
        assert_eq!(entry.url, "http://a/api/json");
        let expected = crate::handler::RedirectHop {
            url: "http://a/redirect".into(),
            status: Some(302),
            location: Some("/api/json".into()),
        };
        assert_eq!(entry.redirects, [expected]);
        assert_eq!((entry.response_status, entry.finished), (None, false));
    }

    /// #198 (Firefox): a redirect a mocked route gave keeps its status and
    /// `Location` in its hop: Firefox reports no response for a mocked
    /// one, so the hop takes what the route answered with.
    #[test]
    fn mocked_redirect_hops_keep_status_and_location() {
        let mut network = crate::handler::NetworkState::default();
        let request = |url: &str| json!({"request": "R1", "url": url, "method": "GET", "headers": [], "destination": "", "initiatorType": "fetch"});
        let sent = |url: &str, count: u64| json!({"request": request(url), "redirectCount": count});
        // (the route may note its response before the request is logged)
        let headers = [("location".to_string(), "/api/echo?via=r1".to_string())];
        network.note_mocked_response("R1", 302, &headers);
        on_network(
            "network.beforeRequestSent",
            &sent("http://a/r1", 0),
            &mut network,
        );
        on_network(
            "network.beforeRequestSent",
            &sent("http://a/api/echo?via=r1", 1),
            &mut network,
        );
        let entry = network.find_request_mut("R1").unwrap().clone();
        let expected = crate::handler::RedirectHop {
            url: "http://a/r1".into(),
            status: Some(302),
            location: Some("/api/echo?via=r1".into()),
        };
        assert_eq!(entry.redirects, [expected]);
    }

    /// ISSUE-78 (Firefox): a fetch or XHR has a resource type (its
    /// `initiatorType`; `destination` is empty), and a request with a body
    /// says so (`bodySize`), so the body is asked for.
    #[test]
    fn fetches_have_a_resource_type() {
        let mut network = crate::handler::NetworkState::default();
        let request = |id: &str, initiator: Value, size: u64| json!({"request": {"request": id, "url": "http://a/x", "method": "POST", "headers": [], "destination": "", "initiatorType": initiator, "bodySize": size}});
        on_network(
            "network.beforeRequestSent",
            &request("F", json!("fetch"), 7),
            &mut network,
        );
        on_network(
            "network.beforeRequestSent",
            &request("X", json!("xmlhttprequest"), 0),
            &mut network,
        );
        on_network(
            "network.beforeRequestSent",
            &request("B", Value::Null, 2),
            &mut network,
        );
        let mut kind = |id: &str| {
            let entry = network.find_request_mut(id).unwrap();
            (entry.resource_type.clone(), entry.has_request_body)
        };
        assert_eq!(kind("F"), (Some("Fetch".into()), true));
        assert_eq!(kind("X"), (Some("XHR".into()), false));
        assert_eq!(kind("B"), (None, true));
    }

    /// Firefox's favicon request (destination `image`, no `initiatorType`,
    /// as Firefox 162 sends it) is the browser's own, which an input action
    /// does not wait for; an image an element loads (`img`, `css`) is not.
    #[test]
    fn the_favicon_is_the_browsers_own_request() {
        let mut network = crate::handler::NetworkState::default();
        for (id, initiator) in [("F", Value::Null), ("I", json!("img")), ("C", json!("css"))] {
            let request = json!({"request": id, "url": "http://a/x", "method": "GET", "headers": [], "destination": "image", "initiatorType": initiator});
            on_network(
                "network.beforeRequestSent",
                &json!({"request": request}),
                &mut network,
            );
        }
        let mut own = |id: &str| {
            network.find_request_mut(id).unwrap().made_by == crate::handler::MadeBy::Browser
        };
        assert_eq!((own("F"), own("I"), own("C")), (true, false, false));
    }

    /// A Firefox request's type is named as Chrome names the same request
    /// (measured on Firefox 161 and Chrome 158, one page loading each kind):
    /// from its `destination`, else its `initiatorType`; one Firefox gives
    /// neither (an `EventSource`, a beacon, a prefetch) has none, and one
    /// not known is `Other`, as Chrome calls what it does not sort.
    #[test]
    fn firefox_types_are_chromes() {
        let kind = |destination: &str, initiator: Value| {
            resource_type(&json!({"destination": destination, "initiatorType": initiator}))
        };
        let measured = [
            ("document", "Document"),
            ("iframe", "Document"),
            ("object", "Document"),
            ("embed", "Document"),
            ("style", "Stylesheet"),
            ("script", "Script"),
            ("json", "Script"),
            ("worker", "Script"),
            ("image", "Image"),
            ("audio", "Media"),
            ("video", "Media"),
            ("track", "TextTrack"),
            ("font", "Font"),
        ];
        for (destination, chrome) in measured {
            assert_eq!(
                kind(destination, Value::Null).as_deref(),
                Some(chrome),
                "{destination}"
            );
        }
        assert_eq!(kind("", json!("fetch")).as_deref(), Some("Fetch"));
        assert_eq!(kind("", json!("xmlhttprequest")).as_deref(), Some("XHR"));
        assert_eq!(kind("", json!("link")).as_deref(), Some("Other"));
        assert_eq!(kind("", Value::Null), None);
    }

    /// ISSUE-78 (Firefox): Firefox answers a cross-origin request the page
    /// may not read with its status and body, and says so only in the
    /// console: that message marks the request as blocked.
    #[test]
    fn cors_console_errors_mark_the_request() {
        let text = "Cross-Origin Request Blocked: The Same Origin Policy disallows reading the remote resource at http://b/api/cors. (Reason: CORS header \u{2018}Access-Control-Allow-Origin\u{2019} missing). Status code: 200.";
        let (url, reason) = cors_block(text).unwrap();
        assert_eq!(url, "http://b/api/cors");
        assert_eq!(
            reason,
            "CORS header \u{2018}Access-Control-Allow-Origin\u{2019} missing"
        );
        assert_eq!(cors_block("Uncaught TypeError: x"), None);
        let mut network = crate::handler::NetworkState::default();
        let sent = json!({"request": {"request": "R1", "url": "http://b/api/cors", "method": "GET", "headers": []}});
        on_network("network.beforeRequestSent", &sent, &mut network);
        network.note_blocked(url, &format!("blocked by CORS: {reason}"));
        let entry = network.find_request_mut("R1").unwrap();
        assert_eq!(
            entry.error.as_deref(),
            Some(
                "blocked by CORS: CORS header \u{2018}Access-Control-Allow-Origin\u{2019} missing"
            )
        );
    }

    /// AUD-OB-17 (Firefox): repeated headers (several Set-Cookie) are kept,
    /// joined by newlines as Chrome does (only the last one was kept).
    #[test]
    fn repeated_headers_are_joined() {
        let header = |name: &str, value: &str| json!({"name": name, "value": {"type": "string", "value": value}});
        let list = json!([
            header("Set-Cookie", "a=1"),
            header("Content-Type", "text/html"),
            header("Set-Cookie", "b=2")
        ]);
        assert_eq!(
            headers(Some(&list)),
            Some(json!({"Set-Cookie": "a=1\nb=2", "Content-Type": "text/html"}))
        );
    }

    /// AUD-OB-07 (Firefox): a fetch error is the request's error, as on
    /// Chrome (it was put in the status text).
    #[test]
    fn fetch_error_is_the_request_error() {
        let mut network = crate::handler::NetworkState::default();
        let request =
            json!({"request": "R1", "url": "http://nope.invalid/", "method": "GET", "headers": []});
        on_network(
            "network.beforeRequestSent",
            &json!({"request": request.clone()}),
            &mut network,
        );
        let failed = json!({"request": request, "errorText": "NS_ERROR_UNKNOWN_HOST"});
        on_network("network.fetchError", &failed, &mut network);
        let entry = network.find_request_mut("R1").unwrap();
        assert_eq!(entry.error.as_deref(), Some("NS_ERROR_UNKNOWN_HOST"));
        assert_eq!(entry.response_status_text, None);
    }

    /// ISSUE-50: a navigation that asks for HTTP authentication is noted
    /// (with the request, whose response has the challenge); a request of
    /// a page script asking for it is not a navigation.
    #[tokio::test]
    async fn authentication_requests_are_noted() {
        let mock = MockBidi::start(MockBidiBehavior::Ready).await.unwrap();
        let (client, state) = one_tab(&mock).await;
        let response = json!({"status": 401, "headers": [{"name": "WWW-Authenticate", "value": {"type": "string", "value": "Basic realm=\"bench\""}}],
            "authChallenges": [{"scheme": "Basic", "realm": "bench"}]});
        for (id, navigation) in [("R1", json!(null)), ("R2", json!("n7"))] {
            let request = json!({"request": id, "url": "http://a/auth", "method": "GET"});
            let sent = json!({"context": "ctx-0", "navigation": navigation, "request": request});
            route(&event("network.beforeRequestSent", sent), &client, &state).await;
            let asked = json!({"context": "ctx-0", "navigation": navigation, "request": request, "response": response, "isBlocked": false});
            route(&event("network.authRequired", asked), &client, &state).await;
        }
        let tab = read(&state.tabs).tabs["tab-1"].clone();
        let mut network = tab.network.lock().await;
        let (asked, request) = network.auth_asked_since(0).unwrap();
        assert_eq!(asked.answer, LoginAnswer::Prompt);
        assert_eq!(request.url, "http://a/auth");
        assert_eq!(
            request.response_header("www-authenticate"),
            Some("Basic realm=\"bench\"")
        );
        assert!(
            network.auth_asked_since(1).is_none(),
            "the script's request counted"
        );
    }

    /// #387: a proxy's 407 an intercept holds is `enable_proxy_auth`'s to
    /// answer, and rejected once the request asked more often than it is
    /// answered; one nothing holds, or the page's 401, is not, and what the
    /// server's own intercept alone holds is closed.
    #[test]
    fn a_proxy_challenge_held_is_answered_until_it_is_rejected() {
        let mut network = crate::handler::NetworkState::default();
        let ask = |network: &mut _, id: &str, status: u64, held: &[&str]| {
            let request = json!({"request": id, "url": "http://a/", "method": "GET"});
            let sent = json!({"context": "c", "navigation": "n1", "request": request});
            on_network("network.beforeRequestSent", &sent, network);
            let asked = json!({"context": "c", "navigation": "n1", "request": request,
                "response": {"status": status, "headers": []}, "isBlocked": !held.is_empty(), "intercepts": held});
            on_network("network.authRequired", &asked, network);
            on_login(&asked, Some("own"), network);
        };
        let last = |network: &mut crate::handler::NetworkState| {
            let (asked, _) = network.auth_asked_since(0).unwrap();
            (asked.answer, asked.fails())
        };
        let both = &["own", "proxy"];
        // Given a proxy that asks twice for a held request, Then it is answered
        for _ in 0..2 {
            ask(&mut network, "R1", 407, both);
            assert_eq!(last(&mut network), (LoginAnswer::ProxyAuth, false));
        }
        // When it asks once more, Then the credentials were rejected
        ask(&mut network, "R1", 407, both);
        assert_eq!(last(&mut network), (LoginAnswer::ProxyAuth, true));
        // And another request starts again
        ask(&mut network, "R2", 407, both);
        assert_eq!(last(&mut network), (LoginAnswer::ProxyAuth, false));
        // And nobody answers the page's, or one that nothing holds, nor one
        // the server's own intercept holds, which closes it
        for (status, held, answer) in [
            (401, &both[..], LoginAnswer::Prompt),
            (407, &[], LoginAnswer::Prompt),
            (407, &["own"], LoginAnswer::Closed),
            (401, &["own"], LoginAnswer::Closed),
        ] {
            ask(&mut network, "R2", status, held);
            assert_eq!(last(&mut network), (answer, true), "{status} {held:?}");
        }
    }

    /// ISSUE-39: a navigation Firefox turned into a download is noted in
    /// its tab's network state, by navigation id.
    #[tokio::test]
    async fn downloads_are_noted_by_navigation() {
        let mock = MockBidi::start(MockBidiBehavior::Ready).await.unwrap();
        let (client, state) = one_tab(&mock).await;
        let download = json!({"context": "ctx-0", "navigation": "n7", "url": "http://a/file.csv", "suggestedFilename": "file.csv"});
        route(
            &event("browsingContext.downloadWillBegin", download),
            &client,
            &state,
        )
        .await;
        let tab = read(&state.tabs).tabs["tab-1"].clone();
        let network = tab.network.lock().await;
        assert!(network.is_download("n7"));
        assert!(!network.is_download("n8"));
    }

    /// ISSUE-81 (Firefox): a file chooser and a same-document navigation
    /// (history API, fragment) of the tab are counted; an iframe's
    /// navigation is not.
    #[tokio::test]
    async fn file_choosers_and_url_changes_are_counted() {
        let mock = MockBidi::start(MockBidiBehavior::Ready).await.unwrap();
        let (client, state) = one_tab(&mock).await;
        write(&state.tabs)
            .parents
            .insert("frame-1".into(), "ctx-0".into());
        let events = [
            (
                "input.fileDialogOpened",
                json!({"context": "ctx-0", "multiple": false}),
            ),
            (
                "browsingContext.historyUpdated",
                json!({"context": "ctx-0", "url": "http://a/pushed", "timestamp": 1}),
            ),
            (
                "browsingContext.fragmentNavigated",
                json!({"context": "frame-1", "navigation": "n", "url": "http://b/#x", "timestamp": 2}),
            ),
        ];
        for (method, params) in events {
            route(&event(method, params), &client, &state).await;
        }
        let tab = read(&state.tabs).tabs["tab-1"].clone();
        let dialog = tab.dialog.lock().await;
        assert_eq!((dialog.file_choosers, dialog.chooser_multiple), (1, false));
        let log = tab.log.lock().await;
        assert_eq!(
            (log.same_document, log.same_document_url.as_deref()),
            (1, Some("http://a/pushed"))
        );
    }

    /// ISSUE-77 (Firefox): a download is recorded when it begins, with its
    /// tab, and completed with its file and size (or canceled) when it ends.
    #[tokio::test]
    async fn downloads_are_recorded_until_they_end() {
        use crate::handler::downloads::DownloadStatus;
        let mock = MockBidi::start(MockBidiBehavior::Ready).await.unwrap();
        let (client, state) = one_tab(&mock).await;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("data.csv");
        std::fs::write(&file, "a,b\n1,2\n").unwrap();
        let begin = |id: &str| json!({"context": "ctx-0", "download": id, "navigation": "n1", "url": "http://a/download", "suggestedFilename": "data.csv"});
        let events = [
            ("browsingContext.downloadWillBegin", begin("d1")),
            ("browsingContext.downloadWillBegin", begin("d2")),
            (
                "browsingContext.downloadEnd",
                json!({"context": "ctx-0", "download": "d1", "navigation": "n1", "status": "complete", "filepath": file}),
            ),
            (
                "browsingContext.downloadEnd",
                json!({"context": "ctx-0", "download": "d2", "navigation": "n1", "status": "canceled", "filepath": null}),
            ),
        ];
        for (method, params) in events {
            route(&event(method, params), &client, &state).await;
        }
        let downloads = state.downloads.lock().await.since(0);
        let first = &downloads[0];
        assert_eq!(
            (first.state, first.tab_id.as_deref()),
            (DownloadStatus::Completed, Some("tab-1"))
        );
        assert_eq!(
            (first.path.as_deref(), first.received_bytes),
            (Some(file.as_path()), Some(8))
        );
        assert_eq!(downloads[1].state, DownloadStatus::Canceled);
    }

    /// BID-11: A top-level navigation starts a new bucket and updates the URL.
    #[tokio::test]
    async fn navigation_splits_network_and_updates_url() {
        let mock = MockBidi::start(MockBidiBehavior::Ready).await.unwrap();
        let (client, state) = one_tab(&mock).await;
        let request = |id: &str| json!({"context": "ctx-0", "request": {"request": id, "url": "http://a/", "method": "GET"}});
        route(
            &event("network.beforeRequestSent", request("R1")),
            &client,
            &state,
        )
        .await;
        let nav = json!({"context": "ctx-0", "url": "http://b/", "navigation": "n"});
        route(
            &event("browsingContext.navigationStarted", nav),
            &client,
            &state,
        )
        .await;
        route(
            &event("network.beforeRequestSent", request("R2")),
            &client,
            &state,
        )
        .await;
        let tab = read(&state.tabs).tabs["tab-1"].clone();
        assert_eq!(tab.url, "http://b/");
        let network = tab.network.lock().await;
        assert_eq!(network.iter_current().len(), 1);
        assert_eq!(network.iter_all().len(), 2);
    }

    /// The event `method` of the tab's context: a navigation's (`id` its
    /// navigation) or a request's (`id` the request, the document of
    /// `navigation` when given).
    fn on_tab(method: &str, id: &str, url: &str, navigation: Option<&str>) -> WsResponse {
        let params = if method.starts_with("network.") {
            json!({"context": "ctx-0", "navigation": navigation,
                "request": {"request": id, "url": url, "method": "GET", "destination": "document"}})
        } else {
            json!({"context": "ctx-0", "url": url, "navigation": id})
        };
        event(method, params)
    }

    /// #356: a link to a 204 starts a navigation Firefox never commits:
    /// the page's requests stay the current ones, with the 204's; one that
    /// commits makes its own the current ones.
    #[tokio::test]
    async fn a_navigation_that_commits_nothing_leaves_the_page_current() {
        // Given a page committed, with a script
        let mock = MockBidi::start(MockBidiBehavior::Ready).await.unwrap();
        let (client, state) = one_tab(&mock).await;
        let (started, sent) = (
            "browsingContext.navigationStarted",
            "network.beforeRequestSent",
        );
        for (method, id, url, navigation) in [
            (started, "n1", "http://a/p.html", None),
            (sent, "P", "http://a/p.html", Some("n1")),
            (
                "browsingContext.navigationCommitted",
                "n1",
                "http://a/p.html",
                None,
            ),
            (sent, "S", "http://a/p.js", None),
            // When a link to a 204 starts a navigation, which commits nothing
            (started, "n2", "http://a/nocontent", None),
            (sent, "NC", "http://a/nocontent", Some("n2")),
        ] {
            route(&on_tab(method, id, url, navigation), &client, &state).await;
        }
        // Then the page's requests are the current ones, with the 204's
        let network = read(&state.tabs).tabs["tab-1"].network.clone();
        assert_eq!(network.lock().await.ordered_ids(true), ["P", "S", "NC"]);
        // When a page then loads (its `load` without a commit counts too)
        for (method, id, url, navigation) in [
            (started, "n3", "http://a/q.html", None),
            (sent, "Q", "http://a/q.html", Some("n3")),
            ("browsingContext.load", "n3", "http://a/q.html", None),
        ] {
            route(&on_tab(method, id, url, navigation), &client, &state).await;
        }
        // Then its requests alone are the current ones
        assert_eq!(network.lock().await.ordered_ids(true), ["Q"]);
    }

    /// #225 (Firefox): while `emulate` emulates a position, each origin the
    /// tab navigates to is granted the geolocation permission as it starts
    /// (Firefox grants it per origin; the page waited at a prompt), once;
    /// a tab without an emulated position grants nothing.
    #[tokio::test]
    async fn an_emulated_position_is_granted_to_each_origin() {
        // Given a tab emulating a position on http://a:1
        let mock = MockBidi::start(MockBidiBehavior::Ready).await.unwrap();
        let (client, state) = one_tab(&mock).await;
        let grants = read(&state.tabs).tabs["tab-1"].geolocation.clone();
        grants.lock().await.emulate(Some("http://a:1"));
        // When it navigates to another origin, twice, and back
        for url in [
            "http://b:2/x",
            "http://b:2/y",
            "http://a:1/z",
            "about:blank",
        ] {
            let nav = json!({"context": "ctx-0", "url": url, "navigation": "n"});
            route(
                &event("browsingContext.navigationStarted", nav),
                &client,
                &state,
            )
            .await;
        }
        // Then only the new origin was granted, once
        let sent = mock.commands_named("permissions.setPermission");
        let origins: Vec<&Value> = sent.iter().map(|c| &c.params["origin"]).collect();
        assert_eq!(origins, [&json!("http://b:2")]);
        assert_eq!(sent[0].params["state"], "granted");
        assert_eq!(sent[0].params["descriptor"], json!({"name": "geolocation"}));
        // And once the emulation is reset, a new origin is not granted
        let taken = grants.lock().await.reset();
        assert_eq!(taken, ["http://a:1", "http://b:2"]);
        let nav = json!({"context": "ctx-0", "url": "http://c:3/", "navigation": "n"});
        route(
            &event("browsingContext.navigationStarted", nav),
            &client,
            &state,
        )
        .await;
        assert_eq!(mock.commands_named("permissions.setPermission").len(), 1);
    }

    /// CON-01 (Firefox): a committed cross-site navigation clears the tab's
    /// console; a reload of the same site keeps it.
    #[tokio::test]
    async fn committed_cross_site_navigation_clears_console() {
        // Given tab-1 on github.com with one console message
        let mock = MockBidi::start(MockBidiBehavior::Ready).await.unwrap();
        let (client, state) = one_tab(&mock).await;
        let committed = fixture(
            include_str!("../../../tests/fixtures/bidi/event-navigation-committed.json"),
            "ctx-0",
        );
        route(
            &event("browsingContext.navigationCommitted", committed.clone()),
            &client,
            &state,
        )
        .await;
        let probe = fixture(
            include_str!("../../../tests/fixtures/bidi/event-log-console-probe.json"),
            "ctx-0",
        );
        route(&event("log.entryAdded", probe), &client, &state).await;
        let log = read(&state.tabs).tabs["tab-1"].log.clone();
        // When the same site commits again, the message stays
        route(
            &event("browsingContext.navigationCommitted", committed.clone()),
            &client,
            &state,
        )
        .await;
        assert_eq!(log.lock().await.messages.len(), 1);
        // When another site commits, the console is cleared and the URL is final
        let mut elsewhere = committed;
        elsewhere["url"] = json!("https://example.com/");
        route(
            &event("browsingContext.navigationCommitted", elsewhere),
            &client,
            &state,
        )
        .await;
        assert!(log.lock().await.messages.is_empty());
        assert_eq!(read(&state.tabs).tabs["tab-1"].url, "https://example.com/");
    }

    /// #206 (Firefox): Firefox stamps a commit after the new page's first
    /// scripts ran; their messages, stamped after the navigation started,
    /// are kept when another site commits.
    #[tokio::test]
    async fn the_new_site_first_messages_stay() {
        // Given tab-1 on github.com with one console message
        let mock = MockBidi::start(MockBidiBehavior::Ready).await.unwrap();
        let (client, state) = one_tab(&mock).await;
        let commit = |url: &str, navigation: &str, at: u64| json!({"context": "ctx-0", "navigation": navigation, "timestamp": at, "url": url});
        let probe = |realm: &str, at: u64| {
            let mut probe = fixture(
                include_str!("../../../tests/fixtures/bidi/event-log-console-probe.json"),
                "ctx-0",
            );
            probe["source"]["realm"] = json!(realm);
            probe["timestamp"] = json!(at);
            event("log.entryAdded", probe)
        };
        let committed = commit("https://github.com/", "n1", 1000);
        route(
            &event("browsingContext.navigationCommitted", committed),
            &client,
            &state,
        )
        .await;
        route(&probe("old", 1500), &client, &state).await;
        // When a navigation to example.com starts at 2000, commits stamped
        // 2300, and the new page's message stamped 2200 arrives after it
        let started = commit("https://example.com/", "n2", 2000);
        route(
            &event("browsingContext.navigationStarted", started),
            &client,
            &state,
        )
        .await;
        let committed = commit("https://example.com/", "n2", 2300);
        route(
            &event("browsingContext.navigationCommitted", committed),
            &client,
            &state,
        )
        .await;
        route(&probe("new", 2200), &client, &state).await;
        // Then only the new page's message is kept, its realm noted
        let log = read(&state.tabs).tabs["tab-1"].log.clone();
        let messages = log.lock().await.messages.clone();
        let kept: Vec<(f64, Option<&str>)> = messages
            .iter()
            .map(|m| (m.timestamp, m.document.as_deref()))
            .collect();
        assert_eq!(kept, [(2200.0, Some("new"))]);
    }

    /// BID-20: BiDi network events become the neutral request record.
    #[test]
    fn network_events_become_request_record() {
        let mut network = crate::handler::NetworkState::default();
        let sent = fixture(
            include_str!("../../../tests/fixtures/bidi/event-before-request-sent.json"),
            "c",
        );
        let done = fixture(
            include_str!("../../../tests/fixtures/bidi/event-response-completed.json"),
            "c",
        );
        on_network("network.beforeRequestSent", &sent, &mut network);
        on_network("network.responseCompleted", &done, &mut network);
        let all = network.iter_all();
        let request = all.values().next().unwrap();
        assert_eq!(
            (request.method.as_str(), request.response_status),
            ("GET", Some(200))
        );
        assert!(request.url.ends_with("/api"));
        let headers = request.request_headers.as_ref().unwrap();
        assert!(headers.get("Cookie").is_some(), "{headers}");
    }
}
