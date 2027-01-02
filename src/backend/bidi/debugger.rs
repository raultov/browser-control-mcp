//! The JavaScript debugger of Firefox tabs, over RDP (`bidi_lite::rdp`).
//!
//! One `Debugger` per tab. It is attached when the tab is registered (so
//! its WebSocket frames and page errors are watched from the start, see
//! `watch.rs`) through Firefox's own mapping of the BiDi context to its RDP
//! tab (`Debugger::attach_to_context`), never activating it. A background
//! task follows its thread state, so the tools know whether and where the
//! page is paused (each pause is announced twice: tracked once). Frames of
//! another origin, which Firefox runs in their own process, have their own
//! thread and sources (bidi-lite 0.1.5): their scripts are searched and break
//! like the page's (the watcher's breakpoints cover them), and a pause in one
//! is evaluated, stepped and resumed in its thread.

use super::pauses::States;
use super::session::{FirefoxSession, FirefoxTab};
use crate::backend::error::BackendError;
use crate::handler::cdp_domains::debugger::evaluate_on_call_frame::EvaluateOnCallFrameTool;
use crate::handler::cdp_domains::debugger::remove_breakpoint::RemoveBreakpointTool;
use crate::handler::cdp_domains::debugger::search_scripts::{
    INLINE_SCRIPTS, ScriptText, SearchReport, SearchScriptsTool,
};
use crate::handler::cdp_domains::debugger::set_breakpoint::SetBreakpointTool;
use crate::handler::cdp_domains::event_pump::ListenerHandles;
use crate::handler::debugging::{
    self, BreakpointIds, BreakpointSet, Halt, PauseLocation, Paused, Step,
};
use crate::handler::interruption::Interruption;
use crate::handler::navigation::NavigationOutcome;
use crate::handler::{McpHandler, TargetArgs, parse_args};
use bidi_browser_lite::bidi_lite::error::codes;
use bidi_browser_lite::bidi_lite::rdp::debugger::{
    BreakpointLocation, SourceInfo, TargetThread, ThreadState,
};
use bidi_browser_lite::bidi_lite::rdp::resources::FrameInfo;
use bidi_browser_lite::{BidiError, Browser, Debugger};
use rust_mcp_sdk::schema::{CallToolError, CallToolRequestParams, CallToolResult};
use serde_json::Value;
use std::pin::Pin;
use std::sync::{Arc, Mutex as StdMutex, MutexGuard};
use std::time::Duration;

type ToolResult = Result<CallToolResult, CallToolError>;

/// Where a thread is stopped.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PauseInfo {
    /// The target actor whose thread paused: the tab's top-level document,
    /// or one of its frames of another origin.
    pub(crate) target: Option<String>,
    /// Frame actor of the top frame.
    pub(crate) frame: Option<String>,
    /// Why (`breakpoint`, `resumeLimit`, `debuggerStatement`...).
    pub(crate) why: String,
    /// What was thrown, when it paused on an exception (ISSUE-67).
    pub(crate) exception: Option<String>,
    /// Source actor, 1-based line and 0-based column of the top frame (RDP's).
    pub(crate) location: Option<(String, u32, u32)>,
    /// Which pause this is: a thread that resumes and stops at the same
    /// place again (a breakpoint in a loop) pauses anew (ISSUE-63).
    pub(crate) seq: u64,
}

/// The number of the last pause, across tabs (see [`PauseInfo::seq`]).
static PAUSES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A debugger attached to one tab.
pub(crate) struct TabDebugger {
    pub(crate) debugger: Debugger,
    /// The BiDi context of the tab.
    context: String,
    /// MCP breakpoint ids → locations.
    pub(crate) breakpoints: BreakpointIds<BreakpointLocation>,
    /// Where its threads are paused, kept by the state task.
    pauses: Arc<Pauses>,
    /// Held while the agent steps (that of its [`States`]).
    stepping: Arc<tokio::sync::Mutex<()>>,
    /// When the tab pauses on exceptions (`pause_on_exceptions`).
    pub(crate) pause_on_exceptions: debugging::PauseOnExceptions,
    /// Where `emulate` sends what BiDi has not (`emulation.rs`).
    pub(crate) emulation: super::emulation::EmulationActors,
    _task: ListenerHandles,
    /// The resource watch (WebSocket frames, page errors), see `watch.rs`.
    _watch: ListenerHandles,
}

/// A tab's debugger, locked on its own: the session's map of debuggers is
/// only locked to look one up, so a long call on one tab does not block
/// the other tabs' tools.
pub(crate) type SharedDebugger = Arc<tokio::sync::Mutex<TabDebugger>>;

/// The pauses of the threads of a tab, the last one last: its page, each of its frames of
/// another origin and each of its workers pause by themselves. The tools act on the last
/// one, and on the one before once that has ended. A thread that is stepped through has
/// its pause last ([`next_pause`]), whatever else paused meanwhile.
#[derive(Default)]
struct Pauses(StdMutex<Vec<PauseInfo>>);

/// Most pauses kept of a tab: one that went with its document stays, as
/// [`live_pauses`] says.
const MAX_PAUSES: usize = 32;

impl Pauses {
    fn kept(&self) -> MutexGuard<'_, Vec<PauseInfo>> {
        let kept = self.0.lock();
        kept.unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Makes `pause` the one the tools act on.
    fn act_on(&self, pause: &PauseInfo) {
        let mut kept = self.kept();
        if let Some(at) = kept.iter().position(|kept| kept == pause) {
            kept[at..].rotate_left(1);
        }
    }

    /// Forgets `pause`, which Firefox refused to end as not paused: it went
    /// unannounced, and keeping it would block input tools (as
    /// `forget_refused_pause` on Chrome).
    fn forget(&self, pause: &PauseInfo) {
        self.kept().retain(|kept| kept != pause);
    }
}

/// Applies thread states of `target`'s thread to the tracked pauses (latest
/// wins: after a step `resumed` and the new `paused` arrive in one packet;
/// a thread resuming ends only its own pause).
fn apply_states(pauses: &Pauses, target: Option<&str>, states: Vec<ThreadState>) {
    let mut kept = pauses.kept();
    for state in states {
        match state {
            ThreadState::Paused { why, .. } if interrupted_at_once(&why) => {}
            ThreadState::Paused { why, frame } => {
                let mut next = PauseInfo {
                    target: target.map(str::to_string),
                    frame: frame.as_ref().map(|f| f.actor.clone()),
                    why: why
                        .get("type")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    exception: why
                        .get("exception")
                        .map(|thrown| super::grip::thrown(&Value::Null, thrown)),
                    location: frame
                        .and_then(|f| f.location)
                        .map(|l| (l.actor, l.line, l.column)),
                    seq: 0,
                };
                // Firefox announces a pause twice: the second is the same one.
                let same = |now: &PauseInfo| {
                    let seq = now.seq;
                    PauseInfo {
                        seq,
                        ..next.clone()
                    } == *now
                };
                if kept.iter().any(same) {
                    continue;
                }
                next.seq = PAUSES.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                kept.retain(|pause| pause.target.as_deref() != target);
                kept.push(next);
                let over = kept.len().saturating_sub(MAX_PAUSES);
                kept.drain(..over);
            }
            ThreadState::Resumed => kept.retain(|pause| pause.target.as_deref() != target),
        }
    }
}

/// Follows `states`, those of a tab's threads, in `pauses`.
fn spawn_state_task(mut states: States, pauses: Arc<Pauses>) -> ListenerHandles {
    let mut handles = ListenerHandles::default();
    handles.push(tokio::spawn(async move {
        while let Some((target, state)) = states.next().await {
            apply_states(&pauses, target.as_deref(), vec![state]);
        }
    }));
    handles
}

/// Attaches a debugger to `tab` and starts its pause tracking and its
/// resource watch (WebSocket frames, page errors). The tab's RDP descriptor
/// is found from its BiDi context through Firefox's Remote Agent
/// (`Debugger::attach_to_context`, bidi-lite 0.1.3): no activation, no focus
/// change, same-URL tabs told apart.
async fn attach(browser: &Browser, tab: &FirefoxTab) -> Result<TabDebugger, BackendError> {
    let rdp = browser.rdp_client().await.map_err(super::lifecycle_error)?;
    let debugger = Debugger::attach_to_context(&rdp, tab.tab.context_id())
        .await
        .map_err(|e| attach_error(&e))?;
    let pauses = Arc::<Pauses>::default();
    let states = States::of(&debugger);
    let stepping = states.stepping.clone();
    let task = spawn_state_task(states, pauses.clone());
    let buffers = super::watch::TabBuffers {
        network: tab.network.clone(),
        log: tab.log.clone(),
        workers: tab.workers.clone(),
    };
    tab.service_workers.serve(&debugger, tab).await;
    // Without the watch the debugger still works: only frames are missing.
    let watch = super::watch::watch(&debugger, &buffers)
        .await
        .inspect_err(|e| tracing::debug!(error = %e, "watchResources failed"))
        .unwrap_or_default();
    let entry = TabDebugger {
        debugger,
        context: tab.tab.context_id().to_string(),
        breakpoints: BreakpointIds::default(),
        pauses,
        stepping,
        pause_on_exceptions: debugging::PauseOnExceptions::None,
        emulation: Default::default(),
        _task: task,
        _watch: watch,
    };
    sync_pauses(&entry).await;
    Ok(entry)
}

/// Pauses on the page's `debugger;` statements only while the tab has a
/// breakpoint or pauses on exceptions, as on Chrome (ISSUE-67): the
/// debugger is always attached, and anti-debugging pages
/// loop on `debugger;` to freeze every tool (thread configuration
/// `shouldPauseOnDebuggerStatement`; breakpoints and steps are unaffected).
/// Best effort: an older Firefox without the option keeps pausing.
async fn sync_pauses(entry: &TabDebugger) {
    let params = serde_json::json!({
        "configuration": { "shouldPauseOnDebuggerStatement": pauses(entry) }
    });
    let debugger = &entry.debugger;
    let actor = debugger.thread_configuration_actor();
    let _ = debugger
        .client()
        .request(actor, "updateConfiguration", params)
        .await;
}

/// An attach failure as the agent should read it.
fn attach_error(error: &BidiError) -> BackendError {
    match error {
        BidiError::ProtocolError { error, .. } if error == codes::NO_SUCH_FRAME => {
            BackendError::InvalidArgument(
                "Firefox's debugger does not know this tab (closed, or still opening): try again, or call list_tabs".into(),
            )
        }
        other => rdp_error("attach", other),
    }
}

/// Attaches the debugger of tab `id` in the background, so its WebSocket
/// frames and page errors are captured from now on. `true` when the tab is
/// watched (it may have been already); see [`attached`].
pub(crate) async fn watch_tab(
    session: &FirefoxSession,
    browser: &Browser,
    id: &str,
    tab: &FirefoxTab,
) -> bool {
    watch_tab_with(Watching::of(session), browser, (id, tab)).await
}

/// What attaching a tab's debugger needs: the instance's tabs, its
/// debuggers by tab and their attach gates. A session lends them, or the
/// pump, which watches a tab the page opens as it opens (see
/// `pump::Watcher`).
#[derive(Clone, Copy)]
pub(crate) struct Watching<'a> {
    pub(crate) tabs: &'a std::sync::RwLock<super::session::FirefoxTabs>,
    pub(crate) debuggers: &'a Debuggers,
    pub(crate) gates: &'a AttachGates,
}

/// The debuggers attached, by tab id.
pub(crate) type Debuggers = tokio::sync::Mutex<std::collections::HashMap<String, SharedDebugger>>;

/// One lock per tab, held while its debugger attaches (see [`attached`]).
pub(crate) type AttachGates =
    StdMutex<std::collections::HashMap<String, Arc<tokio::sync::Mutex<()>>>>;

impl<'a> Watching<'a> {
    /// What `session` holds.
    fn of(session: &'a FirefoxSession) -> Self {
        Self {
            tabs: &session.tabs,
            debuggers: &session.debuggers,
            gates: &session.attach_gates,
        }
    }
}

/// Tab `id`'s attach gate, made on first use.
pub(crate) fn attach_gate(gates: &AttachGates, id: &str) -> Arc<tokio::sync::Mutex<()>> {
    let mut gates = gates
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    gates.entry(id.to_string()).or_default().clone()
}

/// [`watch_tab`] with what `watching` lends, for tab `(id, tab)`.
pub(crate) async fn watch_tab_with(
    watching: Watching<'_>,
    browser: &Browser,
    (id, tab): (&str, &FirefoxTab),
) -> bool {
    attached(watching, browser, (id, tab)).await.is_ok()
}

/// Tab `id`'s debugger, attached first when it has none. One attach at a
/// time per tab, behind the tab's attach gate: two debuggers of one tab
/// share Firefox's watcher, and detaching the second stopped the first's
/// resources (WebSocket frames and closes, page errors), as when the pump
/// watched a new tab while a tool did. The map of debuggers is only
/// locked to look up and insert, never across the attach's RDP round
/// trips, so other tabs' tools are not held up.
async fn attached(
    watching: Watching<'_>,
    browser: &Browser,
    (id, tab): (&str, &FirefoxTab),
) -> Result<SharedDebugger, BackendError> {
    prune(watching).await;
    let found = watching.debuggers.lock().await.get(id).cloned();
    if let Some(found) = found {
        return Ok(found);
    }
    let gate = attach_gate(watching.gates, id);
    let _attaching = gate.lock().await;
    // Another call may have attached it while this one waited.
    let found = watching.debuggers.lock().await.get(id).cloned();
    if let Some(found) = found {
        return Ok(found);
    }
    let shared: SharedDebugger = Arc::new(tokio::sync::Mutex::new(attach(browser, tab).await?));
    // Every attach passes the gate, so no other debugger is there: one would
    // be kept (detaching this one would stop the watcher they share).
    let mut debuggers = watching.debuggers.lock().await;
    Ok(debuggers.entry(id.to_string()).or_insert(shared).clone())
}

/// Forgets the debuggers, and the attach gates, of tabs that are gone (the
/// page or the user closed them), detaching the debuggers ([`let_go`]).
pub(crate) async fn prune(watching: Watching<'_>) {
    let open: Vec<String> = crate::util::sync::read(watching.tabs)
        .tabs
        .keys()
        .cloned()
        .collect();
    let mut debuggers = watching.debuggers.lock().await;
    let gone: Vec<String> = debuggers
        .keys()
        .filter(|tab_id| !open.contains(tab_id))
        .cloned()
        .collect();
    let detached: Vec<SharedDebugger> = gone.iter().filter_map(|g| debuggers.remove(g)).collect();
    drop(debuggers);
    forget_gates(watching);
    if !detached.is_empty() {
        let_go(watching.tabs, detached).await;
    }
}

/// Detaches `closed`, the debuggers of tabs that closed, then has the other
/// tabs' watchers follow their service workers again: Firefox follows them
/// by site, and the unwatch of a closed tab ended the watch of the others on
/// its site (a service worker one of them then registered was never listed),
/// or it was the one that heard a worker for them all (#392).
async fn let_go(
    tabs: &std::sync::RwLock<super::session::FirefoxTabs>,
    closed: Vec<SharedDebugger>,
) {
    let mut contexts = Vec::new();
    for entry in closed {
        let (debugger, context) = {
            let entry = entry.lock().await;
            (entry.debugger.clone(), entry.context.clone())
        };
        let _ = debugger.detach().await;
        contexts.push(context);
    }
    let service_workers = crate::util::sync::read(tabs).service_workers.clone();
    service_workers.follow_again(&contexts).await;
}

/// Forgets the attach gates of tabs that are gone. The open tabs are read
/// with the gates locked: a tab is registered before anything attaches it,
/// so the gate of an attach in progress is never dropped (another attach
/// would then make a second gate).
fn forget_gates(watching: Watching<'_>) {
    let mut gates = watching
        .gates
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tabs = crate::util::sync::read(watching.tabs);
    gates.retain(|tab_id, _| tabs.tabs.contains_key(tab_id));
}

/// [`watch_tab`] for a session's tab, when the session has a debugger port.
pub(crate) async fn watch_session_tab(
    session: &FirefoxSession,
    id: &str,
    tab: &FirefoxTab,
) -> bool {
    if !session.has_debugger() {
        return false;
    }
    let Ok(browser) = session.browser().await else {
        return false;
    };
    watch_tab(session, &browser, id, tab).await
}

/// Runs `f` with the tab's debugger, attaching it first if needed. Lock
/// order: the browser (session slot), the tab's attach gate while it
/// attaches, the map of debuggers (only to look one up or insert it), then
/// the tab's debugger, held while `f` runs.
pub(crate) async fn with_debugger<T>(
    session: &FirefoxSession,
    tab_id: Option<&str>,
    f: impl AsyncFnOnce(&mut TabDebugger) -> Result<T, BackendError>,
) -> Result<T, BackendError> {
    let (id, tab) = session.tab(tab_id).await?;
    let browser = session.browser().await?;
    let shared = attached(Watching::of(session), &browser, (&id, &tab)).await?;
    let mut entry = shared.lock().await;
    f(&mut entry).await
}

fn rdp_error(request: &str, error: &bidi_browser_lite::BidiError) -> BackendError {
    super::rdp_protocol_error(request, error)
}

/// Whether Firefox refused a resume or a step because nothing is paused.
pub(super) fn not_paused_refusal(error: &BidiError) -> bool {
    matches!(error, BidiError::ProtocolError { error, .. } if error == "wrongState")
}

fn current_pause(entry: &TabDebugger) -> Option<PauseInfo> {
    live_pauses(&entry.debugger, &entry.pauses).pop()
}

/// The `pauses` whose target `debugger` has: one ends with its document, and Firefox
/// says so of the thread alone (a `resumed` packet, no `thread-state`), then that the
/// target is gone. A frame that its page reloaded or removed while paused kept the tab
/// refusing every input (#388).
fn live_pauses(debugger: &Debugger, pauses: &Pauses) -> Vec<PauseInfo> {
    let mut live = pauses.kept().clone();
    live.retain(|pause| {
        let target = pause.target.as_deref();
        target.is_none_or(|target| debugger.thread_of(target).is_some())
    });
    live
}

/// The pause the tab is in once the thread of `ended` went on from it: that of another
/// of its threads.
fn pause_left(entry: &TabDebugger, ended: Option<&PauseInfo>) -> Option<PauseInfo> {
    let live = live_pauses(&entry.debugger, &entry.pauses);
    live.into_iter().rfind(|pause| Some(pause) != ended)
}

fn not_paused() -> BackendError {
    BackendError::InvalidArgument(debugging::NOT_PAUSED.into())
}

/// The sources of the tab's document and of its frames of another origin.
/// The announcements alone miss scripts (inline ones, modules, those loaded
/// after the first: ISSUE-62), so each thread is also asked for its
/// `sources`; a thread that does not answer keeps what was announced.
async fn every_source(debugger: &Debugger) -> Vec<SourceInfo> {
    listed_sources(debugger).await.0
}

/// [`every_source`], and the threads' `sources` replies, which say more of
/// each source than the announcements (where an inline script sits in its
/// document, #222).
async fn listed_sources(debugger: &Debugger) -> (Vec<SourceInfo>, Vec<Value>) {
    let mut known = announced_sources(debugger);
    let mut replies = Vec::new();
    let frames = debugger.frame_targets().into_iter().map(|f| f.thread_actor);
    let threads = std::iter::once(debugger.thread_actor()).chain(frames);
    for thread in threads {
        let listed = debugger
            .client()
            .request(&thread, "sources", serde_json::json!({}))
            .await;
        if let Ok(reply) = listed {
            merge_sources(&mut known, &reply.body);
            replies.push(reply.body);
        }
    }
    (known, replies)
}

/// The sources Firefox announced for the tab's document, its frames and
/// its workers: the watcher follows the workers for their console (#213),
/// so a breakpoint binds in their scripts and pauses them too, and a pause
/// there names its script.
fn announced_sources(debugger: &Debugger) -> Vec<SourceInfo> {
    let frames = debugger.frame_targets();
    let in_frames = frames.iter().flat_map(|f| debugger.frame_sources(&f.actor));
    let workers = debugger.worker_targets();
    let in_workers = workers
        .iter()
        .flat_map(|w| debugger.worker_sources(&w.actor));
    let services = debugger.service_worker_targets();
    let in_services = services
        .iter()
        .flat_map(|w| debugger.service_worker_sources(&w.actor));
    let own = debugger.sources().into_iter().chain(in_frames);
    own.chain(in_workers).chain(in_services).collect()
}

/// Adds the scripts of a thread's `sources` reply that `known` lacks,
/// leaving out debugger evaluations (as the announcements do).
fn merge_sources(known: &mut Vec<SourceInfo>, reply: &Value) {
    let listed = reply["sources"].as_array().into_iter().flatten();
    for source in listed.filter_map(|s| serde_json::from_value::<SourceInfo>(s.clone()).ok()) {
        let evaluation = source.introduction_type.as_deref() == Some("debugger eval");
        if !evaluation && !known.iter().any(|seen| seen.actor == source.actor) {
            known.push(source);
        }
    }
}

/// The thread a pause is in: its frame's, or the tab's (also when the tab
/// is not paused: the tools then fail as they did).
fn paused_thread(debugger: &Debugger, pause: Option<&PauseInfo>) -> TargetThread {
    pause
        .and_then(|p| p.target.as_deref())
        .and_then(|target| debugger.thread_of(target))
        .unwrap_or_else(|| debugger.thread())
}

/// Where a pause stopped, 0-based as every tool reports it, with the URL of
/// its source (the threads are asked only when it was not announced).
async fn pause_location(debugger: &Debugger, pause: &PauseInfo) -> Option<PauseLocation> {
    let (actor, line, column) = pause.location.clone()?;
    let sources = sources_of(debugger, std::iter::once(actor.as_str())).await;
    Some(located(&sources, &actor, line, column))
}

/// The sources the debugger knows, the threads asked too when one of
/// `actors` was not announced.
async fn sources_of<'a>(
    debugger: &Debugger,
    mut actors: impl Iterator<Item = &'a str>,
) -> Vec<SourceInfo> {
    let announced = announced_sources(debugger);
    match actors.all(|actor| announced.iter().any(|s| s.actor == actor)) {
        true => announced,
        false => every_source(debugger).await,
    }
}

/// RDP's place (`actor`, 1-based `line`, `column`) as every tool reports
/// it: 0-based, with its source's URL from `sources`.
fn located(sources: &[SourceInfo], actor: &str, line: u32, column: u32) -> PauseLocation {
    let url = sources
        .iter()
        .find(|s| s.actor == actor)
        .and_then(|s| s.url.clone());
    PauseLocation {
        url,
        script_id: None,
        line: line.saturating_sub(1),
        column,
    }
}

/// The paused stack (ISSUE-67): `frames` innermost first, a frame with an
/// `asyncCause` starting an async caller.
async fn stack_of(
    debugger: &Debugger,
    pause: &PauseInfo,
    frames: &[FrameInfo],
) -> debugging::CallStack {
    let actors = frames
        .iter()
        .filter_map(|f| f.location.as_ref())
        .map(|l| l.actor.as_str());
    let sources = sources_of(debugger, actors).await;
    let mut stack = debugging::CallStack {
        reason: debugging::pause_reason(&pause.why),
        exception: pause.exception.clone(),
        truncated: frames.len() > debugging::MAX_STACK_FRAMES,
        ..Default::default()
    };
    for frame in frames.iter().take(debugging::MAX_STACK_FRAMES) {
        let Some(place) = &frame.location else {
            continue;
        };
        let entry = debugging::StackFrame {
            function_name: frame.display_name.clone().unwrap_or_default(),
            location: located(&sources, &place.actor, place.line, place.column),
            scopes: Vec::new(),
        };
        match frame.raw["asyncCause"].as_str() {
            Some(cause) if stack.async_parents.len() < debugging::MAX_ASYNC_CALLERS => {
                stack.async_parents.push(debugging::AsyncSegment {
                    description: cause.to_string(),
                    frames: vec![entry],
                });
            }
            _ => match stack.async_parents.last_mut() {
                Some(segment) => segment.frames.push(entry),
                None => stack.frames.push(entry),
            },
        }
    }
    stack
}

/// Where tab `tab_id` of `session` is stopped in the debugger, if it is (a
/// tab without a debugger never is).
pub(crate) async fn paused(session: &FirefoxSession, tab_id: Option<&str>) -> Option<Paused> {
    let (id, _) = session.tab(tab_id).await.ok()?;
    let shared = session.debuggers.lock().await.get(&id).cloned()?;
    let entry = shared.lock().await;
    let pause = current_pause(&entry)?;
    Some(Paused(pause_location(&entry.debugger, &pause).await))
}

/// Waits until tab `id` is paused in the debugger.
pub(crate) async fn until_paused(session: &FirefoxSession, id: &str) {
    while paused(session, Some(id)).await.is_none() {
        tokio::time::sleep(PAUSE_POLL).await;
    }
}

/// Waits up to `limit` for the tab to be in a pause that `is_next`, which the tools act
/// on from then on.
async fn next_pause(
    entry: &TabDebugger,
    is_next: impl Fn(&PauseInfo) -> bool,
    limit: Duration,
) -> Option<PauseInfo> {
    let deadline = tokio::time::Instant::now() + limit;
    while tokio::time::Instant::now() < deadline {
        tokio::time::sleep(PAUSE_POLL).await;
        let live = live_pauses(&entry.debugger, &entry.pauses);
        if let Some(next) = live.into_iter().rfind(&is_next) {
            entry.pauses.act_on(&next);
            return Some(next);
        }
    }
    None
}

/// Runs `operation`, a `call` that runs page code on tab `id` (a click, an
/// evaluation, a navigation), unless the tab's debugger pauses first: the
/// page answers nothing until it is resumed, so the call fails at once
/// saying where it stopped, as on Chrome. A tab without a debugger (no RDP
/// port, or not attached yet) just runs it.
pub(crate) async fn unless_paused<T, E: From<BackendError>>(
    session: &FirefoxSession,
    id: &str,
    call: &str,
    operation: impl std::future::Future<Output = Result<T, E>>,
) -> Result<T, E> {
    race_pause(session, id, operation)
        .await
        .unwrap_or_else(|paused| Err(BackendError::InvalidArgument(paused.during(call)).into()))
}

/// [`unless_paused`] for `reading`, a `call` that only reads the page: a pause
/// that is not in what the read runs (a worker's, a frame's, what a timer left)
/// holds it no longer than [`READ_WAIT`].
pub(crate) async fn unless_held<T, E: From<BackendError>>(
    session: &FirefoxSession,
    id: &str,
    call: &str,
    reading: impl std::future::Future<Output = Result<T, E>>,
) -> Result<T, E> {
    let reading = std::pin::pin!(reading);
    race_pause_for(session, (id, None), (reading, READ_WAIT))
        .await
        .unwrap_or_else(|paused| Err(BackendError::InvalidArgument(paused.during(call)).into()))
}

/// How long a read has to end once its tab paused: a page paused in the debugger
/// answers what is asked of it, unless it is what was asked that it is paused in.
const READ_WAIT: Duration = Duration::from_secs(1);

/// The tab whose document a navigation, a history step or a reload
/// replaces ([`unless_paused_replacing`]).
#[derive(Clone, Copy)]
pub(crate) struct Replacing<'a> {
    /// The tab's MCP id (`tab-1`), which its debugger is kept under.
    pub(crate) id: &'a str,
    pub(crate) tab: &'a bidi_browser_lite::Tab,
    /// The server runs with `--local`: a page that is not local must not
    /// stay on the tab, paused or not.
    pub(crate) local: bool,
}

/// [`unless_paused`] for a `call` that replaces the document of tab `on`:
/// a navigation, a history step, a reload. A pause kept from before it was
/// in the replaced document, unless it is a service worker's or the tab moved
/// within its page: once the call
/// succeeds it is forgotten, as the thread's resumed state can come after
/// the reply and input tools would refuse to run meanwhile (ISSUE-83). A
/// pause of the new document is another one (its own `seq`) and is kept,
/// unless the server runs with `--local` and that page is not local (a
/// redirect's target): see [`paused_while_loading`]. `to` is the URL it goes
/// to, if the call gives one.
pub(crate) async fn unless_paused_replacing(
    session: &FirefoxSession,
    on: Replacing<'_>,
    (call, to): (&str, Option<&str>),
    operation: impl std::future::Future<Output = Result<NavigationOutcome, BackendError>>,
) -> Result<NavigationOutcome, BackendError> {
    let threads = Threads::of(session, (on.id, None)).await;
    if let Some(threads) = &threads
        && !threads.of_documents().is_empty()
        && !to_a_fragment(on.tab, to).await
    {
        Box::pin(finish_inputs(threads, || super::page::inputs_over(on.tab))).await;
    }
    let before = threads.as_ref().map(|all| all.pauses.kept().clone());
    let outcome = match race_pause(session, on.id, Box::pin(operation)).await {
        Ok(outcome) => outcome?,
        Err(paused) => {
            let failed = paused_while_loading(session, on, &paused, call);
            return Err(Box::pin(failed).await);
        }
    };
    if let Some((threads, before)) = threads.zip(before)
        && !outcome.same_page
    {
        threads.replaced(&before);
    }
    Ok(outcome)
}

/// Whether `tab` stays on its page as it goes `to` a URL: to a fragment of it.
async fn to_a_fragment(tab: &bidi_browser_lite::Tab, to: Option<&str>) -> bool {
    let page = |url: &str| {
        let mut url = url::Url::parse(url).ok()?;
        url.set_fragment(None);
        Some(url)
    };
    match to.filter(|to| to.contains('#')).and_then(page) {
        Some(to) => page(&super::page::landed(tab).await) == Some(to),
        None => false,
    }
}

/// The error of `call`, a navigation of tab `on` that the page's pause
/// (`paused`) left unfinished: the pause, for the agent to inspect. With
/// `--local`, a page that is not local (a redirect's target) does not
/// stay: its thread is resumed and the tab sent back to about:blank, and
/// the error is the `--local` one, never the pause (#124: `resume` let the
/// page load and every tool read it), as on Chrome.
async fn paused_while_loading(
    session: &FirefoxSession,
    on: Replacing<'_>,
    paused: &Interruption,
    call: &str,
) -> BackendError {
    if on.local {
        let landed = super::page::landed(on.tab).await;
        if crate::handler::navigation::left_local(on.local, &landed) {
            return sent_back(session, on, &landed).await;
        }
    }
    BackendError::InvalidArgument(paused.during(call))
}

/// The `--local` error for tab `on`, which ended on `landed`, an address
/// that is not local, once it was sent back to about:blank.
pub(crate) async fn sent_back(
    session: &FirefoxSession,
    on: Replacing<'_>,
    landed: &str,
) -> BackendError {
    let blanked = blank_unblocked(session, on).await;
    crate::handler::navigation::left_local_error(landed, blanked)
}

/// How many times [`blank_unblocked`] tries: the page can pause again (a
/// second `debugger;`) or open another dialog once let go, before
/// about:blank replaces it.
const BLANK_TRIES: usize = 3;

/// Sends tab `on`, whose page may be paused or show a dialog, to
/// about:blank: each try first resumes the pause and dismisses the dialog
/// (either would hold the navigation), and one that comes during the
/// navigation ends that try. Whether it got there.
pub(crate) async fn blank_unblocked(session: &FirefoxSession, on: Replacing<'_>) -> bool {
    use super::page;
    for _ in 0..BLANK_TRIES {
        resume_pause(session, on.id).await;
        page::dismiss_prompt(on.tab).await;
        let blanking = page::unless_prompt(on.tab, "navigate", page::blank(on.tab));
        if let Ok(Ok(blanked)) = race_pause(session, on.id, blanking).await {
            return blanked;
        }
    }
    false
}

/// Resumes the pause of tab `id`, in the thread it is in (the tab's when
/// none is known yet: the state task may not have seen it). Best effort:
/// Firefox refuses with `wrongState` when nothing is paused.
async fn resume_pause(session: &FirefoxSession, id: &str) {
    let found = session.debuggers.lock().await.get(id).cloned();
    if let Some(shared) = found {
        let entry = shared.lock().await;
        let pause = current_pause(&entry);
        let _ = paused_thread(&entry.debugger, pause.as_ref())
            .resume()
            .await;
    }
}

/// Runs `operation` on tab `id` unless the tab's debugger pauses first:
/// then the pause, for input actions whose effect happened anyway (see
/// [`unless_paused`]).
pub(crate) async fn race_pause<T>(
    session: &FirefoxSession,
    id: &str,
    operation: impl std::future::Future<Output = T>,
) -> Result<T, Interruption> {
    let operation = std::pin::pin!(operation);
    race_pause_for(session, (id, None), (operation, Duration::ZERO)).await
}

/// [`race_pause`] for what runs in `tab`, the page of tab `id` or a frame of it: only a
/// pause that holds it counts ([`Threads::stops`]).
pub(crate) async fn race_held<T>(
    session: &FirefoxSession,
    (id, tab): (&str, &bidi_browser_lite::Tab),
    operation: impl std::future::Future<Output = T>,
) -> Result<T, Interruption> {
    let operation = std::pin::pin!(operation);
    race_pause_for(session, (id, Some(tab)), (operation, Duration::ZERO)).await
}

/// [`race_pause`], or [`race_held`] with the tab, `operation` having some time more to
/// end once the tab paused.
async fn race_pause_for<T>(
    session: &FirefoxSession,
    (id, tab): (&str, Option<&bidi_browser_lite::Tab>),
    (mut operation, more): (Pin<&mut impl std::future::Future<Output = T>>, Duration),
) -> Result<T, Interruption> {
    let Some(threads) = Threads::of(session, (id, tab)).await else {
        return Ok(operation.await);
    };
    let before = threads.paused().map_or(0, |pause| pause.seq);
    let paused = async {
        loop {
            tokio::time::sleep(PAUSE_POLL).await;
            if let Some(now) = threads.paused().filter(|pause| pause.seq > before) {
                return pause_location(&threads.debugger, &now).await;
            }
        }
    };
    let location = tokio::select! {
        biased;
        outcome = operation.as_mut() => return Ok(outcome),
        location = paused => location,
    };
    let ended = tokio::time::timeout(more, operation).await;
    ended.map_err(|_| Interruption::Paused(location))
}

/// What holds `tab`, the page of tab `id` or a frame of it, if it is a pause.
pub(crate) async fn held(
    session: &FirefoxSession,
    on: (&str, &bidi_browser_lite::Tab),
) -> Option<Interruption> {
    let Paused(at) = paused_here(session, on).await?;
    Some(Interruption::Paused(at))
}

/// Where `tab`, the page of tab `id` or a frame of it, is paused, if it is.
pub(crate) async fn paused_here(
    session: &FirefoxSession,
    (id, tab): (&str, &bidi_browser_lite::Tab),
) -> Option<Paused> {
    let threads = Threads::of(session, (id, Some(tab))).await?;
    let pause = threads.paused()?;
    Some(Paused(pause_location(&threads.debugger, &pause).await))
}

/// The threads of a tab whose pauses stop something of a call.
struct Threads {
    debugger: Debugger,
    pauses: Arc<Pauses>,
    runs: Runs,
}

/// Where that runs.
#[derive(Clone, Copy, PartialEq)]
enum Runs {
    /// Anywhere in the tab.
    Anywhere,
    /// In its page.
    InPage,
    /// In a frame of its page.
    InFrame,
}

impl Threads {
    /// Those of tab `id` of `session` that stop what runs in `tab`, its page or a frame of
    /// it, or anywhere in it; `None` without a debugger.
    async fn of(
        session: &FirefoxSession,
        (id, tab): (&str, Option<&bidi_browser_lite::Tab>),
    ) -> Option<Self> {
        let shared = session.debuggers.lock().await.get(id).cloned()?;
        let entry = shared.lock().await;
        let runs = match tab.map(|tab| tab.context_id() == entry.context) {
            None => Runs::Anywhere,
            Some(true) => Runs::InPage,
            Some(false) => Runs::InFrame,
        };
        Some(Self {
            debugger: entry.debugger.clone(),
            pauses: entry.pauses.clone(),
            runs,
        })
    }

    /// Forgets the pauses of `before`, when another document took the place of the tab's.
    /// Its service workers go on, paused.
    fn replaced(&self, before: &[PauseInfo]) {
        let services = self.debugger.service_worker_targets();
        let goes_on = |pause: &PauseInfo| {
            let mut services = services.iter();
            services.any(|worker| Some(&worker.actor) == pause.target.as_ref())
        };
        let mut kept = self.pauses.kept();
        kept.retain(|pause| !before.contains(pause) || goes_on(pause));
    }

    /// The last pause of one of them.
    fn paused(&self) -> Option<PauseInfo> {
        let live = live_pauses(&self.debugger, &self.pauses);
        live.into_iter().rfind(|pause| self.stops(pause))
    }

    /// Whether `pause` stops it: a page runs on while one of its workers is paused, or a
    /// frame of it of another origin, and that frame while a worker is. Which of its
    /// frames a pause is in is not told.
    fn stops(&self, pause: &PauseInfo) -> bool {
        match self.runs {
            Runs::Anywhere => true,
            Runs::InFrame => !self.in_a_worker(pause),
            Runs::InPage => {
                let frames = self.debugger.frame_targets();
                let mut frames = frames.iter().map(|frame| Some(&frame.actor));
                !self.in_a_worker(pause) && !frames.any(|frame| frame == pause.target.as_ref())
            }
        }
    }

    /// Whether `pause` is that of a worker of the tab.
    fn in_a_worker(&self, pause: &PauseInfo) -> bool {
        let workers = self.debugger.worker_targets();
        let services = self.debugger.service_worker_targets();
        let mut all = workers.iter().chain(&services).map(|one| Some(&one.actor));
        all.any(|worker| worker == pause.target.as_ref())
    }

    /// The pauses of the page and of its frames: an input goes to no worker.
    fn of_documents(&self) -> Vec<PauseInfo> {
        let mut live = live_pauses(&self.debugger, &self.pauses);
        live.retain(|pause| !self.in_a_worker(pause));
        live
    }
}

/// How long an input that a pause stopped may take to end once the page runs on
/// ([`finish_inputs`]), and how often it is asked whether it did.
const INPUTS_WAIT: Duration = Duration::from_secs(1);
const INPUTS_POLL: Duration = Duration::from_millis(100);

/// Has an input that a pause of the tab of `threads` stopped in its middle end in that page,
/// before another takes its place: Firefox gives the one that comes what is left of it, and
/// may give it the press too (a click 14 times in 50, and a key 16, Firefox 162). The page
/// runs on for that, past what pauses it meanwhile, as it does on Chrome when it is left so.
/// One that is paused with no input on its way, as they are `over`, stays paused.
async fn finish_inputs<F: std::future::Future<Output = ()>>(
    threads: &Threads,
    over: impl Fn() -> F,
) {
    let deadline = tokio::time::Instant::now() + INPUTS_WAIT;
    while tokio::time::Instant::now() < deadline {
        let paused = threads.of_documents();
        if tokio::time::timeout(INPUTS_POLL, over()).await.is_ok() {
            return;
        }
        for pause in paused {
            let thread = paused_thread(&threads.debugger, Some(&pause));
            let _ = thread.resume().await;
        }
    }
}

/// Runs `acting`, which sends `tab`, the page of tab `id` or a frame of it, an input, and
/// says what blocked that before it answered, if anything: also a pause. Nothing is sent
/// to a page that is blocked already, as one is that a dialog or a pause blocked
/// since the call began ([`Interruption::Missed`]): Firefox drops it, answering as if
/// it were done (measured on Firefox 162). Where something may pause the page, what
/// the call led to so far runs first (the scroll of its element into view, its focus),
/// or it would pause it as the input comes, and so does after it what the input led
/// to, as the thread's state is told apart from the answer. A dialog that opens as
/// the input is sent is not told from one that the input opened: Firefox says so up
/// to 5 ms after the answer then, and 4.5 ms after at the least otherwise.
pub(crate) async fn race_input(
    session: &FirefoxSession,
    (id, tab): (&str, &bidi_browser_lite::Tab),
    acting: impl std::future::Future<Output = Result<Option<Interruption>, BackendError>>,
) -> Result<Option<Interruption>, BackendError> {
    let running_on = may_pause(session, id).await;
    let run_on = async || {
        let ran = match running_on {
            true => race_held(session, (id, tab), super::page::run_on(tab)).await,
            false => Ok(None),
        };
        match ran.unwrap_or_else(Some) {
            None => held(session, (id, tab)).await,
            blocked => blocked,
        }
    };
    let by = match run_on().await {
        None => session.open_dialog(id).await.map(Interruption::Dialog),
        blocked => blocked,
    };
    if let Some(by) = by {
        return Ok(Some(Interruption::Missed(Box::new(by))));
    }
    let blocked = match race_held(session, (id, tab), acting).await {
        Ok(acted) => acted?,
        Err(paused) => Some(paused),
    };
    Ok(match blocked {
        None => run_on().await,
        blocked => blocked,
    })
}

/// Whether something may pause tab `id` of `session`, by itself or by what a call
/// leads to.
async fn may_pause(session: &FirefoxSession, id: &str) -> bool {
    let found = session.debuggers.lock().await.get(id).cloned();
    match found {
        Some(shared) => pauses(&*shared.lock().await),
        None => false,
    }
}

/// Whether the tab of `entry` has a breakpoint, or pauses on exceptions.
fn pauses(entry: &TabDebugger) -> bool {
    !entry.breakpoints.is_empty() || entry.pause_on_exceptions != debugging::PauseOnExceptions::None
}

/// Runs `operation` on tab `id` unless the tab pauses in the debugger or
/// opens a JavaScript dialog (`dialog`, kept by the event pump) first: then
/// what blocked it. For the wait after an input action, which a handler
/// blocking the page after an async step (an `await`, a timer) would keep
/// waiting for its limit (ISSUE-65).
pub(crate) async fn race_blockers<T>(
    session: &FirefoxSession,
    id: &str,
    dialog: &tokio::sync::Mutex<crate::handler::dialogs::DialogState>,
    operation: impl std::future::Future<Output = T>,
) -> Result<T, Interruption> {
    let opened = async {
        loop {
            tokio::time::sleep(PAUSE_POLL).await;
            if let Some(open) = dialog.lock().await.open.clone() {
                return open;
            }
        }
    };
    let raced = async {
        tokio::select! {
            biased;
            outcome = operation => Ok(outcome),
            open = opened => Err(open),
        }
    };
    match race_pause(session, id, raced).await {
        Ok(Ok(outcome)) => Ok(outcome),
        Ok(Err(open)) => Err(Interruption::Dialog(open)),
        Err(paused) => Err(paused),
    }
}

/// How often a call racing a pause ([`race_pause`]) reads the thread
/// state the state task keeps.
pub(super) const PAUSE_POLL: Duration = Duration::from_millis(25);

/// `set_breakpoint`: Firefox breakpoints are set by URL (spike H17).
/// `line_number` is 0-based as on Chrome.
pub(crate) async fn set_breakpoint(
    params: CallToolRequestParams,
    handler: &McpHandler,
) -> ToolResult {
    let args: SetBreakpointTool = parse_args(params)?;
    let Some(url) = args.url.clone() else {
        return Err(CallToolError::from_message(
            "On Firefox set breakpoints by `url` (script_id and script_hash are Chrome concepts)",
        ));
    };
    // RDP lines are 1-based.
    let Some(line) = args.line_number.checked_add(1) else {
        return Err(CallToolError::from_message("line_number is out of range"));
    };
    let session = handler.firefox(args.instance_id.as_deref()).await?;
    let set = with_debugger(&session, args.tab_id.as_deref(), async |entry| {
        // One list of the loaded scripts gives the URL, the column and
        // whether the breakpoint binds: the watcher can announce a script
        // after its thread lists it (#343: right after `navigate`, one
        // loaded was said not to be).
        let sources = every_source(&entry.debugger).await;
        let url = source_url(&sources, &url)?;
        let target = BreakpointTarget {
            url: &url,
            line,
            agent_line: args.line_number,
        };
        let column = bound_column(&entry.debugger, &sources, &target, args.column_number).await?;
        let loaded = sources.iter().any(|s| s.url.as_deref() == Some(&*url));
        let location = BreakpointLocation {
            source_url: url.clone(),
            line,
            column: Some(column),
        };
        not_set_yet(entry, &location, args.line_number)?;
        let condition = args.condition_at(&url);
        let bound = entry
            .debugger
            .set_breakpoint_resolved(&location, condition.as_deref())
            .await
            .map_err(|e| breakpoint_error(&e, &url, args.line_number))?;
        let id = entry.breakpoints.add(bound.location.clone());
        sync_pauses(entry).await;
        Ok(BreakpointSet {
            id,
            url: Some(url.clone()),
            line: args.line_number,
            column: bound.location.column,
            resolved: bound.resolved || loaded,
            condition: args.condition.clone(),
            log: args.log.clone(),
            note: (!loaded).then(|| exact_column(column)),
        })
    })
    .await?;
    Ok(set.reply())
}

/// What the reply says of a breakpoint at `column` of a script not loaded
/// yet: Firefox pauses at that exact column or never, and its breakpoint
/// list takes none without a column (#371; Chrome pauses at the first
/// breakable one from there).
fn exact_column(column: u32) -> String {
    format!(
        "Firefox pauses only if column_number {column} is a breakable position of the line, such as where its code starts (0 is not on an indented line): if it does not pause, set it again once the script is loaded, without column_number."
    )
}

/// Why a breakpoint without a column is refused before a script with `url`
/// loads.
fn needs_column(url: &str) -> String {
    format!(
        "no loaded script has the URL {url}: give the column_number where the line's code starts (Firefox pauses at no other before the script loads), or set the breakpoint once the script is loaded"
    )
}

/// The URL of the loaded source a breakpoint `url` names: itself when
/// absolute, else the one source whose URL ends with it (ISSUE-87).
/// Firefox binds by exact URL, so a relative one no source ends with is
/// refused. `sources` are the loaded ones ([`every_source`]).
fn source_url(sources: &[SourceInfo], url: &str) -> Result<String, BackendError> {
    let loaded = sources.iter().filter_map(|source| source.url.as_deref());
    match debugging::resolve_script_url(url, loaded) {
        Ok(Some(found)) => Ok(found),
        Ok(None) => Err(BackendError::InvalidArgument(format!(
            "no loaded script's URL ends with '{url}': give the script's absolute URL ('search_scripts' lists them)"
        ))),
        Err(several) => Err(BackendError::InvalidArgument(several)),
    }
}

/// Fails when a breakpoint of the tab is at `location` already: Firefox
/// keeps one per location (`line` is the agent's 0-based line).
fn not_set_yet(
    entry: &TabDebugger,
    location: &BreakpointLocation,
    line: u32,
) -> Result<(), BackendError> {
    let Some(id) = entry.breakpoints.id_of(location) else {
        return Ok(());
    };
    let column = location.column.unwrap_or_default();
    let url = &location.source_url;
    Err(BackendError::InvalidArgument(format!(
        "Breakpoint {id} is already set there (line_number {line}, column_number {column} of {url}): Firefox keeps one breakpoint per location. Use {id}, or remove it first."
    )))
}

/// A line a breakpoint is asked for.
struct BreakpointTarget<'a> {
    url: &'a str,
    /// 1-based, as RDP counts.
    line: u32,
    /// 0-based, as the agent gave it (for messages).
    agent_line: u32,
}

/// The column a breakpoint binds to. Firefox silently ignores a breakpoint
/// at a column it cannot break on, so once a script with the URL is loaded
/// the column is the first breakable one at or after the asked one (as
/// Chrome does), or the first of the line when none is asked. Without a
/// loaded script a given column is kept (it binds when the script loads,
/// if it can break there: [`exact_column`]).
/// `sources` are the loaded ones ([`every_source`]).
async fn bound_column(
    debugger: &Debugger,
    sources: &[SourceInfo],
    target: &BreakpointTarget<'_>,
    asked: Option<u32>,
) -> Result<u32, BackendError> {
    let BreakpointTarget {
        url, agent_line, ..
    } = *target;
    let columns = breakable_columns(debugger, sources, url, target.line).await?;
    match (columns, asked) {
        (None, Some(asked)) => Ok(asked),
        (None, None) => Err(BackendError::InvalidArgument(needs_column(url))),
        (Some(columns), asked) => {
            let from = asked.unwrap_or(0);
            columns
                .into_iter()
                .filter(|c| *c >= from)
                .min()
                .ok_or_else(|| {
                    BackendError::InvalidArgument(debugging::no_position(url, agent_line, asked))
                })
        }
    }
}

/// The breakable columns of `line` (1-based) in every source of `loaded`
/// with `url` (a page has one source per inline script), or `None` when
/// none has it.
async fn breakable_columns(
    debugger: &Debugger,
    loaded: &[SourceInfo],
    url: &str,
    line: u32,
) -> Result<Option<Vec<u32>>, BackendError> {
    let sources: Vec<_> = loaded
        .iter()
        .filter(|source| source.url.as_deref() == Some(url))
        .collect();
    if sources.is_empty() {
        return Ok(None);
    }
    let query = serde_json::json!({ "query": {
        "start": { "line": line, "column": 0 },
        "end": { "line": line.saturating_add(1), "column": 0 },
    } });
    let mut columns = Vec::new();
    for source in sources {
        let reply = debugger
            .client()
            .request(&source.actor, "getBreakpointPositionsCompressed", &query)
            .await
            .map_err(|e| rdp_error("getBreakpointPositionsCompressed", &e))?;
        let positions = reply.body["positions"][line.to_string()].as_array();
        columns.extend(
            positions
                .into_iter()
                .flatten()
                .filter_map(Value::as_u64)
                .filter_map(|c| u32::try_from(c).ok()),
        );
    }
    Ok(Some(columns))
}

/// A refused breakpoint, worded with the agent's 0-based line (bidi-lite's
/// messages count lines from 1).
fn breakpoint_error(error: &BidiError, url: &str, line: u32) -> BackendError {
    match error {
        BidiError::ProtocolError { error, message, .. } if error == codes::INVALID_ARGUMENT => {
            let reason = if message.contains("no breakable position") {
                debugging::no_position(url, line, None)
            } else if message.contains("no loaded source") {
                needs_column(url)
            } else {
                message.clone()
            };
            BackendError::InvalidArgument(reason)
        }
        other => rdp_error("setBreakpoint", other),
    }
}

/// `remove_breakpoint` by MCP id.
pub(crate) async fn remove_breakpoint(
    params: CallToolRequestParams,
    handler: &McpHandler,
) -> ToolResult {
    let args: RemoveBreakpointTool = parse_args(params)?;
    let session = handler.firefox(args.instance_id.as_deref()).await?;
    with_debugger(&session, args.tab_id.as_deref(), async |entry| {
        let location = entry
            .breakpoints
            .get(&args.breakpoint_id)
            .map_err(BackendError::InvalidArgument)?
            .clone();
        entry
            .debugger
            .remove_breakpoint(&location)
            .await
            .map_err(|e| rdp_error("removeBreakpoint", &e))?;
        entry.breakpoints.remove(&args.breakpoint_id);
        sync_pauses(entry).await;
        Ok(())
    })
    .await?;
    Ok(debugging::removed(&args.breakpoint_id))
}

/// Has the thread of the last pause go on as `go` asks, and gives that pause (`None` for
/// one that is not known yet, of the tab's own thread). Firefox refuses for a thread that
/// runs already: its pause is forgotten, and the one before it is the last.
async fn gone_on(
    entry: &TabDebugger,
    go: impl AsyncFn(&TargetThread) -> Result<(), BidiError>,
) -> Result<Option<PauseInfo>, BidiError> {
    loop {
        let pause = current_pause(entry);
        let went = go(&paused_thread(&entry.debugger, pause.as_ref())).await;
        match (went, pause) {
            (Err(refused), Some(pause)) if not_paused_refusal(&refused) => {
                entry.pauses.forget(&pause);
                if current_pause(entry).is_none() {
                    return Err(refused);
                }
            }
            (went, pause) => return went.map(|()| pause),
        }
    }
}

/// `resume`: reports a pause that follows right away (another breakpoint), or that
/// another thread of the tab is in.
pub(crate) async fn resume(params: CallToolRequestParams, handler: &McpHandler) -> ToolResult {
    let ids: TargetArgs = parse_args(params)?;
    let session = handler.firefox(ids.instance_id.as_deref()).await?;
    let halt = with_debugger(&session, ids.tab_id.as_deref(), async |entry| {
        let known = entry.pauses.kept().iter().map(|pause| pause.seq).max();
        let ended = match gone_on(entry, TargetThread::resume).await {
            Ok(ended) => ended,
            // Nothing paused: the same answer as Chrome (ISSUE-66).
            Err(e) if not_paused_refusal(&e) => return Ok(None),
            Err(e) => return Err(rdp_error("resume", &e)),
        };
        let is_next = |now: &PauseInfo| Some(now.seq) > known;
        let next = next_pause(entry, is_next, debugging::RESUME_WAIT).await;
        Ok(Some(halted(entry, next, ended.as_ref()).await))
    })
    .await?;
    match halt {
        Some(halt) => Ok(debugging::resumed(halt.as_ref())),
        None => Ok(debugging::nothing_to_resume()),
    }
}

/// Where the tab is paused once the thread of `ended` went on from it, if it is: in the
/// `next` pause, or in that of another of its threads.
async fn halted(
    entry: &TabDebugger,
    next: Option<PauseInfo>,
    ended: Option<&PauseInfo>,
) -> Option<Halt> {
    if let Some(next) = next {
        let at = pause_location(&entry.debugger, &next).await;
        return at.map(Halt::Again);
    }
    let left = pause_left(entry, ended)?;
    let at = pause_location(&entry.debugger, &left).await;
    at.map(Halt::Beside)
}

/// `step_over`: steps, then reports where the thread stopped (0-based).
pub(crate) async fn step_over(params: CallToolRequestParams, handler: &McpHandler) -> ToolResult {
    step(params, handler, Step::Over).await
}

/// `step_into`: RDP `resume` with `resumeLimit: step`.
pub(crate) async fn step_into(params: CallToolRequestParams, handler: &McpHandler) -> ToolResult {
    step(params, handler, Step::Into).await
}

/// `step_out`: RDP `resume` with `resumeLimit: finish`.
pub(crate) async fn step_out(params: CallToolRequestParams, handler: &McpHandler) -> ToolResult {
    step(params, handler, Step::Out).await
}

/// Steps the paused thread (`resumeLimit` `next`, `step` or `finish`), then
/// reports where it stopped (0-based; see [`stopped_again`]), or where another one is
/// paused.
async fn step(params: CallToolRequestParams, handler: &McpHandler, step: Step) -> ToolResult {
    let ids: TargetArgs = parse_args(params)?;
    let session = handler.firefox(ids.instance_id.as_deref()).await?;
    let halt = with_debugger(&session, ids.tab_id.as_deref(), async |entry| {
        current_pause(entry).ok_or_else(not_paused)?;
        let _stepping = entry.stepping.clone().lock_owned().await;
        let (stepping, limit) = match step {
            Step::Over => (gone_on(entry, TargetThread::step_over).await, "next"),
            Step::Into => (gone_on(entry, TargetThread::step_into).await, "step"),
            Step::Out => (gone_on(entry, TargetThread::step_out).await, "finish"),
        };
        let before = stepped_from(stepping, limit)?;
        let next = stopped_again(entry, &before, debugging::STEP_WAIT).await;
        Ok(halted(entry, next, Some(&before)).await)
    })
    .await?;
    Ok(debugging::stepped(step, halt.as_ref()))
}

/// The pause that the thread which [`gone_on`] stepped (`stepping`, with that `limit`) was
/// in, or why it was not.
fn stepped_from(
    stepping: Result<Option<PauseInfo>, BidiError>,
    limit: &str,
) -> Result<PauseInfo, BackendError> {
    match stepping {
        Ok(before) => before.ok_or_else(not_paused),
        Err(e) if not_paused_refusal(&e) => Err(not_paused()),
        Err(e) => Err(rdp_error(&format!("resume {limit}"), &e)),
    }
}

/// Where the thread that was stepped from `before` stops within `limit`, whatever other
/// one pauses meanwhile; or any, once its own is gone with its document. A step that did
/// not stop leaves nothing armed ([`disarm`]).
async fn stopped_again(
    entry: &TabDebugger,
    before: &PauseInfo,
    limit: Duration,
) -> Option<PauseInfo> {
    let thread = paused_thread(&entry.debugger, Some(before));
    let its_own = |now: &PauseInfo| {
        let target = before.target.as_deref();
        let gone = target.is_some_and(|target| entry.debugger.thread_of(target).is_none());
        now.seq > before.seq && (now.target == before.target || gone)
    };
    let next = next_pause(entry, its_own, limit).await;
    if next.is_none() {
        disarm(entry, &thread).await;
    }
    next
}

/// Ends a step that did not stop within its wait, so the thread runs with
/// nothing armed: a step leaving the outermost frame has no caller to stop
/// in, and Firefox's debugger then pauses in the next script to run (its
/// `onEnterFrame` hook), which caught the next `evaluate_js` after the
/// step answered `paused: false` (#283). An `interrupt` pauses the idle
/// thread, dropping its stepping hooks, and a `resume` without a limit
/// lets it run again. A thread that paused meanwhile stays so (Firefox
/// answers the `interrupt` without its type).
async fn disarm(entry: &TabDebugger, thread: &TargetThread) {
    let interrupt = serde_json::json!({ "when": null });
    let client = entry.debugger.client();
    let reply = client
        .request(thread.thread_actor(), "interrupt", interrupt)
        .await;
    if reply.is_ok_and(|packet| packet.r#type.as_deref() == Some("interrupt")) {
        let _ = thread.resume().await;
    }
}

/// Whether a pause's `why` is that of an `interrupt` sent to pause the
/// thread at once: the server's own ([`disarm`]), resumed at once, so
/// not a pause the tab keeps ([`apply_states`]).
fn interrupted_at_once(why: &Value) -> bool {
    why["type"] == "interrupted" && why["onNext"] != true
}

/// `call_stack`: the paused thread's frames (RDP `frames`), at most
/// `debugging::MAX_STACK_FRAMES`.
pub(crate) async fn call_stack(params: CallToolRequestParams, handler: &McpHandler) -> ToolResult {
    let ids: TargetArgs = parse_args(params)?;
    let session = handler.firefox(ids.instance_id.as_deref()).await?;
    let stack = with_debugger(&session, ids.tab_id.as_deref(), async |entry| {
        let pause = current_pause(entry).ok_or_else(not_paused)?;
        let thread = paused_thread(&entry.debugger, Some(&pause));
        // One more than shown: to tell a stack that was cut.
        let count = u32::try_from(debugging::MAX_STACK_FRAMES + 1).unwrap_or(u32::MAX);
        let frames = thread
            .frames(0, count)
            .await
            .map_err(|e| rdp_error("frames", &e))?;
        Ok(stack_of(&entry.debugger, &pause, &frames).await)
    })
    .await?;
    Ok(stack.reply())
}

/// `pause_on_exceptions`: the thread configuration's `pauseOnExceptions`
/// and `ignoreCaughtExceptions`, for the tab and its frames.
pub(crate) async fn pause_on_exceptions(
    params: CallToolRequestParams,
    handler: &McpHandler,
) -> ToolResult {
    use crate::handler::cdp_domains::debugger::call_stack::PauseOnExceptionsTool;
    use bidi_browser_lite::bidi_lite::rdp::resources::PauseOnExceptions as Rdp;
    let args: PauseOnExceptionsTool = parse_args(params)?;
    let mode = match args.state {
        debugging::PauseOnExceptions::None => Rdp::None,
        debugging::PauseOnExceptions::Uncaught => Rdp::Uncaught,
        debugging::PauseOnExceptions::All => Rdp::All,
    };
    let session = handler.firefox(args.instance_id.as_deref()).await?;
    with_debugger(&session, args.tab_id.as_deref(), async |entry| {
        let setting = entry.debugger.set_pause_on_exceptions(mode).await;
        setting.map_err(|e| rdp_error("updateConfiguration", &e))?;
        entry.pause_on_exceptions = args.state;
        sync_pauses(entry).await;
        Ok(())
    })
    .await?;
    Ok(args.state.reply_on_firefox())
}

/// `evaluate_on_call_frame`: in the top frame of the current pause, or the
/// frame `frame_index` names.
pub(crate) async fn evaluate_on_call_frame(
    params: CallToolRequestParams,
    handler: &McpHandler,
) -> ToolResult {
    use crate::handler::cdp_domains::debugger::evaluate_on_call_frame::no_such_frame;
    let args: EvaluateOnCallFrameTool = parse_args(params)?;
    // Firefox's debugger evaluates in a frame, not in one of its scopes.
    if args.scope.is_some_and(|scope| scope > 0) {
        return Err(CallToolError::from_message(FIREFOX_SCOPE));
    }
    let session = handler.firefox(args.instance_id.as_deref()).await?;
    let browser = session.browser().await?;
    let rdp = browser.rdp_client().await.map_err(super::lifecycle_error)?;
    let index = args.index();
    let value = with_debugger(&session, args.tab_id.as_deref(), async |entry| {
        let pause = current_pause(entry).ok_or_else(not_paused)?;
        let thread = paused_thread(&entry.debugger, Some(&pause));
        let count = u32::try_from(index.saturating_add(1)).unwrap_or(u32::MAX);
        let frames = thread
            .frames(0, count)
            .await
            .map_err(|e| rdp_error("frames", &e))?;
        if index > 0 && frames.len() <= index {
            return Err(BackendError::InvalidArgument(no_such_frame(
                index,
                frames.len(),
            )));
        }
        let top = frames.get(index).ok_or_else(not_paused)?;
        let evaluation = thread
            .evaluate_on_frame(&top.actor, &args.expression)
            .await
            .map_err(|e| rdp_error("evaluateJSAsync", &e))?;
        if let Some(exception) = evaluation.exception {
            let thrown = super::grip::thrown(&evaluation.raw, &exception);
            return Err(BackendError::InvalidArgument(debugging::frame_exception(
                &thrown,
            )));
        }
        // Read as evaluate_js reads a value: a grip only previews it.
        let console = super::frame_value::Console {
            rdp: &rdp,
            thread: &thread,
        };
        super::frame_value::read(&console, &evaluation.result).await
    })
    .await?;
    Ok(value.reply())
}

/// Why `evaluate_on_call_frame` refuses a `scope` on Firefox (ISSUE-100).
const FIREFOX_SCOPE: &str = "'scope' is not available on Firefox: its debugger evaluates in the frame's innermost scope only (Chrome 156 or later can evaluate in an enclosing one); omit it, or pass 0";

/// `search_scripts`: same query language and output as on Chrome; scripts
/// are identified by their source actor, with their URL as `scriptHash` too.
/// An inline script is read within its span of its document, which
/// Firefox gives as its source (#222).
pub(crate) async fn search_scripts(
    params: CallToolRequestParams,
    handler: &McpHandler,
) -> ToolResult {
    let args: SearchScriptsTool = parse_args(params)?;
    let session = handler.firefox(args.instance_id.as_deref()).await?;
    let (_, tab) = session.tab(args.tab_id.as_deref()).await?;
    let report = with_debugger(&session, args.tab_id.as_deref(), async |entry| {
        // Source actors name their process: frames' never collide.
        let (sources, replies) = listed_sources(&entry.debugger).await;
        let spans = super::inline_sources::inline_spans(&replies);
        let sources: Vec<_> = sources.into_iter().filter(|s| s.url.is_some()).collect();
        if args.query.is_empty() {
            return Ok(format!("Total cached scripts: {}", sources.len()));
        }
        // An inline script without its span is the whole document, as is
        // every other one of its page.
        let mut report = SearchReport::once_per_place();
        let mut held = Vec::new();
        for source in sources {
            match entry.debugger.source_text(&source.actor).await {
                Ok(code) => {
                    let url = source.url.clone().unwrap_or_default();
                    let span = spans.get(&source.actor);
                    let (text, start) = super::inline_sources::script_text(&code, span);
                    held.push(text.replace("\r\n", "\n"));
                    report.add_source(
                        &args.query,
                        &ScriptText {
                            id: &source.actor,
                            hash: &url,
                            url: &url,
                            source: text,
                            start,
                        },
                    );
                }
                Err(e) => report.add_error(&source.actor, e.to_string()),
            }
        }
        // An inline script that ran and that Firefox collected is gone from
        // the debugger, as on Chrome (ISSUE-62): it is searched in the
        // page's `<script>` elements, unless a source read holds its text
        // (a source without its span is the whole document; the page has
        // LF line ends). Not while paused: the page runs no script then.
        let special = matches!(args.query.as_str(), "debug" | "@source");
        if !special
            && current_pause(entry).is_none()
            && let Ok(page) = super::page::run_snippet(&tab.tab, INLINE_SCRIPTS).await
        {
            let holds = |text: &str| {
                let text = text.replace("\r\n", "\n");
                held.iter().any(|source| source.contains(&text))
            };
            report.add_released_inline(&args.query, &page, holds);
        }
        Ok(report.text(&args.query))
    })
    .await?;
    Ok(text(report))
}

fn text(value: impl Into<String>) -> CallToolResult {
    CallToolResult::text_content(vec![value.into().into()])
}

/// Detaches every tab's debugger (`detach` removes breakpoints first).
pub(crate) async fn detach_all(session: &FirefoxSession) {
    let debuggers: Vec<_> = session.debuggers.lock().await.drain().collect();
    for (_, tab) in debuggers {
        let debugger = tab.lock().await.debugger.clone();
        let _ = debugger.detach().await;
    }
}

/// Detaches the debugger of one tab that closed, if any ([`let_go`]).
pub(crate) async fn detach_tab(session: &FirefoxSession, tab_id: &str) {
    let debugger = session.debuggers.lock().await.remove(tab_id);
    if let Some(debugger) = debugger {
        let_go(&session.tabs, vec![debugger]).await;
    }
}

/// An RDP actor id, with the shortcuts `thread`, `console` (the tab's
/// debugger, attached if needed) and `root`.
pub(crate) async fn resolve_actor(
    session: &FirefoxSession,
    tab_id: Option<&str>,
    to: &str,
) -> Result<String, BackendError> {
    match to {
        "thread" => {
            with_debugger(session, tab_id, async |entry| {
                Ok(entry.debugger.thread_actor())
            })
            .await
        }
        "console" => {
            with_debugger(session, tab_id, async |entry| {
                Ok(entry.debugger.console_actor())
            })
            .await
        }
        other => Ok(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bidi_browser_lite::bidi_lite::rdp::debugger::parse_thread_states;
    use bidi_browser_lite::bidi_lite::rdp::protocol::RdpPacket;
    use serde_json::json;

    /// REV-15: a line number at the top of the range is an argument error,
    /// not an overflow, and nothing reaches the browser.
    #[tokio::test]
    async fn huge_line_number_is_an_argument_error() {
        // Given a Firefox default instance that was never launched
        let mut handler = crate::handler::test_handler();
        handler.default_browser = crate::backend::BrowserKind::Firefox;
        // When set_breakpoint asks for line u32::MAX
        let args = serde_json::json!({"url": "http://127.0.0.1/app.js", "line_number": u32::MAX});
        let call = serde_json::from_value(
            serde_json::json!({"name": "set_breakpoint", "arguments": args}),
        )
        .unwrap();
        let error = set_breakpoint(call, &handler).await.unwrap_err();
        // Then the error names the argument
        assert!(error.to_string().contains("line_number"), "{error}");
    }

    fn packet(text: &str) -> RdpPacket {
        RdpPacket::parse(text).unwrap()
    }

    /// The last of `pauses`, which the tools act on.
    fn last(pauses: &Pauses) -> Option<PauseInfo> {
        pauses.kept().last().cloned()
    }

    /// RDP-05: A pause is tracked once even though Firefox announces it twice.
    #[test]
    fn double_pause_announcement_tracked_once() {
        let pause = Pauses::default();
        let resource = packet(include_str!(
            "../../../tests/fixtures/rdp/resources-thread-state-paused.json"
        ));
        apply_states(
            &pause,
            resource.from.as_deref(),
            parse_thread_states(&resource),
        );
        let first = last(&pause);
        apply_states(
            &pause,
            resource.from.as_deref(),
            parse_thread_states(&resource),
        );
        assert!(first.is_some(), "the pause is tracked");
        assert_eq!(last(&pause), first, "a second announcement changes nothing");
        let resumed = packet(include_str!(
            "../../../tests/fixtures/rdp/resources-thread-state-resumed.json"
        ));
        apply_states(
            &pause,
            resumed.from.as_deref(),
            parse_thread_states(&resumed),
        );
        assert!(last(&pause).is_none());
    }

    /// ISSUE-63 (Firefox): a step or resume that stops at the same place
    /// again (the same breakpoint in the next iteration of a loop) is a new
    /// pause, so `step_over` and `resume` report it instead of waiting and
    /// answering `paused: false`.
    #[test]
    fn pausing_again_at_the_same_place_is_a_new_pause() {
        // Given a thread paused at a breakpoint
        let pause = Pauses::default();
        let paused = packet(include_str!(
            "../../../tests/fixtures/rdp/resources-thread-state-paused.json"
        ));
        let resumed = packet(include_str!(
            "../../../tests/fixtures/rdp/resources-thread-state-resumed.json"
        ));
        let apply = |p: &RdpPacket| apply_states(&pause, p.from.as_deref(), parse_thread_states(p));
        apply(&paused);
        let first = last(&pause);
        // When it resumes and stops at the same breakpoint
        apply(&resumed);
        apply(&paused);
        // Then the pause differs from the first one
        let second = last(&pause);
        assert!(first.is_some() && second.is_some());
        assert_ne!(first, second);
    }

    /// #283 (Firefox): the pause of the server's own `interrupt` (sent to
    /// pause the thread at once, and resumed at once) is not kept; one
    /// asked for on the next script (`onNext`) would be.
    #[test]
    fn the_servers_own_interrupt_is_not_a_pause() {
        let fixture =
            include_str!("../../../tests/fixtures/rdp/resources-thread-state-paused.json");
        let with_why = |why: Value| {
            let mut paused: Value = serde_json::from_str(fixture).unwrap();
            paused["array"][0][1][0]["why"] = why;
            packet(&paused.to_string())
        };
        for (why, kept) in [
            (
                serde_json::json!({"type": "interrupted", "onNext": false}),
                false,
            ),
            (
                serde_json::json!({"type": "interrupted", "onNext": true}),
                true,
            ),
            (serde_json::json!({"type": "breakpoint"}), true),
        ] {
            // Given a thread running, When it pauses for `why`
            let pause = Pauses::default();
            let paused = with_why(why.clone());
            apply_states(&pause, paused.from.as_deref(), parse_thread_states(&paused));
            // Then the pause is kept, or not
            assert_eq!(last(&pause).is_some(), kept, "{why}");
        }
    }

    /// #283 (Firefox): a step that did not stop is ended: an `interrupt`
    /// that pauses the thread at once (Firefox answers it with its type),
    /// then a `resume` without a limit, which drops the step's hooks. An
    /// `interrupt` Firefox answers without its type found the thread
    /// paused already: nothing is resumed.
    #[tokio::test]
    async fn a_step_that_did_not_stop_is_ended() {
        for paused_it in [true, false] {
            // Given a tab whose debugger is attached, its thread running
            let mock = ts::firefox_with_debugger().await;
            let rdp = mock.rdp().unwrap();
            let handler = ts::handler(&mock);
            set_breakpoint(breakpoint(0, None), &handler).await.unwrap();
            let session = handler.firefox(None).await.unwrap();
            let shared = session
                .debuggers
                .lock()
                .await
                .get("tab-1")
                .cloned()
                .unwrap();
            let entry = shared.lock().await;
            let thread = entry.debugger.thread();
            if paused_it {
                let answer =
                    serde_json::json!({"from": thread.thread_actor(), "type": "interrupt"});
                rdp.emit_before_reply("interrupt", answer);
            }
            let before = PauseInfo {
                target: None,
                frame: None,
                why: "breakpoint".into(),
                exception: None,
                location: None,
                seq: 0,
            };
            // When the step's wait ends without a pause
            let stopped = stopped_again(&entry, &before, PAUSE_POLL).await;
            // Then the thread was interrupted at once
            assert_eq!(stopped, None);
            let interrupt = rdp.wait_for_request("interrupt", WAIT).await.unwrap();
            assert_eq!(interrupt.params["when"], Value::Null);
            assert!(interrupt.params.as_object().unwrap().contains_key("when"));
            // And resumed without a limit only when that paused it (waited
            // for: the mock also answers the interrupt itself, which
            // Firefox does not, and that extra answer is taken as the
            // resume's, so the resume can return before the mock has it)
            let wait = if paused_it {
                WAIT
            } else {
                Duration::from_millis(200)
            };
            let resume = rdp.wait_for_request("resume", wait).await;
            assert_eq!(resume.is_some(), paused_it, "{paused_it}");
            if let Some(resume) = resume {
                assert_eq!(resume.params["resumeLimit"], Value::Null);
            }
            drop(entry);
            ts::stop(&handler).await;
        }
    }

    use super::super::test_support::{self as ts, WAIT};
    use bidi_browser_lite::test_support::MockFirefox;

    const SCRIPT: &str = "https://example.com/test.html";

    /// `set_breakpoint` at 0-based `line`, column 4 (test.html binds it to
    /// its breakable column 10).
    fn breakpoint(line: u32, tab: Option<&str>) -> CallToolRequestParams {
        let mut args = json!({"url": SCRIPT, "line_number": line, "column_number": 4});
        if let Some(tab) = tab {
            args["tab_id"] = json!(tab);
        }
        ts::call("set_breakpoint", args)
    }

    /// Waits until the state task of `tab` tracked a pause.
    async fn wait_paused(session: &FirefoxSession, tab: &str) {
        for _ in 0..100 {
            let entry = session.debuggers.lock().await.get(tab).cloned();
            if let Some(entry) = entry
                && current_pause(&*entry.lock().await).is_some()
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("no pause tracked on {tab}");
    }

    /// The captured `listTabs` descriptors of three tabs (browserId 2, 11
    /// and 12; the last two on the same URL), with `ctx-1`/`ctx-2` mapped to
    /// the same-URL ones.
    fn three_tabs(rdp: &bidi_browser_lite::test_support::MockRdp) {
        use bidi_browser_lite::test_support::fixtures::RDP_LIST_TABS_TWO_TABS;
        let tabs: Value = serde_json::from_str(RDP_LIST_TABS_TWO_TABS).unwrap();
        rdp.set_tabs(tabs["tabs"].as_array().unwrap().clone());
        rdp.map_context("ctx-1", 11);
        rdp.map_context("ctx-2", 12);
    }

    /// The tab descriptors `getWatcher` was asked of, in order.
    fn watched_descriptors(rdp: &bidi_browser_lite::test_support::MockRdp) -> Vec<String> {
        rdp.requests()
            .into_iter()
            .filter(|r| r.request_type == "getWatcher")
            .map(|r| r.to)
            .collect()
    }

    /// RDP-02 / FWS-06 / DBG-06: every tab attaches to its own RDP
    /// descriptor through Firefox's lookup of its BiDi context (same-URL
    /// tabs told apart), never by activating it, and only once.
    #[tokio::test]
    async fn debugger_attaches_lazily_to_requested_tab() {
        // Given a Firefox with three tabs, the last two on the same URL
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        three_tabs(rdp);
        let handler = ts::handler(&mock);
        // When the session starts and two tabs open
        for _ in 0..2 {
            crate::backend::bidi::tools::open_tab(ts::call("open_tab", json!({})), &handler)
                .await
                .unwrap();
        }
        // Then each tab was attached to its own descriptor, nothing else activated
        assert_eq!(
            watched_descriptors(rdp),
            [
                "server1.conn0.tabDescriptor1",
                "server1.conn0.tabDescriptor2",
                "server1.conn0.tabDescriptor3"
            ]
        );
        assert!(rdp.watched_resources().contains(&"websocket".to_string()));
        // And a debugger tool on an attached tab does not attach again
        set_breakpoint(breakpoint(2, Some("tab-3")), &handler)
            .await
            .unwrap();
        assert_eq!(watched_descriptors(rdp).len(), 3);
        // (one activation per open_tab, ISSUE-68; none from the debugger)
        assert_eq!(mock.bidi().count("browsingContext.activate"), 2);
        ts::stop(&handler).await;
    }

    /// DBG-07: a tab Firefox's lookup cannot find is neither watched nor
    /// activated; a debugger tool on it fails saying so.
    #[tokio::test]
    async fn unknown_tab_is_not_attached() {
        // Given a second tab RDP does not know (its context is not mapped)
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        let handler = ts::handler(&mock);
        crate::backend::bidi::tools::open_tab(ts::call("open_tab", json!({})), &handler)
            .await
            .unwrap();
        // When set_breakpoint addresses it
        let error = set_breakpoint(breakpoint(1, Some("tab-2")), &handler)
            .await
            .unwrap_err()
            .to_string();
        // Then it fails, only tab-1 was attached and nothing was activated
        assert!(error.contains("debugger does not know this tab"), "{error}");
        assert_eq!(watched_descriptors(rdp).len(), 1);
        // (open_tab's own activation, ISSUE-68; none from the debugger)
        assert_eq!(mock.bidi().count("browsingContext.activate"), 1);
        ts::stop(&handler).await;
    }

    /// DBG-08: a `forwardingCancelled` racing a `listTabs` reply (after a
    /// detach) does not break the next attach.
    #[tokio::test]
    async fn attach_survives_forwarding_cancelled() {
        use bidi_browser_lite::test_support::fixtures::RDP_FORWARDING_CANCELLED;
        // Given tab-2 opened, attached and closed (its debugger detached)
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        three_tabs(rdp);
        let handler = ts::handler(&mock);
        crate::backend::bidi::tools::open_tab(ts::call("open_tab", json!({})), &handler)
            .await
            .unwrap();
        let close = ts::call("close_tab", json!({"tab_id": "tab-2"}));
        crate::backend::bidi::tools::close_tab(close, &handler)
            .await
            .unwrap();
        // When the next listTabs reply follows a forwardingCancelled
        rdp.emit_before_reply(
            "listTabs",
            serde_json::from_str(RDP_FORWARDING_CANCELLED).unwrap(),
        );
        crate::backend::bidi::tools::open_tab(ts::call("open_tab", json!({})), &handler)
            .await
            .unwrap();
        // Then the new tab was still attached to its descriptor
        let watched = watched_descriptors(rdp);
        assert_eq!(
            watched.last().unwrap(),
            "server1.conn0.tabDescriptor3",
            "{watched:?}"
        );
        ts::stop(&handler).await;
    }

    /// Holds tab-1's debugger (as a long call would) from `started` until
    /// `held` fires.
    async fn hold_debugger(
        session: Arc<FirefoxSession>,
        started: tokio::sync::oneshot::Sender<()>,
        held: tokio::sync::oneshot::Receiver<()>,
    ) -> Result<(), BackendError> {
        with_debugger(&session, Some("tab-1"), async |_| {
            let _ = started.send(());
            let _ = held.await;
            Ok(())
        })
        .await
    }

    /// AUD-DB-10: a debugger call in progress on one tab does not block
    /// another tab's tools (one lock covered every tab's debugger: a 10 s
    /// evaluate_on_call_frame on tab-1 delayed get_console_logs on tab-2).
    #[tokio::test]
    async fn a_busy_debugger_does_not_block_other_tabs() {
        // Given tab-1's debugger busy in a call that does not end yet
        let mock = ts::firefox_with_debugger().await;
        let handler = ts::handler(&mock);
        let session = handler.firefox(None).await.unwrap();
        session.browser().await.unwrap();
        let (release, held) = tokio::sync::oneshot::channel::<()>();
        let (started, running) = tokio::sync::oneshot::channel::<()>();
        let busy = tokio::spawn(hold_debugger(session.clone(), started, held));
        running.await.unwrap();
        // When another tab's attach check runs
        let other = tokio::time::timeout(WAIT, prune(Watching::of(&session))).await;
        // Then it answers at once
        assert!(other.is_ok(), "blocked by tab-1's debugger call");
        let _ = release.send(());
        busy.await.unwrap().unwrap();
        ts::stop(&handler).await;
    }

    /// REV-F11-7: the debugger of a tab the page closed is detached at the
    /// next attach check, even if no debugger tool runs.
    #[tokio::test]
    async fn closed_tabs_lose_their_debugger() {
        // Given tab-1 watched since the session started
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        let handler = ts::handler(&mock);
        let session = handler.firefox(None).await.unwrap();
        session.browser().await.unwrap();
        assert!(session.debuggers.lock().await.contains_key("tab-1"));
        // When the page closes it and a log tool checks another tab
        crate::util::sync::write(&session.tabs).remove_context("ctx-0");
        prune(Watching::of(&session)).await;
        // Then its debugger was detached (its targets unwatched)
        assert!(session.debuggers.lock().await.is_empty());
        assert!(rdp.wait_for_request("unwatchTargets", WAIT).await.is_some());
        ts::stop(&handler).await;
    }

    /// Two calls that attach one tab's debugger at once attach it once: the
    /// second waits at the tab's attach gate and takes the first's (two
    /// debuggers of a tab share Firefox's watcher, and detaching one stopped
    /// the other's WebSocket and error reports).
    #[tokio::test]
    async fn one_tab_is_attached_once_at_a_time() {
        // Given tab-1 without a debugger
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        let handler = ts::handler(&mock);
        let session = handler.firefox(None).await.unwrap();
        session.browser().await.unwrap();
        detach_all(&session).await;
        rdp.clear_requests();
        let (id, tab) = session.tab(Some("tab-1")).await.unwrap();
        // When two calls watch it together
        let (first, second) = tokio::join!(
            watch_session_tab(&session, &id, &tab),
            watch_session_tab(&session, &id, &tab)
        );
        // Then both see it watched, and one debugger was attached (one
        // attach asks for the tab's watcher once)
        assert!(first && second);
        let requests = rdp.requests().into_iter();
        let attaches = requests.filter(|r| r.request_type == "getWatcher");
        assert_eq!(attaches.count(), 1);
        assert_eq!(session.debuggers.lock().await.len(), 1);
        ts::stop(&handler).await;
    }

    /// A tab whose debugger is attaching (its gate held, as during a slow
    /// attach) holds up no other tab: the map of debuggers is free, and
    /// another tab's check answers at once; the gate of a tab that is gone
    /// is forgotten.
    #[tokio::test]
    async fn an_attach_in_progress_does_not_block_other_tabs() {
        let mock = ts::firefox_with_debugger().await;
        let handler = ts::handler(&mock);
        let session = handler.firefox(None).await.unwrap();
        session.browser().await.unwrap();
        // Given tab-7 attaching
        let gate = attach_gate(&session.attach_gates, "tab-7");
        let _attaching = gate.lock().await;
        // When another tab's tool looks its debugger up and prunes
        let lookup = async { session.debuggers.lock().await.get("tab-1").cloned() };
        let lookup = tokio::time::timeout(WAIT, lookup).await;
        let pruned = tokio::time::timeout(WAIT, prune(Watching::of(&session))).await;
        // Then both answer at once, and tab-1 keeps its debugger
        assert!(matches!(lookup, Ok(Some(_))));
        assert!(pruned.is_ok());
        // And tab-7, not a tab, has no gate left; tab-1's is kept
        attach_gate(&session.attach_gates, "tab-1");
        prune(Watching::of(&session)).await;
        let gates: Vec<String> = session
            .attach_gates
            .lock()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        assert_eq!(gates, ["tab-1"]);
        ts::stop(&handler).await;
    }

    /// RDP-03 / RDP-04: breakpoints get MCP ids; remove_breakpoint uses them.
    #[tokio::test]
    async fn remove_breakpoint_uses_mcp_id() {
        // Given breakpoint bp-1
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        let handler = ts::handler(&mock);
        let set = set_breakpoint(breakpoint(3, None), &handler).await.unwrap();
        assert!(ts::text(&set).contains("bp-1"), "{}", ts::text(&set));
        let sent = rdp.wait_for_request("setBreakpoint", WAIT).await.unwrap();
        assert_eq!(sent.params["location"]["line"], 4, "RDP lines are 1-based");
        // When remove_breakpoint "bp-1" runs twice
        let remove = || ts::call("remove_breakpoint", json!({"breakpoint_id": "bp-1"}));
        remove_breakpoint(remove(), &handler).await.unwrap();
        let second = remove_breakpoint(remove(), &handler).await.unwrap_err();
        // Then the first sent the removal, the second lists no ids
        let removal = rdp
            .wait_for_request("removeBreakpoint", WAIT)
            .await
            .unwrap();
        assert_eq!(removal.params["location"], sent.params["location"]);
        assert!(second.to_string().contains("Breakpoints: none"), "{second}");
        ts::stop(&handler).await;
    }

    /// AUD-EV-07 (Firefox): without breakpoints the page's `debugger;`
    /// statements do not pause; the first breakpoint turns them on and
    /// removing the last turns them off.
    #[tokio::test]
    async fn debugger_statements_pause_only_with_breakpoints() {
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        let handler = ts::handler(&mock);
        let flags = || -> Vec<Value> {
            rdp.requests()
                .into_iter()
                .filter(|r| r.request_type == "updateConfiguration")
                .filter_map(|r| {
                    r.params["configuration"]
                        .get("shouldPauseOnDebuggerStatement")
                        .cloned()
                })
                .collect()
        };
        set_breakpoint(breakpoint(3, None), &handler).await.unwrap();
        assert_eq!(flags(), [json!(false), json!(true)]);
        let remove = ts::call("remove_breakpoint", json!({"breakpoint_id": "bp-1"}));
        remove_breakpoint(remove, &handler).await.unwrap();
        assert_eq!(flags(), [json!(false), json!(true), json!(false)]);
        ts::stop(&handler).await;
    }

    /// DBG-01 (Firefox): the reply has the column Firefox binds to and
    /// whether a loaded script has that URL.
    #[tokio::test]
    async fn breakpoint_reply_has_resolved_column() {
        // Given the mock's loaded test.html (breakable at column 10)
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        let handler = ts::handler(&mock);
        // When set_breakpoint gives no column
        let args = json!({"url": SCRIPT, "line_number": 6});
        let reply = set_breakpoint(ts::call("set_breakpoint", args), &handler)
            .await
            .unwrap();
        // Then the reply has the bound 0-based location, and that was sent
        assert_eq!(
            ts::json_of(&reply),
            json!({"breakpoint_id": "bp-1", "url": SCRIPT, "line_number": 6, "column_number": 10, "resolved": true})
        );
        let sent = rdp.wait_for_request("setBreakpoint", WAIT).await.unwrap();
        assert_eq!(sent.params["location"]["line"], 7);
        assert_eq!(sent.params["location"]["column"], 10);
        // And a script not loaded yet is set with its column, unresolved
        let later =
            json!({"url": "https://example.com/later.js", "line_number": 0, "column_number": 0});
        let reply = set_breakpoint(ts::call("set_breakpoint", later), &handler)
            .await
            .unwrap();
        assert_eq!(ts::json_of(&reply)["resolved"], false);
        ts::stop(&handler).await;
    }

    /// #343 (Firefox): a script its thread lists binds the breakpoint
    /// before the watcher announces it (right after `navigate`, the reply
    /// said it was not loaded, and it paused).
    #[tokio::test]
    async fn a_script_listed_before_its_announcement_binds() {
        // Given the tab's debugger attached, its thread known
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        let handler = ts::handler(&mock);
        let first = json!({"url": SCRIPT, "line_number": 6});
        set_breakpoint(ts::call("set_breakpoint", first), &handler)
            .await
            .unwrap();
        let listing = rdp.wait_for_request("sources", WAIT).await.unwrap();
        // And a script the thread lists, not announced yet
        let url = "http://127.0.0.1:8/p.js";
        let source = json!({"actor": "server1.conn1.listed_source1", "url": url});
        rdp.emit_before_reply("sources", json!({"from": listing.to, "sources": [source]}));
        // When a breakpoint is set in it
        let args = json!({"url": url, "line_number": 0});
        let reply = set_breakpoint(ts::call("set_breakpoint", args), &handler)
            .await
            .unwrap();
        // Then it is bound, at the script's breakable column
        let body = ts::json_of(&reply);
        assert_eq!(
            (body["resolved"].as_bool(), body["column_number"].as_u64()),
            (Some(true), Some(10))
        );
        assert!(
            ts::text(&reply).starts_with("Breakpoint set."),
            "{}",
            ts::text(&reply)
        );
        ts::stop(&handler).await;
    }

    /// ISSUE-87 (Firefox): a condition and a logpoint are sent as the
    /// breakpoint's `options.condition`, and a relative URL names the
    /// loaded source that ends with it.
    #[tokio::test]
    async fn conditions_logpoints_and_relative_urls() {
        // Given the mock's loaded https://example.com/test.html
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        let handler = ts::handler(&mock);
        // When a logpoint with a condition is set by the file's name
        let args =
            json!({"url": "test.html", "line_number": 6, "condition": "n > 1", "log": "sum"});
        let reply = set_breakpoint(ts::call("set_breakpoint", args), &handler)
            .await
            .unwrap();
        // Then the source's URL and the condition that logs were sent
        let sent = rdp.wait_for_request("setBreakpoint", WAIT).await.unwrap();
        assert_eq!(sent.params["location"]["sourceUrl"], SCRIPT);
        let expected =
            debugging::breakpoint_condition(Some("n > 1"), Some("sum"), &format!("{SCRIPT}:6"));
        assert_eq!(
            sent.params["options"]["condition"],
            json!(expected.unwrap())
        );
        // And the reply says it is a logpoint at that URL
        assert!(
            ts::text(&reply).starts_with("Logpoint set"),
            "{}",
            ts::text(&reply)
        );
        assert_eq!(ts::json_of(&reply)["url"], SCRIPT);
        ts::stop(&handler).await;
    }

    /// AUD-DB-03: a given column Firefox cannot break on moves to the next
    /// breakable one (Firefox ignored it silently, so the page never paused).
    #[tokio::test]
    async fn given_column_moves_to_a_breakable_one() {
        // Given the mock's loaded test.html, breakable at column 10 only
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        let handler = ts::handler(&mock);
        // When set_breakpoint asks for column 4 of line 6
        let args = json!({"url": SCRIPT, "line_number": 6, "column_number": 4});
        let reply = set_breakpoint(ts::call("set_breakpoint", args), &handler)
            .await
            .unwrap();
        // Then column 10 was sent and reported
        assert_eq!(ts::json_of(&reply)["column_number"], 10);
        let sent = rdp.wait_for_request("setBreakpoint", WAIT).await.unwrap();
        assert_eq!(sent.params["location"]["column"], 10);
        // And a column past every breakable one is an error
        let args = json!({"url": SCRIPT, "line_number": 6, "column_number": 11});
        let error = set_breakpoint(ts::call("set_breakpoint", args), &handler)
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(
            error,
            format!(
                "line_number 6 of {SCRIPT} has no breakable position at or after column_number 11"
            )
        );
        ts::stop(&handler).await;
    }

    /// #371: a breakpoint set before its script loads says that Firefox
    /// needs the exact column (0 on an indented line never paused, and the
    /// reply said it was set); one in a loaded script does not.
    #[tokio::test]
    async fn an_unloaded_script_needs_the_exact_column() {
        let mock = ts::firefox_with_debugger().await;
        let handler = ts::handler(&mock);
        let later = "https://example.com/later.js";
        for (url, line, says) in [(later, 1, true), (SCRIPT, 6, false)] {
            // When a breakpoint is set at column 0
            let args = json!({"url": url, "line_number": line, "column_number": 0});
            let reply = set_breakpoint(ts::call("set_breakpoint", args), &handler)
                .await
                .unwrap();
            // Then only the unbound one says what column pauses
            let text = ts::text(&reply);
            let noted = text.contains("only if column_number 0 is a breakable position");
            assert_eq!(noted, says, "{text}");
            assert_eq!(ts::json_of(&reply)["resolved"], !says);
        }
        ts::stop(&handler).await;
    }

    /// AUD-DB-04: Firefox keeps one breakpoint per location, so a second
    /// one there is refused naming the first (removing either used to
    /// remove both).
    #[tokio::test]
    async fn duplicate_breakpoint_is_refused() {
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        let handler = ts::handler(&mock);
        let args = || ts::call("set_breakpoint", json!({"url": SCRIPT, "line_number": 6}));
        set_breakpoint(args(), &handler).await.unwrap();
        let error = set_breakpoint(args(), &handler)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.starts_with("Breakpoint bp-1 is already set there"),
            "{error}"
        );
        let sets = rdp
            .requests()
            .into_iter()
            .filter(|r| r.request_type == "setBreakpoint")
            .count();
        assert_eq!(sets, 1);
        ts::stop(&handler).await;
    }

    /// DBG-09: a column-less breakpoint on a line only a later inline
    /// script of the page can break on binds there.
    #[tokio::test]
    async fn breakpoint_binds_in_a_later_inline_script() {
        use bidi_browser_lite::test_support::fixtures::{
            RDP_BREAKPOINT_POSITIONS_INLINE_NONE, RDP_BREAKPOINT_POSITIONS_INLINE_SECOND,
        };
        // Given a page with two inline scripts, line 9 (1-based) breakable
        // at column 2 only in the second
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        let page = "http://127.0.0.1:8/inline";
        for fixture in [
            RDP_BREAKPOINT_POSITIONS_INLINE_NONE,
            RDP_BREAKPOINT_POSITIONS_INLINE_SECOND,
        ] {
            let reply: Value = serde_json::from_str(fixture).unwrap();
            rdp.add_source(page, reply["positions"].clone());
        }
        let handler = ts::handler(&mock);
        // When set_breakpoint gives line_number 8 and no column
        let args = json!({"url": page, "line_number": 8});
        let reply = set_breakpoint(ts::call("set_breakpoint", args), &handler)
            .await
            .unwrap();
        // Then it bound to the second script's column
        let body = ts::json_of(&reply);
        assert_eq!(
            (body["column_number"].as_u64(), body["resolved"].as_bool()),
            (Some(2), Some(true))
        );
        ts::stop(&handler).await;
    }

    /// DBG-10: errors name the agent's 0-based line: no column for a script
    /// not loaded, or a line no loaded script can break on.
    #[tokio::test]
    async fn refused_breakpoints_are_argument_errors() {
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        let page = "http://127.0.0.1:8/inline";
        rdp.add_source(page, json!({}));
        let handler = ts::handler(&mock);
        let later = json!({"url": "https://example.com/later.js", "line_number": 0});
        let error = set_breakpoint(ts::call("set_breakpoint", later), &handler)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("give the column_number where"), "{error}");
        let nowhere = json!({"url": page, "line_number": 4});
        let error = set_breakpoint(ts::call("set_breakpoint", nowhere), &handler)
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(
            error,
            format!("line_number 4 of {page} has no breakable position")
        );
        ts::stop(&handler).await;
    }

    /// ISSUE-67 (Firefox): step_into and step_out resume with their
    /// `resumeLimit` (`step`, `finish`) and report the next pause.
    #[tokio::test]
    async fn step_into_and_out_use_their_limits() {
        for (name, limit) in [("step_into", "step"), ("step_out", "finish")] {
            let mock = ts::firefox_with_debugger().await;
            let rdp = mock.rdp().unwrap();
            let handler = ts::handler(&mock);
            set_breakpoint(breakpoint(0, None), &handler).await.unwrap();
            rdp.pause("breakpoint", None);
            let session = handler.firefox(None).await.unwrap();
            wait_paused(&session, "tab-1").await;
            let params = ts::call(name, json!({}));
            let reply = match name {
                "step_into" => step_into(params, &handler).await,
                _ => step_out(params, &handler).await,
            };
            assert_eq!(ts::json_of(&reply.unwrap())["paused"], true);
            let step = rdp.wait_for_request("resume", WAIT).await.unwrap();
            assert_eq!(step.params["resumeLimit"]["type"], limit);
            ts::stop(&handler).await;
        }
    }

    /// ISSUE-100 (Firefox): `scope` above 0 is refused at once, saying
    /// why (its debugger evaluates in the innermost scope only).
    #[tokio::test]
    async fn a_scope_is_refused_on_firefox() {
        let mock = ts::firefox_with_debugger().await;
        let handler = ts::handler(&mock);
        let args = json!({"expression": "v", "scope": 1});
        let error = evaluate_on_call_frame(ts::call("evaluate_on_call_frame", args), &handler)
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(error, FIREFOX_SCOPE);
        ts::stop(&handler).await;
    }

    /// ISSUE-67 (Firefox): call_stack lists the thread's frames, innermost
    /// first, 0-based, with their source's URL and why it paused;
    /// `frame_index` evaluates in a caller's frame.
    #[tokio::test]
    async fn call_stack_and_frame_index() {
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        let handler = ts::handler(&mock);
        let error = call_stack(ts::call("call_stack", json!({})), &handler)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains(debugging::NOT_PAUSED), "{error}");
        set_breakpoint(breakpoint(0, None), &handler).await.unwrap();
        rdp.pause("breakpoint", None);
        let session = handler.firefox(None).await.unwrap();
        wait_paused(&session, "tab-1").await;
        let reply = call_stack(ts::call("call_stack", json!({})), &handler)
            .await
            .unwrap();
        let stack = ts::json_of(&reply);
        assert_eq!(stack["reason"], "breakpoint");
        let top = &stack["frames"][0];
        assert_eq!(
            (
                top["function_name"].clone(),
                top["url"].clone(),
                top["line_number"].clone()
            ),
            (json!("f"), json!(SCRIPT), json!(7))
        );
        assert_eq!(stack["frames"][1]["function_name"], "(global)");
        let args = json!({"expression": "1", "frame_index": 1});
        let _ = evaluate_on_call_frame(ts::call("evaluate_on_call_frame", args), &handler).await;
        let consoles: Vec<_> = rdp
            .requests_to(&session_console(&session).await)
            .into_iter()
            .filter(|r| r.request_type == "evaluateJSAsync")
            .collect();
        assert_eq!(
            consoles[0].params["frameActor"],
            "server1.conn1.watcher2.process7//frame25"
        );
        let args = json!({"expression": "1", "frame_index": 9});
        let error = evaluate_on_call_frame(ts::call("evaluate_on_call_frame", args), &handler)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("frame_index 9 is past the paused stack, which has 2 frame(s)"),
            "{error}"
        );
        ts::stop(&handler).await;
    }

    /// The default tab, paused at a breakpoint.
    async fn paused_tab() -> (MockFirefox, McpHandler) {
        let mock = ts::firefox_with_debugger().await;
        let handler = ts::handler(&mock);
        set_breakpoint(breakpoint(0, None), &handler).await.unwrap();
        mock.rdp().unwrap().pause("breakpoint", None);
        let session = handler.firefox(None).await.unwrap();
        wait_paused(&session, "tab-1").await;
        (mock, handler)
    }

    /// Scripts the evaluations: one in a frame answers `grip`, one on an
    /// object bound as `_self` answers `read` (its page function's answer).
    fn evaluations_answer(mock: &MockFirefox, grip: Value, read: Value) {
        mock.rdp().unwrap().respond_to_evaluations(move |request| {
            match (
                request.get("frameActor"),
                request.get("selectedObjectActor"),
            ) {
                (Some(_), _) => json!({"result": grip}),
                (None, Some(_)) => read.clone(),
                (None, None) => json!({}),
            }
        });
    }

    /// `evaluate_on_call_frame` of `order` in the paused frame: its reply,
    /// and the evaluations the tab's console got for it.
    async fn evaluate_order(
        mock: &MockFirefox,
        handler: &McpHandler,
    ) -> (Result<Value, String>, Vec<Value>) {
        let rdp = mock.rdp().unwrap();
        rdp.clear_requests();
        let call = ts::call("evaluate_on_call_frame", json!({"expression": "order"}));
        let reply = evaluate_on_call_frame(call, handler).await;
        let reply = reply.map(|r| ts::json_of(&r)).map_err(|e| e.to_string());
        let console = session_console(&handler.firefox(None).await.unwrap()).await;
        let sent = rdp.requests_to(&console).into_iter();
        let sent = sent.filter(|r| r.request_type == "evaluateJSAsync");
        (reply, sent.map(|r| r.params).collect())
    }

    /// An object grip, as Firefox answers an evaluation in a frame.
    fn object_grip(class: &str, preview: Value) -> Value {
        json!({"type": "object", "actor": "server1.conn1.child2/obj30", "class": class, "preview": preview})
    }

    /// ISSUE-249: an object is read whole by its actor, bound as `_self`
    /// in the page (no frame), with its subtype, and the reply is the JSON
    /// form the page answered: a `Date` as its ISO string, an object of 12
    /// keys whole where the grip previews ten.
    #[tokio::test]
    async fn a_frame_object_is_read_whole_by_its_actor() {
        // Given a paused tab
        let (mock, handler) = paused_tab().await;
        let keys: serde_json::Map<String, Value> =
            (0..12).map(|i| (format!("k{i}"), json!(i))).collect();
        let date = json!({"json": "\"1970-01-01T00:00:00.000Z\"", "class": "Date"});
        let object = json!({"json": Value::Object(keys.clone()).to_string()});
        let cases = [
            (
                "Date",
                date.to_string(),
                json!("1970-01-01T00:00:00.000Z"),
                "\"date\"",
            ),
            ("Object", object.to_string(), Value::Object(keys), "null"),
        ];
        for (class, page, value, subtype) in cases {
            // When the frame's value is a grip of that object
            evaluations_answer(
                &mock,
                object_grip(class, json!({})),
                json!({"result": page}),
            );
            let (reply, sent) = evaluate_order(&mock, &handler).await;
            // Then the reply is the page's JSON form
            assert_eq!(reply.unwrap()["value"], value, "{class}");
            // And the second evaluation bound the grip's object, in no frame
            assert_eq!(sent.len(), 2, "{class}: {sent:?}");
            assert_eq!(sent[1]["selectedObjectActor"], "server1.conn1.child2/obj30");
            assert!(sent[1].get("frameActor").is_none(), "{sent:?}");
            let text = sent[1]["text"].as_str().unwrap();
            assert!(
                text.ends_with(&format!(").call(_self, 100000, {subtype})")),
                "{text}"
            );
        }
        ts::stop(&handler).await;
    }

    /// ISSUE-249: a long answer comes as a `longString` and is fetched
    /// whole with `substring`, from 0 to its length: the page's JSON text
    /// of an object, and a long string the expression returned (read with
    /// no second evaluation).
    #[tokio::test]
    async fn a_long_frame_value_is_fetched_whole() {
        // Given a paused tab
        let (mock, handler) = paused_tab().await;
        let rdp = mock.rdp().unwrap();
        let long = "x".repeat(20_000);
        let page = json!({"json": json!({"s": long}).to_string()}).to_string();
        // When an object's JSON text, then a string the frame gives, are long
        let cases = [
            (
                object_grip("Object", json!({})),
                page.clone(),
                json!({"s": long}),
                2,
            ),
            (json!(long), String::new(), json!(long), 1),
        ];
        for (grip, page, value, evaluations) in cases {
            evaluations_answer(&mock, grip, json!({"result": page}));
            let (reply, sent) = evaluate_order(&mock, &handler).await;
            // Then the reply holds it whole
            assert_eq!(reply.unwrap()["value"], value);
            assert_eq!(sent.len(), evaluations, "{sent:?}");
            // And it was asked of its actor from 0 to its length
            let fetched = rdp.requests().into_iter();
            let fetched: Vec<_> = fetched.filter(|r| r.request_type == "substring").collect();
            assert_eq!(fetched.len(), 1, "{fetched:?}");
            let whole = value.as_str().map_or(page.len(), str::len);
            let range = (&fetched[0].params["start"], &fetched[0].params["end"]);
            assert_eq!(range, (&json!(0), &json!(whole)));
        }
        ts::stop(&handler).await;
    }

    /// ISSUE-249: a read whose page function throws falls back to what the
    /// grip previews, as evaluate_on_call_frame answered before it read
    /// values whole.
    #[tokio::test]
    async fn a_read_that_throws_answers_the_preview() {
        // Given a paused tab whose page function throws on the object
        let (mock, handler) = paused_tab().await;
        let preview = json!({"kind": "Object", "ownProperties": {"a": {"value": 1}}});
        let thrown = json!({
            "exception": {"type": "object", "class": "ReferenceError", "actor": "obj31"},
            "exceptionMessage": "ReferenceError: _self is not defined",
        });
        evaluations_answer(&mock, object_grip("Object", preview), thrown);
        // When the frame's value is read
        let (reply, sent) = evaluate_order(&mock, &handler).await;
        // Then the reply is the grip's preview, not an error
        assert_eq!(reply.unwrap()["value"], json!({"a": 1}));
        assert_eq!(sent.len(), 2, "{sent:?}");
        ts::stop(&handler).await;
    }

    /// ISSUE-249: a kind that is described (a RegExp, a node) and a
    /// primitive are answered from the grip, with no second evaluation.
    #[tokio::test]
    async fn a_described_frame_value_is_not_read_again() {
        // Given a paused tab
        let (mock, handler) = paused_tab().await;
        let node = json!({"kind": "DOMNode", "nodeName": "DIV", "attributes": {"id": "x"}});
        let mut regexp = object_grip("RegExp", json!({}));
        regexp["displayString"] = json!("/a/g");
        let cases = [
            (regexp, json!({"subtype": "regexp", "description": "/a/g"})),
            (
                object_grip("HTMLDivElement", node),
                json!({"subtype": "node", "description": "div#x"}),
            ),
            (json!(42), json!({"type": "number", "value": 42})),
        ];
        for (grip, expected) in cases {
            // When the frame's value is that grip
            evaluations_answer(&mock, grip, json!({"result": "{}"}));
            let (reply, sent) = evaluate_order(&mock, &handler).await;
            // Then it is answered from the grip alone
            let reply = reply.unwrap();
            for (key, value) in expected.as_object().unwrap() {
                assert_eq!(&reply[key], value, "{reply}");
            }
            assert_eq!(sent.len(), 1, "{sent:?}");
        }
        ts::stop(&handler).await;
    }

    /// The console actor of the default tab's debugger.
    async fn session_console(session: &FirefoxSession) -> String {
        let shared = session
            .debuggers
            .lock()
            .await
            .get("tab-1")
            .cloned()
            .unwrap();
        shared.lock().await.debugger.console_actor()
    }

    /// ISSUE-67 (Firefox): a pause on an exception keeps what was thrown.
    #[test]
    fn exception_pauses_keep_what_was_thrown() {
        let pause = Pauses::default();
        let why = json!({"type": "exception", "exception": "boom"});
        apply_states(
            &pause,
            Some("t"),
            vec![ThreadState::Paused { why, frame: None }],
        );
        let kept = last(&pause).unwrap();
        assert_eq!(
            (kept.why.as_str(), kept.exception.as_deref()),
            ("exception", Some("boom"))
        );
    }

    /// ISSUE-67 (Firefox): pause_on_exceptions updates the thread
    /// configuration (`pauseOnExceptions`, `ignoreCaughtExceptions`).
    #[tokio::test]
    async fn pause_on_exceptions_configures_the_thread() {
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        let handler = ts::handler(&mock);
        let args = json!({"state": "uncaught"});
        let reply = pause_on_exceptions(ts::call("pause_on_exceptions", args), &handler)
            .await
            .unwrap();
        assert!(ts::text(&reply).contains("uncaught exceptions"));
        let session = handler.firefox(None).await.unwrap();
        let actor = {
            let shared = session
                .debuggers
                .lock()
                .await
                .get("tab-1")
                .cloned()
                .unwrap();
            shared
                .lock()
                .await
                .debugger
                .thread_configuration_actor()
                .to_string()
        };
        let sent = rdp.requests_to(&actor);
        let config = sent
            .iter()
            .rev()
            .find(|r| r.params["configuration"].get("pauseOnExceptions").is_some())
            .unwrap();
        assert_eq!(
            config.params["configuration"],
            json!({"pauseOnExceptions": true, "ignoreCaughtExceptions": true})
        );
        ts::stop(&handler).await;
    }

    /// RDP-06 / DBG-04: step_over reports the new location from the
    /// combined packet, 0-based, with the script URL.
    #[tokio::test]
    async fn step_over_reads_combined_packet() {
        // Given a debugger paused on line 7 (1-based, RDP)
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        let handler = ts::handler(&mock);
        set_breakpoint(breakpoint(0, None), &handler).await.unwrap();
        rdp.pause("breakpoint", None);
        let session = handler.firefox(None).await.unwrap();
        wait_paused(&session, "tab-1").await;
        // When step_over runs (answered by resumed + paused in one packet)
        let reply = step_over(ts::call("step_over", json!({})), &handler)
            .await
            .unwrap();
        // Then it reports the new location
        let reply = ts::json_of(&reply);
        assert_eq!(reply["paused"], true);
        assert_eq!(reply["location"]["line_number"], 7, "RDP line 8, 0-based");
        assert_eq!(reply["location"]["url"], SCRIPT);
        let step = rdp.wait_for_request("resume", WAIT).await.unwrap();
        assert_eq!(step.params["resumeLimit"]["type"], "next");
        ts::stop(&handler).await;
    }

    /// #460 (Firefox): a step says that the agent steps from its command to its end,
    /// so that the agent is told every pause meanwhile (`pauses.rs`).
    #[tokio::test]
    async fn a_step_says_that_the_agent_steps() {
        // Given a paused tab
        let (mock, handler) = paused_tab().await;
        let rdp = mock.rdp().unwrap();
        rdp.clear_requests();
        let session = handler.firefox(None).await.unwrap();
        let entry = session.debuggers.lock().await["tab-1"].clone();
        let stepping = entry.lock().await.stepping.clone();
        let says = || stepping.try_lock().is_err();
        // When the agent steps
        let mut step = std::pin::pin!(step_over(ts::call("step_over", json!({})), &handler));
        let mut said = Vec::new();
        let stepped = std::future::poll_fn(|cx| {
            let polled = step.as_mut().poll(cx);
            if polled.is_pending() && rdp.requests().iter().any(|r| r.request_type == "resume") {
                said.push(says());
            }
            polled
        });
        stepped.await.unwrap();
        // Then it said so all along, and no longer does
        assert!(!said.is_empty() && !said.contains(&false), "{said:?}");
        assert!(!says());
        ts::stop(&handler).await;
    }

    /// ISSUE-1: a call that runs page code fails as soon as the page pauses
    /// in the debugger (input.performActions used to time out after 10 s),
    /// naming the location; a call that answers keeps its result.
    #[tokio::test]
    async fn pause_interrupts_a_page_call() {
        // Given a tab with a breakpoint and a call the page will not answer
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        let handler = ts::handler(&mock);
        set_breakpoint(breakpoint(0, None), &handler).await.unwrap();
        let session = handler.firefox(None).await.unwrap();
        let answers = async { Ok::<_, BackendError>(5) };
        let answered = unless_paused(&session, "tab-1", "click_element", answers).await;
        assert_eq!(answered.ok(), Some(5));
        let blocked = std::future::pending::<Result<(), BackendError>>();
        let call = unless_paused(&session, "tab-1", "click_element", blocked);
        // When the page pauses while it runs
        let pause = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            rdp.pause("breakpoint", None);
            std::future::pending::<()>().await
        };
        let outcome = tokio::select! {
            outcome = tokio::time::timeout(WAIT, call) => outcome,
            () = pause => unreachable!(),
        };
        // Then the call fails at once with where the page stopped
        let error = outcome
            .expect("the call waited past the pause")
            .unwrap_err();
        let error = error.to_string();
        assert!(
            error.contains(&format!("paused in the debugger at {SCRIPT} line"))
                && error.contains("while running click_element"),
            "{error}"
        );
        ts::stop(&handler).await;
    }

    /// A Firefox with a breakpoint on its tab, which shows `landed`, and
    /// whose navigations to about:blank load.
    async fn tab_showing(landed: &'static str) -> (MockFirefox, McpHandler) {
        let mock = ts::firefox_with_debugger().await;
        let bidi = mock.bidi();
        bidi.respond_with(
            "browsingContext.getTree",
            move |_| json!({"contexts": [{"context": "ctx-0", "url": landed, "children": null}]}),
        );
        bidi.respond_with(
            "browsingContext.navigate",
            |_| json!({"navigation": "n2", "url": "about:blank"}),
        );
        let handler = ts::handler(&mock);
        set_breakpoint(breakpoint(0, None), &handler).await.unwrap();
        (mock, handler)
    }

    /// A navigation (`local`: of a --local server) that the page's pause
    /// interrupts: it never answers, and the page pauses 100 ms in.
    async fn navigation_paused(
        mock: &MockFirefox,
        handler: &McpHandler,
        local: bool,
    ) -> Result<NavigationOutcome, BackendError> {
        let rdp = mock.rdp().unwrap();
        let session = handler.firefox(None).await.unwrap();
        let (id, tab) = session.tab(None).await.unwrap();
        let blocked = std::future::pending::<Result<NavigationOutcome, BackendError>>();
        let on = Replacing {
            id: &id,
            tab: &tab.tab,
            local,
        };
        let call = unless_paused_replacing(&session, on, ("navigate", None), blocked);
        let pause = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            rdp.pause("debuggerStatement", None);
            std::future::pending::<()>().await
        };
        tokio::select! {
            outcome = tokio::time::timeout(WAIT, call) => outcome.expect("waited past the pause"),
            () = pause => unreachable!(),
        }
    }

    /// The `resume` requests the RDP mock received.
    fn resumes(mock: &MockFirefox) -> usize {
        let requests = mock.rdp().unwrap().requests();
        requests
            .iter()
            .filter(|r| r.request_type == "resume")
            .count()
    }

    /// #124 (Firefox): with --local, a navigation that the page's pause
    /// interrupts on an address that is not local (a redirect's target)
    /// fails as --local, not naming the pause: the pause is resumed and the
    /// tab sent back to about:blank, so `resume` does not let it load.
    #[tokio::test]
    async fn local_mode_resumes_and_blanks_a_remote_page_that_pauses() {
        // Given a --local tab on a remote page, which pauses while loading
        let (mock, handler) = tab_showing("http://127.0.0.2:8/pause.html").await;
        // When the navigation runs
        let error = navigation_paused(&mock, &handler, true)
            .await
            .unwrap_err()
            .to_string();
        // Then it fails naming --local and the remote origin, not the pause
        assert!(
            error.contains("--local") && error.ends_with("(http://127.0.0.2:8)"),
            "{error}"
        );
        assert!(error.contains("sent back to about:blank"), "{error}");
        // And the pause was resumed, then the tab sent to about:blank
        assert_eq!(resumes(&mock), 1);
        let sent = mock.bidi().commands_named("browsingContext.navigate");
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].params["url"], "about:blank");
        ts::stop(&handler).await;
    }

    /// #124 (Firefox): a local page's pause still fails the navigation
    /// naming it, and stays for the agent to inspect; without --local any
    /// page's does.
    #[tokio::test]
    async fn a_local_pages_pause_stays() {
        for (landed, local) in [
            ("http://127.0.0.1:8/pause.html", true),
            ("http://127.0.0.2:8/pause.html", false),
        ] {
            // Given a tab on that page, which pauses while loading
            let (mock, handler) = tab_showing(landed).await;
            // When the navigation runs
            let error = navigation_paused(&mock, &handler, local)
                .await
                .unwrap_err()
                .to_string();
            // Then it fails naming the pause, which nothing resumed
            assert!(error.contains("paused in the debugger"), "{error}");
            assert_eq!(resumes(&mock), 0);
            assert_eq!(mock.bidi().count("browsingContext.navigate"), 0);
            ts::stop(&handler).await;
        }
    }

    /// ISSUE-17: the tab's current pause is known with its location, so
    /// input tools can refuse to run while the page is paused; a wait for one
    /// ends with it, whenever it came.
    #[tokio::test]
    async fn current_pause_is_known() {
        // Given a tab with a breakpoint, running
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        let handler = ts::handler(&mock);
        set_breakpoint(breakpoint(0, None), &handler).await.unwrap();
        let session = handler.firefox(None).await.unwrap();
        assert_eq!(paused(&session, None).await, None);
        let running = tokio::time::timeout(PAUSE_POLL * 3, until_paused(&session, "tab-1")).await;
        assert!(running.is_err());
        // When the page pauses
        rdp.pause("breakpoint", None);
        wait_paused(&session, "tab-1").await;
        until_paused(&session, "tab-1").await;
        // Then the pause is known, with where it stopped
        let Some(Paused(Some(at))) = paused(&session, Some("tab-1")).await else {
            panic!("no pause location");
        };
        assert_eq!(at.url.as_deref(), Some(SCRIPT));
        ts::stop(&handler).await;
    }

    /// What Firefox tells as another page is shown at `url`.
    fn page_shown(url: &str) -> Vec<(&'static str, Value)> {
        let mut told = ts::document_of("n1", ("r1", url), 200);
        told.push(ts::load_of(url));
        told
    }

    /// What Firefox tells as the tab moves within its page, to `url`.
    fn moved_within(url: &str) -> Vec<(&'static str, Value)> {
        let moved = json!({"context": "ctx-0", "navigation": "n1", "url": url, "timestamp": 1});
        vec![("browsingContext.fragmentNavigated", moved)]
    }

    /// What Firefox tells as it saves what is at `url`.
    fn saved(url: &str) -> Vec<(&'static str, Value)> {
        let of = json!({"context": "ctx-0", "navigation": "n1", "url": url, "timestamp": 1});
        vec![
            ("browsingContext.navigationStarted", of.clone()),
            ("browsingContext.downloadWillBegin", of),
        ]
    }

    /// Where the tab of these tests goes, and a fragment of that page.
    const ELSEWHERE: &str = "http://127.0.0.1:8/page";
    const WITHIN: &str = "http://127.0.0.1:8/page#part";

    /// Has the tab `call` (`navigate` to `url`, `reload`), of which Firefox tells `told`:
    /// whether it did.
    async fn goes(
        mock: &bidi_browser_lite::test_support::MockFirefox,
        (handler, call, url): (&McpHandler, &str, &'static str),
        told: Vec<(&'static str, Value)>,
    ) -> bool {
        let command = format!("browsingContext.{call}");
        let answer = move |_: &Value| json!({"navigation": "n1", "url": url});
        mock.bidi().respond_with(&command, answer);
        let telling = ts::tell_during(mock, &command, told);
        let calling = async {
            let to = json!({"url": url});
            match call {
                "reload" => super::super::tools::reload(ts::call(call, json!({})), handler).await,
                _ => super::super::tools::navigate(ts::call(call, to), handler).await,
            }
        };
        tokio::join!(calling, telling).0.is_ok()
    }

    /// ISSUE-83 (Firefox): a navigation or a reload of a paused tab forgets
    /// the pause it replaced, even before the thread says it resumed (that
    /// state can come after the reply), so input tools run on the new page.
    /// One that moves within the page keeps it (#463), and so does one to a
    /// URL that is saved, as the page is paused still: nothing resumed it then.
    #[tokio::test]
    async fn a_navigation_forgets_the_pause_it_replaced() {
        for (call, told, done, replaced) in [
            ("navigate", page_shown(ELSEWHERE), true, true),
            ("reload", page_shown(ELSEWHERE), true, true),
            ("navigate", moved_within(ELSEWHERE), true, false),
            ("navigate", saved(ELSEWHERE), false, false),
        ] {
            // Given a tab paused at a breakpoint
            let mock = ts::firefox_with_debugger().await;
            let rdp = mock.rdp().unwrap();
            let handler = ts::handler(&mock);
            set_breakpoint(breakpoint(0, None), &handler).await.unwrap();
            let session = handler.firefox(None).await.unwrap();
            rdp.pause("breakpoint", None);
            wait_paused(&session, "tab-1").await;
            // When it navigates, with no resumed thread state
            assert_eq!(goes(&mock, (&handler, call, ELSEWHERE), told).await, done);
            // Then the tab is no longer paused, unless it shows the same page
            let paused = paused(&session, None).await;
            assert_eq!(paused.is_none(), replaced, "{call}: {paused:?}");
            ts::stop(&handler).await;
        }
    }

    /// #463 (Firefox): a service worker outlives the document that another replaces, and so
    /// does its pause: forgotten, no `resume` ended it, and it answered no page any more.
    #[tokio::test]
    async fn a_navigation_keeps_the_pause_of_a_service_worker() {
        // Given a tab whose page is paused, and its service worker, and a worker
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        let handler = ts::handler(&mock);
        search_scripts(ts::call("search_scripts", json!({"query": ""})), &handler)
            .await
            .unwrap();
        let session = handler.firefox(None).await.unwrap();
        let shared = session.debuggers.lock().await["tab-1"].clone();
        let service = rdp.add_service_worker("http://localhost:8765/sw.js");
        let worker = rdp.add_worker("http://localhost:8765/dw.js");
        for target in [&service, &worker] {
            let paused = json!({"state": "paused", "why": {"type": "breakpoint"}});
            rdp.emit_target_resources(target, "thread-state", vec![paused]);
            let entry = shared.lock().await;
            while current_pause(&entry).is_none_or(|now| now.target.as_ref() != Some(target)) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
        rdp.pause("breakpoint", None);
        {
            let entry = shared.lock().await;
            paused_at(&entry, &entry.debugger.thread_actor()).await;
        }
        // When another document takes the page's place
        let told = page_shown(ELSEWHERE);
        assert!(goes(&mock, (&handler, "navigate", ELSEWHERE), told).await);
        // Then the service worker alone is paused, and resume goes to it
        let entry = shared.lock().await;
        let left = live_pauses(&entry.debugger, &entry.pauses);
        let left: Vec<_> = left.into_iter().filter_map(|pause| pause.target).collect();
        assert_eq!(left, std::slice::from_ref(&service));
        let thread = entry.debugger.thread_of(&service).unwrap();
        drop(entry);
        resume(ts::call("resume", json!({})), &handler)
            .await
            .unwrap();
        assert_eq!(went_on(rdp), [thread.thread_actor()]);
        ts::stop(&handler).await;
    }

    /// Pauses a worker of the tab, a frame of it and its page, in that order: the threads of
    /// the last two.
    async fn all_paused(
        mock: &bidi_browser_lite::test_support::MockFirefox,
        handler: &McpHandler,
    ) -> [String; 2] {
        let rdp = mock.rdp().unwrap();
        let (frame, source) = tab_with_a_frame(mock, handler).await;
        let worker = rdp.add_worker("http://localhost:8765/dw.js");
        let session = handler.firefox(None).await.unwrap();
        let shared = session.debuggers.lock().await["tab-1"].clone();
        let entry = shared.lock().await;
        let inner = entry.debugger.thread_of(&frame).unwrap();
        let inner = inner.thread_actor().to_string();
        let paused = json!({"state": "paused", "why": {"type": "breakpoint"}});
        rdp.emit_target_resources(&worker, "thread-state", vec![paused]);
        wait_for(async || current_pause(&entry).is_some()).await;
        rdp.emit_target_resources(&frame, "thread-state", vec![paused_in(&frame, &source)]);
        paused_at(&entry, &inner).await;
        rdp.pause("breakpoint", None);
        paused_at(&entry, &entry.debugger.thread_actor()).await;
        [inner, entry.debugger.thread_actor()]
    }

    /// Found with #463 (Firefox): a page that is left while a pause holds an input in its
    /// middle gets the rest of that first, as Firefox gave it to the page that came. Its
    /// frame goes on too, and a worker, which gets no input, stays paused.
    #[tokio::test]
    async fn a_page_left_in_the_middle_of_an_input_gets_the_rest() {
        // Given a tab whose page is paused, its frame and its worker
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        let handler = ts::handler(&mock);
        let documents = all_paused(&mock, &handler).await;
        let session = handler.firefox(None).await.unwrap();
        let threads = Threads::of(&session, ("tab-1", None)).await.unwrap();
        // When an input on its way is to end, which does as the page and the frame run on
        let since = std::time::Instant::now();
        let ended = || wait_for(async || went_on(rdp).len() == 2);
        finish_inputs(&threads, ended).await;
        // Then these did, and the worker did not
        assert!(since.elapsed() < INPUTS_WAIT);
        assert_eq!(went_on(rdp), documents);
        // And one that does not end is waited for no longer than it may take
        let since = std::time::Instant::now();
        finish_inputs(&threads, std::future::pending::<()>).await;
        assert!(since.elapsed() >= INPUTS_WAIT && since.elapsed() < INPUTS_WAIT * 2);
        ts::stop(&handler).await;
    }

    /// Found with #463 (Firefox): a page that is left paused with no input on its way stays
    /// so, and the tab is asked for that first. One that is not left is not asked: an input
    /// that its pause stopped in the middle ends as the agent has the page go on.
    #[tokio::test]
    async fn a_page_left_with_no_input_on_its_way_stays_paused() {
        for (to, first) in [
            (ELSEWHERE, vec![json!([])]),
            ("http://127.0.0.1:8/other#part", vec![json!([])]),
            ("http://127.0.0.1:8/page/#part", vec![json!([])]),
            (WITHIN, vec![]),
        ] {
            // Given a tab whose page is paused, its frame and its worker
            let mock = ts::firefox_with_debugger().await;
            let at =
                json!({"contexts": [{"context": "ctx-0", "url": ELSEWHERE, "children": null}]});
            let answer = move |_: &Value| at.clone();
            mock.bidi().respond_with("browsingContext.getTree", answer);
            let handler = ts::handler(&mock);
            all_paused(&mock, &handler).await;
            mock.bidi().clear_commands();
            // When it goes elsewhere, or to a fragment of the page
            assert!(goes(&mock, (&handler, "navigate", to), moved_within(to)).await);
            // Then it was asked before, unless it stays there, and nothing went on
            let commands = mock.bidi().commands().into_iter();
            let asked = commands.filter(|one| one.method == "input.performActions");
            let asked: Vec<_> = asked.map(|one| one.params["actions"].clone()).collect();
            assert_eq!(asked, first, "{to}");
            assert_eq!(went_on(mock.rdp().unwrap()), Vec::<String>::new());
            ts::stop(&handler).await;
        }
    }

    /// Waits (at most [`WAIT`]) until it `holds`.
    async fn wait_for(holds: impl AsyncFn() -> bool) {
        let deadline = std::time::Instant::now() + WAIT;
        while !holds().await {
            assert!(std::time::Instant::now() < deadline, "it never held");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// RDP-09: search_scripts keeps Chrome's query language.
    #[tokio::test]
    async fn search_scripts_keeps_query_language() {
        // Given two sources with URLs plus an eval source without one
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        let handler = ts::handler(&mock);
        let search = |query: &str| ts::call("search_scripts", json!({"query": query}));
        search_scripts(search(""), &handler).await.unwrap();
        rdp.emit_resources(
            "source",
            vec![
                json!({"actor": "server1.conn1.watcher2.process7//source30", "url": "https://example.com/app.js"}),
                json!({"actor": "server1.conn1.watcher2.process7//source31", "url": null, "introductionType": "debugger eval"}),
            ],
        );
        let session = handler.firefox(None).await.unwrap();
        for _ in 0..100 {
            let entry = session.debuggers.lock().await["tab-1"].clone();
            let sources = entry.lock().await.debugger.sources();
            if sources.iter().any(|s| s.actor.ends_with("source30")) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // When search_scripts runs with "", "@source" and a needle
        let count = ts::text(&search_scripts(search(""), &handler).await.unwrap());
        let sources = ts::text(&search_scripts(search("@source"), &handler).await.unwrap());
        let needle = ts::text(&search_scripts(search("return"), &handler).await.unwrap());
        // Then the eval source is left out and the formats are Chrome's
        assert_eq!(count, "Total cached scripts: 2");
        assert!(
            sources.contains("source30") && !sources.contains("source31"),
            "{sources}"
        );
        assert!(sources.contains("function test()"), "{sources}");
        assert!(
            needle.contains("source30") && needle.contains("source18"),
            "{needle}"
        );
        assert!(needle.contains("\"lineNumber\": 0"), "{needle}");
        ts::stop(&handler).await;
    }

    /// ISSUE-62 (Firefox): a thread's `sources` reply adds the scripts the
    /// announcements missed (inline, module, later ones), once each and
    /// without debugger evaluations.
    #[test]
    fn listed_sources_complete_the_announced_ones() {
        // Given the announced app.js and a thread listing five scripts and
        // two debugger evaluations, app.js among them
        let reply: Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/rdp/thread-sources.json"
        ))
        .unwrap();
        let app = reply["sources"][0].clone();
        let mut known: Vec<SourceInfo> = vec![serde_json::from_value(app).unwrap()];
        // When the reply is merged
        merge_sources(&mut known, &reply);
        // Then the five scripts are known once each, the evaluations left out
        let urls: Vec<&str> = known.iter().filter_map(|s| s.url.as_deref()).collect();
        assert_eq!(
            urls,
            [
                "http://127.0.0.1:8000/r7/app.js",
                "http://127.0.0.1:8000/r7/min.js",
                "http://127.0.0.1:8000/r7/debug.html",
                "http://127.0.0.1:8000/r7/debug.html",
                "http://127.0.0.1:8000/r7/mod.js",
            ]
        );
        assert_eq!(known.len(), 5);
    }

    /// #213 (Firefox): the watcher follows the tab's workers, so their
    /// scripts are the tab's too: searched, and a breakpoint by their URL
    /// binds (and a pause there names its script).
    #[tokio::test]
    async fn workers_scripts_are_the_tabs() {
        // Given a watched Firefox tab running a dedicated and a service worker
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        let handler = ts::handler(&mock);
        let search = || ts::call("search_scripts", json!({"query": ""}));
        let before = ts::text(&search_scripts(search(), &handler).await.unwrap());
        rdp.add_worker("http://localhost:8765/dw.js");
        rdp.add_service_worker("http://localhost:8765/sw.js");
        // When the scripts are counted, once the workers are announced
        let mut after = String::new();
        for _ in 0..100 {
            after = ts::text(&search_scripts(search(), &handler).await.unwrap());
            if after != before {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // Then both workers' scripts are counted
        let count = |text: &str| {
            text.trim_start_matches("Total cached scripts: ")
                .parse::<usize>()
                .unwrap()
        };
        assert_eq!(count(&after), count(&before) + 2, "{before} / {after}");
        ts::stop(&handler).await;
    }

    /// ISSUE-62 (Firefox): an inline script the debugger no longer holds
    /// (it ran and Firefox collected it: an intermittent E2E failure) is
    /// found in the page's `<script>` elements, as on Chrome; one it holds
    /// is listed once, from its source.
    #[tokio::test]
    async fn released_inline_scripts_are_found_in_the_page() {
        // Given a debugger holding `function test() { return 1; }`, and a
        // page with that inline script and another one
        let mock = ts::firefox_with_debugger().await;
        mock.bidi().respond_with("script.evaluate", |params| {
            let page = json!({"url": "http://127.0.0.1:8/", "texts": [
                "function test() { return 1; }",
                "\nconsole.log('hello from e2e');\n",
            ]});
            let asked = params["expression"].as_str().unwrap_or_default();
            assert!(asked.contains("native(document, 'scripts')"), "{asked}");
            ts::evaluate_success(ts::remote(&page))
        });
        let handler = ts::handler(&mock);
        let search = |query: &str| ts::call("search_scripts", json!({"query": query}));
        // When both are searched
        let released = ts::text(
            &search_scripts(search("hello from e2e"), &handler)
                .await
                .unwrap(),
        );
        let held = ts::text(&search_scripts(search("return 1"), &handler).await.unwrap());
        // Then the released one is found in the page, with a note
        let rows: Vec<Value> = serde_json::from_str(&released).unwrap();
        assert_eq!(rows.len(), 1, "{released}");
        assert_eq!(rows[0]["scriptId"], Value::Null);
        assert_eq!(rows[0]["lineInScript"], 1);
        assert!(
            rows[0]["note"]
                .as_str()
                .unwrap()
                .contains("reload the page")
        );
        // And the held one only from its source
        let rows: Vec<Value> = serde_json::from_str(&held).unwrap();
        assert!(
            rows.iter().all(|row| row["scriptId"] != Value::Null),
            "{held}"
        );
        ts::stop(&handler).await;
    }

    /// ISSUE-62 (Firefox): search_scripts asks the tab's thread for its
    /// sources instead of trusting the announcements alone.
    #[tokio::test]
    async fn search_scripts_asks_the_thread_for_its_sources() {
        // Given a Firefox tab with its debugger attached
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        let handler = ts::handler(&mock);
        let search = || ts::call("search_scripts", json!({"query": ""}));
        search_scripts(search(), &handler).await.unwrap();
        rdp.clear_requests();
        // When search_scripts counts the scripts
        search_scripts(search(), &handler).await.unwrap();
        // Then the thread was asked for its sources
        let asked: Vec<String> = rdp
            .requests()
            .into_iter()
            .filter(|r| r.request_type == "sources")
            .map(|r| r.to)
            .collect();
        assert!(asked.iter().any(|to| to.contains("thread")), "{asked:?}");
        ts::stop(&handler).await;
    }

    /// ISSUE-65 (Firefox): a dialog the page opens while a call is
    /// pending (a handler after an `await`) ends the race at once with the
    /// dialog, as a pause does.
    #[tokio::test]
    async fn a_dialog_opened_meanwhile_ends_the_race() {
        // Given a call that never ends, and a confirm opened 50 ms later
        let session = FirefoxSession::new(Default::default());
        let dialog: Arc<tokio::sync::Mutex<crate::handler::dialogs::DialogState>> =
            Default::default();
        let opening = dialog.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let opened = crate::handler::dialogs::OpenDialog::from_firefox(
                &json!({"type": "confirm", "message": "Sure?"}),
            );
            opening.lock().await.open = Some(opened);
        });
        // When the call races the tab's blockers
        let pending = std::future::pending::<()>();
        let raced = tokio::time::timeout(
            Duration::from_secs(2),
            race_blockers(&session, "tab-1", &dialog, pending),
        )
        .await;
        // Then the dialog ends it
        let Ok(Err(Interruption::Dialog(opened))) = raced else {
            panic!("not ended by the dialog");
        };
        assert_eq!(opened.message, "Sure?");
    }

    /// #463 (Firefox): a page that a pause, or a dialog, blocks is sent no input, which
    /// Firefox would drop and answer as if it were done.
    #[tokio::test]
    async fn a_blocked_page_is_sent_no_input() {
        // Given a tab with a breakpoint
        let mock = ts::firefox_with_debugger().await;
        let handler = ts::handler(&mock);
        set_breakpoint(breakpoint(0, None), &handler).await.unwrap();
        let session = handler.firefox(None).await.unwrap();
        let (id, tab) = session.tab(None).await.unwrap();
        let input = async || {
            let acting = async {
                crate::backend::bidi::page::command(&tab.tab, "input.performActions", json!({}))
                    .await?;
                Ok(None)
            };
            race_input(&session, (&id, &tab.tab), acting).await.unwrap()
        };
        mock.bidi().respond_with("script.evaluate", |_| {
            ts::evaluate_success(ts::remote(&json!(true)))
        });
        // When it is sent an input as it runs, Then it gets it, and what it waited for
        // runs before it and after
        assert_eq!(input().await, None);
        let sent = mock.bidi().commands();
        let sent: Vec<&str> = sent.iter().map(|c| c.method.as_str()).collect();
        let ran = "script.evaluate";
        assert!(
            sent.ends_with(&[ran, "input.performActions", ran]),
            "{sent:?}"
        );
        // And with a dialog open, or paused, it is sent none
        let alert = json!({"type": "alert", "message": "7"});
        let alert = crate::handler::dialogs::OpenDialog::from_firefox(&alert);
        tab.dialog.lock().await.open = Some(alert.clone());
        let missed = |by| Some(Interruption::Missed(Box::new(by)));
        assert_eq!(input().await, missed(Interruption::Dialog(alert)));
        tab.dialog.lock().await.open = None;
        mock.rdp().unwrap().pause("breakpoint", None);
        wait_paused(&session, &id).await;
        let paused = paused(&session, None).await.unwrap();
        assert_eq!(input().await, missed(Interruption::Paused(paused.0)));
        assert_eq!(mock.bidi().count("input.performActions"), 1);
        ts::stop(&handler).await;
    }

    /// #463 (Firefox): a dialog that the page opens as it runs what an input led to, after
    /// Firefox answered that, is told.
    #[tokio::test]
    async fn a_dialog_that_an_input_led_to_is_told() {
        // Given a tab with a breakpoint, which opens a dialog once it got an input
        let mock = ts::firefox_with_debugger().await;
        let handler = ts::handler(&mock);
        set_breakpoint(breakpoint(0, None), &handler).await.unwrap();
        let session = handler.firefox(None).await.unwrap();
        let (id, tab) = session.tab(None).await.unwrap();
        mock.bidi().respond_with("script.evaluate", |_| {
            ts::evaluate_success(ts::remote(&json!(true)))
        });
        let (gets, got) = tokio::sync::oneshot::channel();
        let acting = async {
            mock.bidi().clear_commands();
            mock.bidi().stop_replying();
            gets.send(()).unwrap();
            Ok(None)
        };
        let opening = async {
            got.await.unwrap();
            let context = tab.tab.context_id();
            let opened = json!({"context": context, "type": "alert", "message": "7"});
            let opened = vec![("browsingContext.userPromptOpened", opened)];
            ts::tell_during(&mock, "script.evaluate", opened).await;
        };
        // When it is sent one
        let (raced, ()) = tokio::join!(race_input(&session, (&id, &tab.tab), acting), opening);
        // Then the dialog is what blocks it, and the input was not missed
        let blocked = raced.unwrap();
        assert!(
            matches!(&blocked, Some(Interruption::Dialog(open)) if open.message == "7"),
            "{blocked:?}"
        );
    }

    /// #463 (Firefox): each thread of a tab pauses by itself. A page runs on beside a
    /// worker of its own that is paused, or a frame of another origin, and so does the
    /// frame beside the worker. The tab is paused where the last one stopped, and once
    /// that runs again where the one before is.
    #[tokio::test]
    async fn each_thread_of_a_tab_pauses_by_itself() {
        // Given a tab with a frame of another origin and a worker
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        let handler = ts::handler(&mock);
        let (frame, _) = tab_with_a_frame(&mock, &handler).await;
        let worker = rdp.add_worker("http://localhost:8765/dw.js");
        let session = handler.firefox(None).await.unwrap();
        let (id, tab) = session.tab(None).await.unwrap();
        let inside = super::super::frames::frame_tab(&tab.tab, "ctx-frame");
        let inside = inside.await.unwrap();
        let held_at = async |tab| held(&session, (&id, tab)).await.is_some();
        let paused = json!({"state": "paused", "why": {"type": "breakpoint"}});
        let runs = json!({"state": "resumed"});
        let tell = |target: &str, state: &Value| {
            rdp.emit_target_resources(target, "thread-state", vec![state.clone()]);
        };
        let shared = session.debuggers.lock().await[&id].clone();
        let last = async || current_pause(&*shared.lock().await);
        for (target, in_the_frame) in [(&worker, false), (&frame, true)] {
            // When one of them pauses, Then what runs beside it is not held
            tell(target, &paused);
            wait_paused(&session, &id).await;
            let first = last().await.unwrap();
            assert_eq!(first.target.as_ref(), Some(target));
            assert!(!held_at(&tab.tab).await, "{target}");
            assert_eq!(held_at(&inside).await, in_the_frame, "{target}");
            // And when the page pauses too it is, and is where the tab is paused
            rdp.pause("breakpoint", None);
            while last().await.as_ref() == Some(&first) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            assert!(held_at(&tab.tab).await && held_at(&inside).await);
            // And once the page runs again the tab is where it was before
            rdp.emit_resources("thread-state", vec![runs.clone()]);
            while last().await.as_ref() != Some(&first) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            assert!(!held_at(&tab.tab).await, "{target}");
            tell(target, &runs);
            while last().await.is_some() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
        ts::stop(&handler).await;
    }

    /// What the thread of `target` announces as it pauses, at the line 2 (RDP's) of `source`.
    fn paused_in(target: &str, source: &str) -> Value {
        let process = target.split("//").next().unwrap();
        let top = json!({"actor": format!("{process}//frame1"), "type": "call",
            "where": {"actor": source, "line": 2, "column": 16}});
        json!({"state": "paused", "why": {"type": "breakpoint"}, "frame": top})
    }

    /// The threads asked to go on, in order.
    fn went_on(rdp: &bidi_browser_lite::test_support::MockRdp) -> Vec<String> {
        let asked = rdp.requests().into_iter();
        let asked = asked.filter(|request| request.request_type == "resume");
        asked.map(|request| request.to).collect()
    }

    /// The actor of the thread that `pause` is in.
    fn whose(entry: &TabDebugger, pause: &PauseInfo) -> String {
        let thread = paused_thread(&entry.debugger, Some(pause));
        thread.thread_actor().to_string()
    }

    /// Waits until the last pause of the tab of `entry` is in `thread`.
    async fn paused_at(entry: &TabDebugger, thread: &str) -> PauseInfo {
        let deadline = std::time::Instant::now() + WAIT;
        loop {
            assert!(std::time::Instant::now() < deadline, "not paused there");
            match current_pause(entry) {
                Some(now) if whose(entry, &now) == thread => return now,
                _ => tokio::time::sleep(Duration::from_millis(5)).await,
            }
        }
    }

    /// #463 (Firefox): the agent steps in one thread, also when another pauses right after
    /// that one stopped, where no step of it did. Once it has the first run again the tab is
    /// paused in the other, and the reply says so.
    #[tokio::test]
    async fn a_step_stays_in_its_thread() {
        // Given a tab whose page is paused, and a frame of it that pauses as it is stepped
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        let handler = ts::handler(&mock);
        let (frame, source) = tab_with_a_frame(&mock, &handler).await;
        let session = handler.firefox(None).await.unwrap();
        rdp.pause("breakpoint", None);
        wait_paused(&session, "tab-1").await;
        let (page, inner) = {
            let entry = session.debuggers.lock().await["tab-1"].clone();
            let debugger = entry.lock().await.debugger.clone();
            (debugger.thread(), debugger.thread_of(&frame).unwrap())
        };
        let paused = paused_in(&frame, &source);
        let pausing = async {
            rdp.wait_for_request("resume", WAIT).await.unwrap();
            rdp.emit_target_resources(&frame, "thread-state", vec![paused]);
        };
        let over = || step_over(ts::call("step_over", json!({})), &handler);
        let on = || resume(ts::call("resume", json!({})), &handler);
        // Where the tab is paused, by a reply, and whether that is in a thread beside
        let at = |reply: &ToolResult| {
            let beside = ts::text(reply.as_ref().unwrap()).contains(BESIDE);
            let reply = ts::json_of(reply.as_ref().unwrap());
            let url = reply["location"]["url"].as_str().map(str::to_string);
            assert_eq!(reply["paused"] == true, url.is_some());
            url.map(|url| (url, beside))
        };
        let (here, there) = (SCRIPT.to_string(), FRAME_SCRIPT.to_string());
        // When it is stepped, twice, Then it is where the page stops
        let (stepped, ()) = tokio::join!(over(), pausing);
        assert_eq!(at(&stepped), Some((here.clone(), false)));
        assert_eq!(at(&over().await), Some((here, false)));
        // And as it runs again the tab is paused in the frame, until that does too
        assert_eq!(at(&on().await), Some((there, true)));
        assert_eq!(at(&on().await), None);
        let page = page.thread_actor().to_string();
        let asked = [
            page.clone(),
            page.clone(),
            page,
            inner.thread_actor().into(),
        ];
        assert_eq!(went_on(rdp), asked);
        ts::stop(&handler).await;
    }

    /// What a reply says of a pause in another thread than the one that went on.
    const BESIDE: &str = "Another thread of the tab";

    /// #463 (Firefox): with two threads paused, `resume` has the last go on and waits for
    /// that to stop again: the other one, paused since before, is no such stop.
    #[tokio::test]
    async fn a_resume_waits_for_a_pause_that_is_new() {
        // Given a tab whose page is paused, and then a frame of it
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        let handler = ts::handler(&mock);
        let (frame, source) = tab_with_a_frame(&mock, &handler).await;
        let session = handler.firefox(None).await.unwrap();
        rdp.pause("breakpoint", None);
        wait_paused(&session, "tab-1").await;
        let shared = session.debuggers.lock().await["tab-1"].clone();
        {
            let entry = shared.lock().await;
            let paused = paused_in(&frame, &source);
            rdp.emit_target_resources(&frame, "thread-state", vec![paused]);
            let inner = entry.debugger.thread_of(&frame).unwrap();
            paused_at(&entry, inner.thread_actor()).await;
        }
        // When it is resumed, and the frame stops further on, after a while
        let stops = async {
            rdp.wait_for_request("resume", WAIT).await.unwrap();
            tokio::time::sleep(PAUSE_POLL * 4).await;
            let mut paused = paused_in(&frame, &source);
            paused["frame"]["where"]["line"] = json!(3);
            let states = vec![json!({"state": "resumed"}), paused];
            rdp.emit_target_resources(&frame, "thread-state", states);
        };
        let resuming = resume(ts::call("resume", json!({})), &handler);
        let (reply, ()) = tokio::join!(resuming, stops);
        // Then the reply is of that stop
        let reply = reply.unwrap();
        assert!(!ts::text(&reply).contains(BESIDE), "{reply:?}");
        let at = &ts::json_of(&reply)["location"];
        assert_eq!(
            (&at["url"], &at["line_number"]),
            (&json!(FRAME_SCRIPT), &json!(2))
        );
        ts::stop(&handler).await;
    }

    /// What stops in a tab as its page is stepped, by the name of the `moment`: a frame of
    /// it first, as `paused` tells, unless "it stops" alone, and the page, or the next one.
    async fn stops(
        rdp: &bidi_browser_lite::test_support::MockRdp,
        moment: &str,
        (frame, paused): (&str, Value),
    ) {
        if moment != "it stops" {
            rdp.emit_target_resources(frame, "thread-state", vec![paused]);
            tokio::time::sleep(PAUSE_POLL * 4).await;
        }
        if moment == "the next page is" {
            rdp.navigate();
        }
        if moment != "only another is paused" {
            rdp.pause("breakpoint", None);
        }
    }

    /// #463 (Firefox): a step is over once its own thread stops, and not as another one
    /// pauses; it says where that is when its own does not stop, and where the next page is
    /// when it led there.
    #[tokio::test]
    async fn a_step_is_over_as_its_own_thread_stops() {
        let moments = [
            "it stops",
            "it stops after another",
            "only another is paused",
            "the next page is",
        ];
        for moment in moments {
            // Given a tab whose page goes on from a pause, and a frame of it
            let mock = ts::firefox_with_debugger().await;
            let rdp = mock.rdp().unwrap();
            let handler = ts::handler(&mock);
            let (frame, source) = tab_with_a_frame(&mock, &handler).await;
            let session = handler.firefox(None).await.unwrap();
            let shared = session.debuggers.lock().await["tab-1"].clone();
            let entry = shared.lock().await;
            let page = entry.debugger.thread_actor();
            let inner = entry.debugger.thread_of(&frame).unwrap();
            rdp.pause("breakpoint", None);
            let before = paused_at(&entry, &page).await;
            rdp.emit_resources("thread-state", vec![json!({"state": "resumed"})]);
            // When something stops as it is stepped
            let stopping = stops(rdp, moment, (&frame, paused_in(&frame, &source)));
            let limit = match moment {
                "only another is paused" => PAUSE_POLL * 8,
                _ => WAIT,
            };
            let since = std::time::Instant::now();
            let (stopped, ()) = tokio::join!(stopped_again(&entry, &before, limit), stopping);
            let at_once = since.elapsed() < limit;
            // Then it is where its own thread does, or that page's, or else the other
            let beside = moment == "only another is paused";
            assert_eq!(at_once, !beside, "{moment}");
            let wanted = match beside {
                true => inner.thread_actor().to_string(),
                false => entry.debugger.thread_actor(),
            };
            let acts_on = whose(&entry, &current_pause(&entry).unwrap());
            assert_eq!(acts_on, wanted, "{moment}");
            let stopped_in = stopped.as_ref().map(|stopped| whose(&entry, stopped));
            assert_eq!(stopped_in, (!beside).then_some(wanted), "{moment}");
            assert_eq!(stopped_in == Some(page), moment.starts_with("it stops"));
            // And it is known which of the two that is
            let halt = halted(&entry, stopped, Some(&before)).await;
            let told = matches!(halt, Some(Halt::Beside(_)));
            assert_eq!(told, beside, "{moment}: {halt:?}");
            drop(entry);
            ts::stop(&handler).await;
        }
    }

    /// #466 (Firefox): a wait for an element of a frame of another origin that was paused
    /// says so once its time passes, and where; one for an element of the page, which runs
    /// on, names no pause.
    #[tokio::test]
    async fn a_wait_in_a_paused_frame_names_its_pause() {
        // Given a tab whose frame f1 alone is paused
        let mock = ts::firefox_with_debugger().await;
        let handler = ts::handler(&mock);
        let (frame, source) = tab_with_a_frame(&mock, &handler).await;
        let bidi = mock.bidi();
        bidi.respond_with("script.evaluate", |params| {
            let expression = params["expression"].as_str().unwrap_or_default();
            ts::evaluate_success(match expression.contains("return el.contentWindow") {
                true => json!({"type": "window", "value": {"context": "ctx-9"}}),
                false => ts::remote(&json!({"href": "http://a/"})),
            })
        });
        let shown = json!({"context": "ctx-9", "url": "http://b/", "children": null});
        let shown = json!({ "contexts": [shown] });
        bidi.respond_with("browsingContext.getTree", move |_| shown.clone());
        let session = handler.firefox(None).await.unwrap();
        let entry = crate::handler::frames::FrameEntry {
            key: "ctx-9".into(),
            parent: 0,
            owner: "e2".into(),
        };
        session.frames.with("tab-1", |table| table.register(entry));
        let paused = vec![paused_in(&frame, &source)];
        mock.rdp()
            .unwrap()
            .emit_target_resources(&frame, "thread-state", paused);
        wait_paused(&session, "tab-1").await;
        for (selector, held) in [("f1 >>> #done", true), ("#done", false)] {
            // When an element that is not there is waited for
            let wait = json!({"selector": selector, "timeout_ms": 50});
            let waited =
                crate::backend::bidi::tools::wait_for(ts::call("wait_for", wait), &handler);
            let error = waited.await.unwrap_err().to_string();
            // Then the timeout names the pause of what it is in
            let says =
                format!("A frame of the page is paused in the debugger at {FRAME_SCRIPT} line 1");
            assert!(error.starts_with("Timed out after "), "{error}");
            assert_eq!(error.contains(&says), held, "{selector}: {error}");
            assert_eq!(error.contains("paused"), held, "{selector}: {error}");
        }
        ts::stop(&handler).await;
    }

    /// #463 (Firefox): of a tab with two threads paused, a `resume` that Firefox refuses for
    /// the last, as that one runs already, goes to the other.
    #[tokio::test]
    async fn a_resume_refused_for_a_thread_goes_to_the_one_before() {
        // Given a tab whose frame is paused, and its page for the server alone
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        let handler = ts::handler(&mock);
        let (frame, source) = tab_with_a_frame(&mock, &handler).await;
        let session = handler.firefox(None).await.unwrap();
        let shared = session.debuggers.lock().await["tab-1"].clone();
        let (page, inner) = {
            let entry = shared.lock().await;
            let inner = entry.debugger.thread_of(&frame).unwrap();
            let inner = inner.thread_actor().to_string();
            let paused = paused_in(&frame, &source);
            rdp.emit_target_resources(&frame, "thread-state", vec![paused]);
            paused_at(&entry, &inner).await;
            rdp.pause("breakpoint", None);
            paused_at(&entry, &entry.debugger.thread_actor()).await;
            (entry.debugger.thread_actor(), inner)
        };
        let refusal = json!({"from": page, "error": "wrongState",
            "message": "Can't resume when debuggee isn't paused. Current state is 'running'"});
        rdp.emit_before_reply("resume", refusal);
        // When it is resumed
        let reply = resume(ts::call("resume", json!({})), &handler).await;
        // Then the frame is
        let reply = ts::text(&reply.unwrap());
        assert!(!reply.contains(debugging::NOTHING_TO_RESUME), "{reply}");
        assert_eq!(went_on(rdp), [page, inner]);
        ts::stop(&handler).await;
    }

    /// Firefox's refusal to have a thread go on that runs already.
    fn runs_already() -> BidiError {
        BidiError::ProtocolError {
            error: "wrongState".into(),
            message: "Can't resume when debuggee isn't paused. Current state is 'running'".into(),
            stacktrace: None,
        }
    }

    /// ISSUE-66 (Firefox): Firefox refusing a resume because nothing is
    /// paused (`wrongState`) answers as on Chrome; RDP failures are labelled
    /// RDP, not BiDi.
    #[test]
    fn a_resume_refused_when_running_is_not_an_error() {
        // Given Firefox's refusal, and another RDP failure
        let refusal = runs_already();
        let other = BidiError::ProtocolError {
            error: "noSuchActor".into(),
            message: "No such actor".into(),
            stacktrace: None,
        };
        // Then only the refusal means "not paused", and errors say RDP
        assert!(not_paused_refusal(&refusal));
        assert!(!not_paused_refusal(&other));
        let error = rdp_error("resume", &other).to_string();
        assert!(
            error.starts_with("Firefox (RDP) protocol error in resume:"),
            "{error}"
        );
    }

    /// A tab closed beside another watched one leaves that one following
    /// its service workers: Firefox follows them by site, and the closed
    /// tab's unwatch ended the other's watch too (a service worker the
    /// remaining tab then registered was never listed). The remaining
    /// tab's watcher is asked again.
    #[tokio::test]
    async fn closing_a_tab_keeps_the_others_service_workers_watched() {
        // Given tab-1 and tab-2, both watched
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        three_tabs(rdp);
        let handler = ts::handler(&mock);
        crate::backend::bidi::tools::open_tab(ts::call("open_tab", json!({})), &handler)
            .await
            .unwrap();
        set_breakpoint(breakpoint(1, Some("tab-2")), &handler)
            .await
            .unwrap();
        // When tab-2 is closed
        let close = ts::call("close_tab", json!({"tab_id": "tab-2"}));
        crate::backend::bidi::tools::close_tab(close, &handler)
            .await
            .unwrap();
        // Then, after tab-2 unwatched its service workers, the watcher is
        // asked to follow them again (the mock's tabs share one watcher)
        let service_workers = |kind: &str| {
            let requests = rdp.requests();
            requests
                .iter()
                .rposition(|r| r.request_type == kind && r.params["targetType"] == "service_worker")
        };
        for _ in 0..100 {
            if service_workers("unwatchTargets").is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let unwatched = service_workers("unwatchTargets").unwrap();
        for _ in 0..100 {
            if service_workers("watchTargets") > Some(unwatched) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(service_workers("watchTargets") > Some(unwatched));
        ts::stop(&handler).await;
    }

    /// #392: a tab its page closed, too: its watcher may have been the one
    /// that heard the site's service worker, and only `close_tab` had the
    /// others follow it again.
    #[tokio::test]
    async fn a_tab_closed_by_its_page_leaves_the_others_following_their_workers() {
        // Given tab-1 and tab-2, both watched
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        three_tabs(rdp);
        let handler = ts::handler(&mock);
        crate::backend::bidi::tools::open_tab(ts::call("open_tab", json!({})), &handler)
            .await
            .unwrap();
        let session = handler.firefox(None).await.unwrap();
        let (_, tab) = session.tab(Some("tab-2")).await.unwrap();
        assert!(session.debuggers.lock().await.contains_key("tab-2"));
        rdp.clear_requests();
        // When the page of tab-2 closes it
        let gone = json!({"context": tab.tab.context_id(), "url": "about:blank", "parent": null});
        mock.bidi().emit("browsingContext.contextDestroyed", gone);
        // Then tab-1's watcher is asked to follow its service workers again
        let again = || {
            let requests = rdp.requests().into_iter();
            let workers = requests.filter(|r| r.params["targetType"] == "service_worker");
            workers.map(|r| r.request_type).collect::<Vec<_>>()
        };
        let deadline = std::time::Instant::now() + WAIT;
        while again().last().map(String::as_str) != Some("watchTargets") {
            assert!(std::time::Instant::now() < deadline, "{:?}", again());
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        ts::stop(&handler).await;
    }

    /// RDP-10: Detaching removes breakpoints first.
    #[tokio::test]
    async fn detach_removes_breakpoints_first() {
        // Given tab-2 with breakpoints bp-1 and bp-2
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        three_tabs(rdp);
        let handler = ts::handler(&mock);
        crate::backend::bidi::tools::open_tab(ts::call("open_tab", json!({})), &handler)
            .await
            .unwrap();
        set_breakpoint(breakpoint(1, Some("tab-2")), &handler)
            .await
            .unwrap();
        set_breakpoint(breakpoint(2, Some("tab-2")), &handler)
            .await
            .unwrap();
        // When the tab is closed
        let close = ts::call("close_tab", json!({"tab_id": "tab-2"}));
        crate::backend::bidi::tools::close_tab(close, &handler)
            .await
            .unwrap();
        rdp.wait_for_request("unwatchTargets", WAIT).await.unwrap();
        // Then both removals were sent before the watcher was unwatched
        let kinds: Vec<String> = rdp
            .requests()
            .into_iter()
            .map(|r| r.request_type)
            .filter(|t| t == "removeBreakpoint" || t.starts_with("unwatch"))
            .collect();
        assert_eq!(kinds[..2], ["removeBreakpoint", "removeBreakpoint"]);
        assert!(
            kinds[2..].iter().all(|t| t.starts_with("unwatch")),
            "{kinds:?}"
        );
        ts::stop(&handler).await;
    }

    /// RDP-12: send_rdp_request resolves actor shortcuts.
    #[tokio::test]
    async fn raw_rdp_resolves_actor_shortcuts() {
        // Given a Firefox instance whose tab thread actor is the mock's thread1
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        let handler = ts::handler(&mock);
        // When send_rdp_request goes to "thread" with request_type "frames"
        let args = json!({"to": "thread", "request_type": "frames", "params": "{}"});
        let reply =
            super::super::raw::send_rdp_request(ts::call("send_rdp_request", args), &handler)
                .await
                .unwrap();
        // Then the mock got it on the thread actor and the reply is JSON
        let thread = "server1.conn1.watcher2.process7//thread1";
        assert_eq!(rdp.requests_to(thread)[0].request_type, "frames");
        assert!(ts::json_of(&reply)["frames"].is_array());
        ts::stop(&handler).await;
    }

    /// RDP-07 / RDP-03 (argument half): no pause, no evaluation; URL required.
    #[tokio::test]
    async fn firefox_breakpoints_by_url() {
        let handler = crate::handler::test_handler();
        let params = serde_json::from_value(
            json!({"name": "set_breakpoint", "arguments": {"script_id": "12", "line_number": 3}}),
        )
        .unwrap();
        let err = set_breakpoint(params, &handler).await.unwrap_err();
        assert!(format!("{err:?}").contains("by `url`"));
    }

    /// The script of the mock tab's iframe of another origin.
    const FRAME_SCRIPT: &str = "http://localhost:8765/inner.js";

    /// The mock tab's iframe of another origin, with `inner.js` (line 2,
    /// RDP's, breakable at column 16): its target actor and its source's,
    /// once the tab's debugger knows them.
    async fn tab_with_a_frame(
        mock: &bidi_browser_lite::test_support::MockFirefox,
        handler: &McpHandler,
    ) -> (String, String) {
        let rdp = mock.rdp().unwrap();
        let frame = rdp.add_frame("http://localhost:8765/inner.html");
        let source = rdp.add_frame_source(&frame, FRAME_SCRIPT, json!({ "2": [16] }));
        search_scripts(ts::call("search_scripts", json!({"query": ""})), handler)
            .await
            .unwrap();
        let session = handler.firefox(None).await.unwrap();
        for _ in 0..100 {
            let entry = session.debuggers.lock().await["tab-1"].clone();
            if !entry.lock().await.debugger.frame_sources(&frame).is_empty() {
                return (frame, source);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the frame's source was not announced");
    }

    /// ISSUE-36 (Firefox): the scripts of a frame of another origin are
    /// searched, and a breakpoint by its URL binds at its source's column.
    #[tokio::test]
    async fn frame_scripts_are_searched_and_break() {
        // Given a tab with a frame of another origin
        let mock = ts::firefox_with_debugger().await;
        let handler = ts::handler(&mock);
        let (_, source) = tab_with_a_frame(&mock, &handler).await;
        // When its scripts are searched, Then the frame's is found
        let search = ts::call("search_scripts", json!({"query": "function test"}));
        let found = ts::text(&search_scripts(search, &handler).await.unwrap());
        assert!(found.contains(&source), "{found}");
        // When a breakpoint is set on its line 1 (0-based) without a column
        let args = json!({"url": FRAME_SCRIPT, "line_number": 1});
        let reply = set_breakpoint(ts::call("set_breakpoint", args), &handler)
            .await
            .unwrap();
        // Then it binds at the frame source's column
        let reply = ts::json_of(&reply);
        assert_eq!(
            (reply["column_number"].clone(), reply["resolved"].clone()),
            (json!(16), json!(true))
        );
        ts::stop(&handler).await;
    }

    /// ISSUE-36 (Firefox): a pause in a frame of another origin names the
    /// frame's script, and is evaluated, stepped and resumed in the
    /// frame's thread.
    #[tokio::test]
    async fn frame_pauses_are_handled_in_the_frame() {
        // Given a frame paused at its inner.js, line 2 column 16 (RDP's)
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        let handler = ts::handler(&mock);
        let (frame, source) = tab_with_a_frame(&mock, &handler).await;
        let process = frame.split("//").next().unwrap().to_string();
        let top = json!({"actor": format!("{process}//frame1"), "type": "call", "where": {"actor": source, "line": 2, "column": 16}});
        rdp.pause_frame(&frame, "breakpoint", Some(top));
        let session = handler.firefox(None).await.unwrap();
        wait_paused(&session, "tab-1").await;
        // Then the pause names the frame's script
        let Some(Paused(Some(at))) = paused(&session, None).await else {
            panic!("no pause location");
        };
        assert_eq!(
            (at.url.as_deref(), at.line, at.column),
            (Some(FRAME_SCRIPT), 1, 16)
        );
        // When evaluate_on_call_frame, step_over and resume run
        let evaluate = ts::call("evaluate_on_call_frame", json!({"expression": "n"}));
        evaluate_on_call_frame(evaluate, &handler).await.unwrap();
        step_over(ts::call("step_over", json!({})), &handler)
            .await
            .unwrap();
        resume(ts::call("resume", json!({})), &handler)
            .await
            .unwrap();
        // Then each went to the frame's thread or console
        let thread = format!("{process}//thread1");
        let console = format!("{process}//consoleActor3");
        let to = |kind: &str| -> Vec<String> {
            rdp.requests()
                .into_iter()
                .filter(|r| r.request_type == kind)
                .map(|r| r.to)
                .collect()
        };
        assert_eq!(to("frames"), std::slice::from_ref(&thread));
        assert_eq!(to("evaluateJSAsync").last(), Some(&console));
        assert_eq!(to("resume"), [thread.clone(), thread]);
        ts::stop(&handler).await;
    }

    /// #388: a pause ends with its document: a frame of another origin that
    /// its page reloads or removes while paused says no `thread-state`, only
    /// that its target is gone, and the tab refused every input as paused.
    #[tokio::test]
    async fn a_pause_goes_with_its_frame() {
        // Given a frame paused
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        let handler = ts::handler(&mock);
        let (frame, _) = tab_with_a_frame(&mock, &handler).await;
        rdp.pause_frame(&frame, "breakpoint", None);
        let session = handler.firefox(None).await.unwrap();
        wait_paused(&session, "tab-1").await;
        // When its page removes it
        rdp.remove_frame(&frame);
        // Then the tab is not paused, for call_stack either, and resume has
        // nothing to resume
        let deadline = std::time::Instant::now() + WAIT;
        while paused(&session, None).await.is_some() {
            assert!(std::time::Instant::now() < deadline, "paused still");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let refused = call_stack(ts::call("call_stack", json!({})), &handler).await;
        let refused = refused.unwrap_err().to_string();
        assert!(refused.contains(debugging::NOT_PAUSED), "{refused}");
        // And a pause of the page itself is another, and is kept
        rdp.pause("breakpoint", None);
        wait_paused(&session, "tab-1").await;
        ts::stop(&handler).await;
    }

    /// #388: the pause Firefox refused to end is forgotten, and one that
    /// came meanwhile is kept.
    #[test]
    fn only_the_refused_pause_is_forgotten() {
        // Given a pause kept
        let pause = Pauses::default();
        let paused = packet(include_str!(
            "../../../tests/fixtures/rdp/resources-thread-state-paused.json"
        ));
        let announce = |target| apply_states(&pause, target, parse_thread_states(&paused));
        announce(Some("page"));
        let refused = last(&pause);
        assert!(refused.is_some());
        // When Firefox refuses to end it, Then it is forgotten
        let refused = refused.unwrap();
        pause.forget(&refused);
        assert_eq!(last(&pause), None);
        // When another came before the refusal, Then that one is kept
        announce(Some("frame"));
        let later = last(&pause);
        assert!(later.is_some());
        pause.forget(&refused);
        assert_eq!(last(&pause), later);
    }

    /// #388: a pause Firefox does not have (`wrongState`) is forgotten once
    /// it refuses a resume or a step, which say that nothing is paused. The step is
    /// refused here and not by the mock, which steps all the same then, and announces a
    /// pause that is another one.
    #[tokio::test]
    async fn a_refused_pause_is_forgotten() {
        for step in [false, true] {
            // Given a tab paused, for the server alone
            let mock = ts::firefox_with_debugger().await;
            let rdp = mock.rdp().unwrap();
            let handler = ts::handler(&mock);
            let session = handler.firefox(None).await.unwrap();
            search_scripts(ts::call("search_scripts", json!({"query": ""})), &handler)
                .await
                .unwrap();
            rdp.pause("breakpoint", None);
            wait_paused(&session, "tab-1").await;
            let entry = session.debuggers.lock().await["tab-1"].clone();
            // When it is stepped, or resumed
            let (said, wanted) = if step {
                let refuses = async |_: &TargetThread| Err(runs_already());
                let stepping = gone_on(&*entry.lock().await, refuses).await;
                let said = stepped_from(stepping, "next").unwrap_err().to_string();
                (said, debugging::NOT_PAUSED)
            } else {
                let thread = entry.lock().await.debugger.thread_actor();
                let refusal = json!({"from": thread, "error": "wrongState",
                    "message": "Can't resume when debuggee isn't paused. Current state is 'running'"});
                rdp.emit_before_reply("resume", refusal);
                let reply = resume(ts::call("resume", json!({})), &handler).await;
                (ts::text(&reply.unwrap()), debugging::NOTHING_TO_RESUME)
            };
            // Then nothing was paused, and that pause is not kept
            assert!(said.contains(wanted), "{said}");
            assert_eq!(current_pause(&*entry.lock().await), None);
            ts::stop(&handler).await;
        }
    }
}
