//! The debugger of a tab's frames of another origin on Chrome (#36). Such
//! a frame runs in another process, with a target and a session of its own
//! (`frame_watch` attaches it), so its scripts, breakpoints and pauses are
//! only known there. Its scripts join the tab's under ids of the form
//! `2.17` (frame 2, Chrome's script 17): each process numbers its scripts
//! from 1, so plain ids would collide with the page's. Breakpoints by URL
//! are set in every frame, also in frames that attach later; a pause
//! notes its frame, where `resume`, `step_over` and
//! `evaluate_on_call_frame` then go, and is announced to whoever waits on
//! the tab ([`FrameEvents`]), also for frames that attached meanwhile.

use super::with_script_url;
use crate::handler::cdp_domains::cdp_target::CdpTarget;
use crate::handler::debugging::{
    CallStack, PauseLocation, Paused, PausedFrame, resolve_script_url,
};
use crate::handler::dialogs::DialogState;
use crate::handler::{DebuggerState, ScriptInfo};
use cdp_browser_lite::{CdpResult, Tab, WsResponse};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::Mutex;
use tokio::sync::broadcast;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::{Stream, StreamExt};

/// How many frame pauses and resumes wait for a slow reader.
const FRAME_EVENTS: usize = 16;

/// The pauses and resumes of a tab's debugged frames, with their tab's
/// script ids ([`in_frame`]), for the calls waiting on the tab (see
/// [`debugger_events`]).
pub(crate) struct FrameEvents(broadcast::Sender<WsResponse>);

impl Default for FrameEvents {
    fn default() -> Self {
        Self(broadcast::channel(FRAME_EVENTS).0)
    }
}

impl FrameEvents {
    /// Announces `event` (nobody waiting is fine).
    pub(crate) fn announce(&self, event: WsResponse) {
        let _ = self.0.send(event);
    }

    /// The frame events from now on.
    pub(crate) fn subscribe(&self) -> broadcast::Receiver<WsResponse> {
        self.0.subscribe()
    }
}

/// A frame of another origin whose debugger feeds its tab's state.
#[derive(Clone)]
pub(crate) struct DebuggedFrame {
    /// The number that prefixes its script ids.
    pub(crate) number: u32,
    /// Its target id: the entry goes when that target detaches.
    pub(crate) target_id: String,
    /// The session the server attached to it.
    pub(crate) tab: Tab,
    /// Whether it is on its way to another page (`page::leaving`; nothing else
    /// of a tab's state is kept of a frame).
    pub(crate) page: Arc<Mutex<DialogState>>,
    /// Whether its thread is stopped in the debugger.
    stopped: Stopped,
}

impl DebuggedFrame {
    /// Where its commands go.
    pub(crate) fn target(&self) -> CdpTarget {
        CdpTarget::tab(self.tab.clone()).guarding(self.page.clone())
    }
}

/// Whether the thread of a frame is stopped in the debugger, from its
/// `Debugger.paused` to its `Debugger.resumed`, kept or not by the tab.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Stopped {
    #[default]
    No,
    Yes,
    /// Its page replaced the document meanwhile: once the new one has its
    /// context, it is freed ([`unfreeze`]).
    WithoutItsDocument,
}

/// The function whose `debugger;` statement [`unfreeze`] pauses at, which
/// tells that pause from the page's.
const UNFREEZE: &str = "browserControlMcpUnfreezesTheFrame";

/// Whether the pause `params` announce is [`unfreeze`]'s.
pub(crate) fn is_unfreezing(params: &Option<Value>) -> bool {
    let top = params.as_ref().map(|p| &p["callFrames"][0]["functionName"]);
    top.is_some_and(|name| name == UNFREEZE)
}

/// Whether the context `event` announces is the one the page's scripts run in,
/// and not another world of the document, such as the server's (`own_world`).
fn of_the_page(event: &WsResponse) -> bool {
    let context = event.params.as_ref().map(|params| &params["context"]);
    context.is_none_or(|context| context["auxData"]["isDefault"] != false)
}

/// Has the new document of a frame go on, when it replaced one that was
/// paused in the same process: Chrome leaves that process stopped without a
/// pause (`Debugger.resume` is refused), so the document stays blank (#388,
/// Chrome 158 and 159). A pause of its own, resumed as it comes (its
/// `Debugger.paused` is dropped, see `process_debugger_event_in`), ends
/// that; pauses are not skipped until then, when they are the tab's again.
/// Not waited for: Chrome never answers when the page replaces the document
/// once more meanwhile, and the next one is then freed in its turn.
pub(crate) async fn unfreeze(frame: &CdpTarget, state: &Arc<Mutex<DebuggerState>>) {
    let telling = Arc::clone(&state.lock().await.telling_pauses);
    let _turn = telling.lock().await;
    frame.queue_raw_command("Debugger.setSkipAllPauses", json!({ "skip": false }));
    let expression = format!("(function {UNFREEZE}() {{ debugger; }})()");
    frame.queue_raw_command("Runtime.evaluate", json!({ "expression": expression }));
}

/// A breakpoint on Chrome: its id in each session it was set in, and for
/// one set by URL or hash the command that sets it, sent again to each
/// frame that attaches later.
#[derive(Clone, Debug, Default)]
pub(crate) struct ChromeBreakpoint {
    /// `(frame session, breakpoint id)`; `None` for the tab's session.
    pub(crate) natives: Vec<(Option<String>, String)>,
    /// The `Debugger.setBreakpointByUrl` params, when set by URL or hash.
    pub(crate) by_url: Option<Value>,
    /// The script's URL as the agent gave it, relative ones included.
    pub(crate) url: Option<String>,
    /// Whether it is bound on the line asked for in a script of the page
    /// shown: one that is not goes to the first script that starts on that
    /// line ([`Self::at_start_of`]).
    pub(crate) on_line: bool,
}

impl ChromeBreakpoint {
    /// The command that sets it at the start of `script`, when Chrome does
    /// not: a script that starts on its line after its column (none is 0),
    /// as an inline one does after its `<script>` tag (#381).
    pub(crate) fn at_start_of(&self, script: &ScriptInfo) -> Option<Value> {
        let mut params = self.by_url.clone().filter(|_| !self.on_line)?;
        let named = self.url.as_deref().is_some_and(|url| {
            let loaded = std::iter::once(script.url.as_str());
            matches!(resolve_script_url(url, loaded), Ok(Some(found)) if found == script.url)
        });
        let from = params["columnNumber"].as_i64().unwrap_or(0);
        let starts = (named || params["scriptHash"] == script.hash.as_str())
            && params["lineNumber"] == script.start_line
            && from < i64::from(script.start_column);
        params["columnNumber"] = json!(script.start_column);
        starts.then_some(params)
    }

    /// A breakpoint set in the tab's session only, as `native`.
    #[cfg(test)]
    pub(crate) fn on_tab(native: impl Into<String>) -> Self {
        Self {
            natives: vec![(None, native.into())],
            ..Default::default()
        }
    }
}

/// The id script `raw` of frame `number` has among its tab's scripts.
pub(crate) fn frame_script_id(number: u32, raw: &str) -> String {
    format!("{number}.{raw}")
}

/// The frame number (`None`: the tab's script) and Chrome's id of `id`.
pub(crate) fn split_script_id(id: &str) -> (Option<u32>, &str) {
    match id.split_once('.') {
        Some((number, raw)) => match number.parse() {
            Ok(number) => (Some(number), raw),
            Err(_) => (None, id),
        },
        None => (None, id),
    }
}

/// `event` of frame `number` with its call frames' script ids as its tab
/// names them ([`frame_script_id`]).
pub(crate) fn in_frame(mut event: WsResponse, number: u32) -> WsResponse {
    let frames = event
        .params
        .as_mut()
        .and_then(|p| p.get_mut("callFrames"))
        .and_then(Value::as_array_mut);
    for frame in frames.into_iter().flatten() {
        let script = frame.pointer_mut("/location/scriptId");
        if let Some(id) = script.as_ref().and_then(|id| id.as_str()) {
            let named = frame_script_id(number, id);
            if let Some(script) = script {
                *script = json!(named);
            }
        }
    }
    event
}

/// A stream of a tab's events.
pub(crate) trait Events: Stream<Item = CdpResult<WsResponse>> + Unpin + Send {}

impl<S: Stream<Item = CdpResult<WsResponse>> + Unpin + Send> Events for S {}

/// The `Debugger` events of the tab of `target`, and the pauses and
/// resumes of its debugged frames (`frames`, from [`FrameEvents`]).
pub(crate) fn debugger_events(
    target: &CdpTarget,
    frames: broadcast::Receiver<WsResponse>,
) -> impl Events + use<> {
    let frames = BroadcastStream::new(frames).filter_map(|event| event.ok().map(Ok));
    target.on_domain("Debugger").merge(frames)
}

/// A tab about to go on from its pause.
pub(crate) struct Going<E> {
    /// Where that is: its page, or a frame.
    pub(crate) thread: CdpTarget,
    /// The session of that frame; `None` for the page.
    pub(crate) frame: Option<String>,
    /// How many pauses its state had recorded (`DebuggerState::pauses_recorded`).
    pub(crate) recorded: u64,
    /// Its `Debugger` events from then on (see [`debugger_events`]), subscribed
    /// before a command that ends the pause: the next one can come before the reply.
    pub(crate) events: E,
}

/// What the tab of `target` is before it goes on, and which thread does: the agent
/// `steps` it, or none from then on.
pub(crate) async fn going_on(
    target: &CdpTarget,
    state: &Arc<Mutex<DebuggerState>>,
    steps: bool,
) -> Going<impl Events + use<>> {
    let mut state = state.lock().await;
    state.stepping = match steps {
        true => Stepping::Thread(state.paused_frame.clone()),
        false => Stepping::No,
    };
    Going {
        thread: state.paused_target(target),
        frame: state.paused_frame.clone(),
        recorded: state.pauses_recorded,
        events: debugger_events(target, state.frame_events.subscribe()),
    }
}

/// The thread of a tab that the agent steps.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum Stepping {
    #[default]
    No,
    /// That of its page (`None`), or of its frame of that session.
    Thread(Option<String>),
}

impl Stepping {
    /// Whether it steps one.
    pub(crate) fn is_on(&self) -> bool {
        *self != Self::No
    }

    /// Whether it steps that of `frame` (`None`: the page).
    pub(crate) fn is_of(&self, frame: Option<&str>) -> bool {
        matches!(self, Self::Thread(of) if of.as_deref() == frame)
    }
}

/// A pause of a thread of the tab, its page or a frame, while the tools act on that of
/// another: what `DebuggerState` keeps of the one that they act on.
pub(crate) struct EarlierPause {
    /// The session of its frame; `None` for the page.
    frame: Option<String>,
    call_frame_id: String,
    number: u64,
    at: Option<PauseLocation>,
    stack: Option<CallStack>,
    frames: Vec<PausedFrame>,
}

impl DebuggerState {
    /// Registers the frame of `target_id`, attached as `tab`.
    pub(crate) fn register_frame(&mut self, target_id: &str, tab: Tab) -> DebuggedFrame {
        self.frame_count += 1;
        let frame = DebuggedFrame {
            number: self.frame_count,
            target_id: target_id.to_string(),
            tab,
            page: Arc::default(),
            stopped: Stopped::No,
        };
        let session = frame.tab.session_id().to_string();
        self.frames.insert(session, frame.clone());
        frame
    }

    /// Forgets the frame of `target_id` (detached): its scripts, its
    /// breakpoint ids, a pause in it, and what it is owed. Gives what it was known by.
    pub(crate) fn forget_frame_target(&mut self, target_id: &str) -> Vec<DebuggedFrame> {
        let mut gone = self.debugged_frames();
        gone.retain(|frame| frame.target_id == target_id);
        for frame in &gone {
            let (session, number) = (frame.tab.session_id().to_string(), frame.number);
            self.frames.remove(&session);
            self.scripts
                .retain(|id, _| split_script_id(id).0 != Some(number));
            self.scripts_left_out.remove(&Some(number));
            for (_, breakpoint) in self.breakpoints.iter_mut() {
                breakpoint
                    .natives
                    .retain(|(in_session, _)| in_session.as_deref() != Some(&session));
            }
            self.end_pause(Some(&session));
            self.end_step(Some(&session));
            self.owes.forget(Some(&session));
        }
        gone
    }

    /// Notes what `event` of the frame attached as `session` says of its
    /// thread. Returns whether the frame is left frozen, to [`unfreeze`]:
    /// the document it was stopped in was replaced, and the new one has its
    /// context.
    pub(crate) fn froze(&mut self, session: &str, event: &WsResponse) -> bool {
        let Some(frame) = self.frames.get_mut(session) else {
            return false;
        };
        let (stopped, frozen) = match (event.method.as_deref(), frame.stopped) {
            (Some("Debugger.paused"), _) => (Stopped::Yes, false),
            (Some("Debugger.resumed"), _) => (Stopped::No, false),
            (Some("Runtime.executionContextsCleared"), Stopped::Yes) => {
                (Stopped::WithoutItsDocument, false)
            }
            (Some("Runtime.executionContextCreated"), Stopped::WithoutItsDocument)
                if of_the_page(event) =>
            {
                (Stopped::Yes, true)
            }
            (_, stopped) => (stopped, false),
        };
        frame.stopped = stopped;
        frozen
    }

    /// The number of the frame attached as `session`, if it is debugged.
    pub(crate) fn frame_number(&self, session: &str) -> Option<u32> {
        self.frames.get(session).map(|frame| frame.number)
    }

    /// The debugged frames.
    pub(crate) fn debugged_frames(&self) -> Vec<DebuggedFrame> {
        self.frames.values().cloned().collect()
    }

    /// Where commands about script `id` go, with Chrome's id there: the
    /// tab's `target`, or its frame; `None` when that frame is gone.
    pub(crate) fn script_target(
        &self,
        id: &str,
        target: &CdpTarget,
    ) -> Option<(CdpTarget, String)> {
        match split_script_id(id) {
            (None, raw) => Some((target.clone(), raw.to_string())),
            (Some(number), raw) => self
                .frames
                .values()
                .find(|frame| frame.number == number)
                .map(|frame| (frame.target(), raw.to_string())),
        }
    }

    /// Where the kept pause is: the tab's `target`, or the frame paused.
    pub(crate) fn paused_target(&self, target: &CdpTarget) -> CdpTarget {
        self.thread_of(self.paused_frame.as_deref(), target)
    }

    /// Where the thread of `frame` is: the tab's `target` for the page (`None`).
    fn thread_of(&self, frame: Option<&str>, target: &CdpTarget) -> CdpTarget {
        frame
            .and_then(|session| self.frames.get(session))
            .map_or_else(|| target.clone(), DebuggedFrame::target)
    }

    /// Each thread of the tab that is paused, the last one first, with the number of its
    /// pause and where it is (its script named from the tab's parsed scripts).
    pub(crate) fn paused_threads(&self, target: &CdpTarget) -> Vec<(CdpTarget, u64, Paused)> {
        let kept = self.paused_call_frame_id.as_ref();
        let kept = kept.map(|_| (&self.paused_frame, self.pause_number, &self.paused_at));
        let earlier = self.earlier_pauses.iter().rev();
        let all = kept
            .into_iter()
            .chain(earlier.map(|it| (&it.frame, it.number, &it.at)));
        let named = |(frame, number, at): (&Option<String>, u64, &Option<PauseLocation>)| {
            let at = at.clone().map(|at| with_script_url(at, self));
            (self.thread_of(frame.as_deref(), target), number, Paused(at))
        };
        all.map(named).collect()
    }

    /// Where a thread other than that of `frame` is paused, as [`Self::paused_threads`]
    /// says it: the last one, if several.
    pub(crate) fn paused_beside(&self, frame: Option<&str>) -> Option<PauseLocation> {
        let at = match self.paused_frame.as_deref() == frame {
            true => self.earlier_pauses.last()?.at.clone(),
            false => self.paused_at.clone(),
        };
        at.map(|at| with_script_url(at, self))
    }

    /// The number of the pause that the thread of `frame` is in, if it is paused.
    pub(crate) fn number_of_pause(&self, frame: Option<&str>) -> Option<u64> {
        if self.paused_call_frame_id.is_some() && self.paused_frame.as_deref() == frame {
            return Some(self.pause_number);
        }
        let mut earlier = self.earlier_pauses.iter();
        let its_own = earlier.find(|pause| pause.frame.as_deref() == frame);
        its_own.map(|pause| pause.number)
    }

    /// Takes the kept pause, if any.
    fn take_pause(&mut self) -> Option<EarlierPause> {
        Some(EarlierPause {
            call_frame_id: self.paused_call_frame_id.take()?,
            frame: self.paused_frame.take(),
            number: self.pause_number,
            at: self.paused_at.take(),
            stack: self.paused_stack.take(),
            frames: std::mem::take(&mut self.paused_frames),
        })
    }

    /// Makes `pause` the kept one.
    fn keep_pause(&mut self, pause: EarlierPause) {
        self.paused_call_frame_id = Some(pause.call_frame_id);
        self.paused_frame = pause.frame;
        self.pause_number = pause.number;
        self.paused_at = pause.at;
        self.paused_stack = pause.stack;
        self.paused_frames = pause.frames;
    }

    /// Makes room for the pause that the thread of `frame` (`None`: the page) is in now: the
    /// kept one, of another thread, waits for it to end.
    pub(crate) fn set_aside(&mut self, frame: Option<&str>) {
        let others = |pause: &EarlierPause| pause.frame.as_deref() != frame;
        self.earlier_pauses.retain(others);
        let kept = self.take_pause().filter(others);
        self.earlier_pauses.extend(kept);
    }

    /// Ends the pause of the thread of `frame` (`None`: the page), which runs on or is gone.
    /// The last of those of the others is kept then.
    pub(crate) fn end_pause(&mut self, frame: Option<&str>) {
        let others = |pause: &EarlierPause| pause.frame.as_deref() != frame;
        self.earlier_pauses.retain(others);
        if self.paused_frame.as_deref() == frame {
            self.clear_pause();
            if let Some(last) = self.earlier_pauses.pop() {
                self.keep_pause(last);
            }
        }
    }

    /// Keeps the pause of the thread of `frame`, if it is in one, before those of the others.
    pub(crate) fn act_on(&mut self, frame: Option<&str>) {
        let mut earlier = self.earlier_pauses.iter();
        if let Some(at) = earlier.position(|pause| pause.frame.as_deref() == frame) {
            let its_own = self.earlier_pauses.remove(at);
            let kept = self.take_pause();
            self.earlier_pauses.extend(kept);
            self.keep_pause(its_own);
        }
    }

    /// Ends the steps in the thread of `frame` (`None`: the page), whose document or frame is
    /// gone: a pause that comes there is no step's.
    pub(crate) fn end_step(&mut self, frame: Option<&str>) {
        if self.stepping.is_of(frame) {
            self.stepping = Stepping::No;
        }
    }

    /// Ends the pause that `going` was to go on from, as Chrome says that it is not paused.
    /// Whether the tab is paused still, in another of its threads or since.
    pub(crate) fn runs_already<E>(&mut self, going: &Going<E>) -> bool {
        let frame = going.frame.as_deref();
        if self.number_of_pause(frame) <= Some(going.recorded) {
            self.end_pause(frame);
        }
        self.end_step(frame);
        self.paused_call_frame_id.is_some()
    }
}

/// Readies the debugger of frame `frame` (already registered in `state`)
/// before it runs: it pauses as its tab does (see `pause_settings`), and
/// the breakpoints by URL are set there too.
pub(crate) async fn prepare_frame(frame: &Tab, state: &Arc<Mutex<DebuggerState>>) {
    let (settings, by_url) = {
        let mut state = state.lock().await;
        let settings = super::pause_settings(&state, Some(frame.session_id()));
        let by_url: Vec<(String, Value)> = state
            .breakpoints
            .iter_mut()
            .filter_map(|(id, breakpoint)| Some((id.clone(), breakpoint.by_url.clone()?)))
            .collect();
        (settings, by_url)
    };
    super::pass_over_snippets(&CdpTarget::tab(frame.clone())).await;
    for (method, params) in settings {
        let _ = frame.send_raw_command(method, params).await;
    }
    for (id, params) in by_url {
        let Some(native) = set_by_url(frame, params).await else {
            continue;
        };
        let session = frame.session_id().to_string();
        if let Some(breakpoint) = state.lock().await.breakpoints.get_mut(&id) {
            breakpoint.natives.push((Some(session), native));
        }
    }
}

/// `Debugger.setBreakpointByUrl` with `params` in `session`: the
/// breakpoint id, if it set one.
async fn set_by_url(session: &Tab, params: Value) -> Option<String> {
    let reply = session
        .send_raw_command("Debugger.setBreakpointByUrl", params)
        .await
        .ok()?;
    breakpoint_id(&reply.result.unwrap_or_default())
}

/// The `breakpointId` of a breakpoint command's reply.
pub(crate) fn breakpoint_id(reply: &Value) -> Option<String> {
    reply["breakpointId"]
        .as_str()
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}

/// Removes `breakpoint` from the frames it was set in (best effort: a
/// frame may be gone); the tab's id, if it has one, is left to the caller.
pub(crate) async fn remove_from_frames(breakpoint: &ChromeBreakpoint, frames: &[DebuggedFrame]) {
    for (session, native) in &breakpoint.natives {
        let frame = session
            .as_ref()
            .and_then(|session| frames.iter().find(|f| f.tab.session_id() == session));
        if let Some(frame) = frame {
            let params = json!({ "breakpointId": native });
            let _ = frame
                .tab
                .send_raw_command("Debugger.removeBreakpoint", params)
                .await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ISSUE-36: frame script ids carry the frame's number; the page's
    /// stay as Chrome sends them.
    #[test]
    fn frame_script_ids_round_trip() {
        assert_eq!(frame_script_id(2, "17"), "2.17");
        assert_eq!(split_script_id("2.17"), (Some(2), "17"));
        assert_eq!(split_script_id("17"), (None, "17"));
        assert_eq!(split_script_id("x.17"), (None, "x.17"));
    }

    /// ISSUE-36: a frame's pause names its scripts as the tab does.
    #[test]
    fn frame_events_use_the_tab_script_ids() {
        let frame = json!({"callFrameId": "c", "location": {"scriptId": "4", "lineNumber": 1}});
        let event = WsResponse {
            method: Some("Debugger.paused".into()),
            params: Some(json!({"callFrames": [frame.clone(), frame]})),
            ..Default::default()
        };
        let named = in_frame(event, 3);
        let params = named.params.unwrap();
        assert_eq!(params["callFrames"][0]["location"]["scriptId"], "3.4");
        assert_eq!(params["callFrames"][1]["location"]["scriptId"], "3.4");
    }

    use crate::handler::cdp_domains::debugger::{
        process_debugger_event_in, start_debugger_listener_in,
    };
    use crate::handler::cdp_domains::event_pump::ListenerHandles;
    use crate::handler::cdp_domains::tests::{
        call, make_event, mock_handler, register_tab_on, reply_text, spawn_recording_mock,
    };
    use cdp_browser_lite::BrowserClient;
    use cdp_browser_lite::test_support::mock_devtools::MockDevTools;

    /// A handler on the mock whose tab debugs one frame of another origin
    /// (target `T-frame`, number 1); the frame's session id.
    async fn handler_with_frame() -> (&'static MockDevTools, crate::handler::McpHandler, String) {
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let address = format!("127.0.0.1:{}", mock.http_port);
        let browser = BrowserClient::connect(&address, std::time::Duration::from_secs(2));
        let browser = browser.await.unwrap();
        let session = handler.session(None).await.unwrap();
        let state = session.debugger_state(None).unwrap();
        let (number, session) = debug_frame(&browser, "T-frame", &state).await;
        assert_eq!(number, 1);
        (mock, handler, session)
    }

    /// Has the tab of `state` debug its frame `target`: the number and the session id of it.
    async fn debug_frame(
        browser: &BrowserClient,
        target: &str,
        state: &Arc<Mutex<DebuggerState>>,
    ) -> (u32, String) {
        let frame = browser.attach(target).await.unwrap();
        let session = frame.session_id().to_string();
        let frame = state.lock().await.register_frame(target, frame);
        (frame.number, session)
    }

    /// The session ids the mock received `method` on.
    fn sessions_of(mock: &MockDevTools, method: &str) -> Vec<Option<String>> {
        mock.commands_named(method)
            .into_iter()
            .map(|c| c.session_id)
            .collect()
    }

    /// ISSUE-36: a frame's scripts and pause are recorded under its
    /// number, the pause is announced to waiting calls, and only the
    /// frame's resume ends it; a frame no longer debugged is ignored.
    #[tokio::test]
    async fn frame_events_feed_the_tab_state() {
        // Given a tab debugging frame 1, with a breakpoint (pauses kept)
        let (_mock, handler, frame) = handler_with_frame().await;
        let state = handler
            .session(None)
            .await
            .unwrap()
            .debugger_state(None)
            .unwrap();
        state
            .lock()
            .await
            .breakpoints
            .add(ChromeBreakpoint::on_tab("b"));
        let mut announced = state.lock().await.frame_events.subscribe();
        // When the frame parses script 7 and pauses in it
        let parsed = json!({"scriptId": "7", "hash": "h", "url": "http://b/inner.js"});
        process_debugger_event_in(
            &make_event("Debugger.scriptParsed", parsed),
            &state,
            Some(&frame),
        )
        .await;
        let call_frame =
            json!({"callFrameId": "c1", "url": "", "location": {"scriptId": "7", "lineNumber": 1}});
        let paused = make_event("Debugger.paused", json!({"callFrames": [call_frame]}));
        process_debugger_event_in(&paused, &state, Some(&frame)).await;
        // Then the script and the pause carry the frame's number
        {
            let state = state.lock().await;
            assert_eq!(state.scripts["1.7"].url, "http://b/inner.js");
            assert_eq!(state.paused_frame.as_deref(), Some(frame.as_str()));
            assert_eq!(
                state.paused_at.as_ref().unwrap().script_id.as_deref(),
                Some("1.7")
            );
        }
        let event = announced.try_recv().unwrap();
        assert_eq!(
            event.params.unwrap()["callFrames"][0]["location"]["scriptId"],
            "1.7"
        );
        // And the tab resuming does not end it; the frame resuming does
        let resumed = make_event("Debugger.resumed", json!({}));
        process_debugger_event_in(&resumed, &state, None).await;
        assert!(state.lock().await.paused_call_frame_id.is_some());
        process_debugger_event_in(&resumed, &state, Some(&frame)).await;
        assert!(state.lock().await.paused_call_frame_id.is_none());
    }

    /// ISSUE-83: a frame's document going (its contexts cleared) forgets a
    /// pause of that frame only; the tab's going forgets any pause.
    #[tokio::test]
    async fn cleared_contexts_forget_their_own_pause() {
        let (_mock, handler, frame) = handler_with_frame().await;
        let state = handler
            .session(None)
            .await
            .unwrap()
            .debugger_state(None)
            .unwrap();
        // (with a breakpoint, so pauses are kept)
        let breakpoint = ChromeBreakpoint::on_tab("b");
        state.lock().await.breakpoints.add(breakpoint);
        let call_frame =
            json!({"callFrameId": "c1", "url": "", "location": {"scriptId": "7", "lineNumber": 1}});
        let paused = make_event("Debugger.paused", json!({"callFrames": [call_frame]}));
        let cleared = make_event("Runtime.executionContextsCleared", json!({}));
        let resumed = make_event("Debugger.resumed", json!({}));
        let is_paused = async || state.lock().await.paused_call_frame_id.is_some();
        // Given the tab paused, when the frame's contexts are cleared
        process_debugger_event_in(&paused, &state, None).await;
        process_debugger_event_in(&cleared, &state, Some(&frame)).await;
        // Then the tab's pause is kept
        assert!(is_paused().await);
        process_debugger_event_in(&resumed, &state, None).await;
        // Given the frame paused, when its contexts are cleared
        process_debugger_event_in(&paused, &state, Some(&frame)).await;
        process_debugger_event_in(&cleared, &state, Some(&frame)).await;
        // Then its pause is forgotten
        assert!(!is_paused().await);
        // Given the frame paused, when the tab's contexts are cleared
        process_debugger_event_in(&paused, &state, Some(&frame)).await;
        process_debugger_event_in(&cleared, &state, None).await;
        // Then its pause is forgotten too (the frame went with the page)
        assert!(!is_paused().await);
        assert!(state.lock().await.paused_frame.is_none());
    }

    /// A `Debugger.paused` at `line` of script 7, in the call frame `c<line>`.
    fn pause_at(line: u32) -> Value {
        let frame = json!({"callFrameId": format!("c{line}"), "url": "",
            "location": {"scriptId": "7", "lineNumber": line}});
        json!({"reason": "other", "callFrames": [frame]})
    }

    /// The line of the kept pause, and the session of its frame, once all that the state
    /// has of it agrees.
    fn kept(state: &DebuggerState) -> Option<(u32, Option<String>)> {
        let line = state.paused_at.as_ref()?.line;
        let id = format!("c{line}");
        assert_eq!(state.paused_call_frame_id.as_ref(), Some(&id));
        assert_eq!(state.paused_frames[0].id, id);
        let stack = state.paused_stack.as_ref().unwrap();
        assert_eq!(stack.frames[0].location.line, line);
        Some((line, state.paused_frame.clone()))
    }

    const PAUSED: &str = "Debugger.paused";
    const RESUMED: &str = "Debugger.resumed";
    const CLEARED: &str = "Runtime.executionContextsCleared";

    /// The debugger of a tab with a breakpoint and two frames of another origin. Its threads
    /// are the page (0) and each of these (1, 2).
    struct Threads {
        state: Arc<Mutex<DebuggerState>>,
        sessions: [Option<String>; 3],
    }

    impl Threads {
        async fn start() -> Self {
            let mock = spawn_recording_mock().await;
            let address = format!("127.0.0.1:{}", mock.http_port);
            let browser = BrowserClient::connect(&address, std::time::Duration::from_secs(2));
            let browser = browser.await.unwrap();
            let state = Arc::<Mutex<DebuggerState>>::default();
            let breakpoint = ChromeBreakpoint::on_tab("b");
            state.lock().await.breakpoints.add(breakpoint);
            let first = debug_frame(&browser, "T-1", &state).await.1;
            let second = debug_frame(&browser, "T-2", &state).await.1;
            let sessions = [None, Some(first), Some(second)];
            Self { state, sessions }
        }

        /// Has each of `threads` pause, one after the other: the n-th one at the line n.
        async fn paused(threads: &[usize]) -> Self {
            let tab = Self::start().await;
            for (line, thread) in (1..).zip(threads) {
                tab.tell(PAUSED, pause_at(line), *thread).await;
            }
            tab
        }

        async fn tell(&self, method: &str, params: Value, thread: usize) {
            let (event, of) = (make_event(method, params), self.sessions[thread].as_deref());
            process_debugger_event_in(&event, &self.state, of).await;
        }

        /// Where the tab is paused, as the tools act on it, and the thread.
        async fn acts_on(&self) -> Option<(u32, usize)> {
            let state = self.state.lock().await;
            let (line, session) = kept(&state)?;
            // The pauses are numbered in their order, as the lines are.
            assert_eq!(state.pause_number, u64::from(line));
            let thread = self.sessions.iter().position(|of| *of == session);
            Some((line, thread.unwrap()))
        }

        /// The line where each thread is paused, if it is.
        async fn lines(&self) -> [Option<u64>; 3] {
            let state = self.state.lock().await;
            let of = |thread: usize| state.number_of_pause(self.sessions[thread].as_deref());
            [of(0), of(1), of(2)]
        }
    }

    /// #463: the page and its frames pause each by itself. The tools act on the last one that
    /// did, and on the other once that one runs on, or its document or the frame is gone: a
    /// tab kept one pause alone, so nothing had the other run again.
    #[tokio::test]
    async fn each_thread_keeps_its_pause() {
        let detached = "detached";
        // (the two threads that pause in turn, what ends the pause of which, the one that
        // is left paused, and whether the agent still steps, which it did in the last)
        let cases = [
            ([0, 1], (RESUMED, 1), Some(0), true),
            ([0, 1], (RESUMED, 0), Some(1), true),
            ([1, 0], (RESUMED, 0), Some(1), true),
            ([1, 0], (RESUMED, 1), Some(0), true),
            ([1, 2], (RESUMED, 2), Some(1), true),
            ([0, 1], (CLEARED, 1), Some(0), false),
            ([1, 0], (CLEARED, 1), Some(0), true),
            ([1, 2], (CLEARED, 2), Some(1), false),
            ([1, 2], (CLEARED, 1), Some(2), true),
            ([0, 1], (detached, 1), Some(0), false),
            ([1, 0], (detached, 1), Some(0), true),
            // Its frames go with the page
            ([0, 1], (CLEARED, 0), None, false),
            ([1, 0], (CLEARED, 0), None, false),
            ([1, 2], (CLEARED, 0), None, false),
        ];
        for case in cases {
            // Given a tab with two threads paused
            let (threads, (ends, of), left, steps) = case;
            let tab = Threads::paused(&threads).await;
            tab.state.lock().await.stepping = Stepping::Thread(tab.sessions[threads[1]].clone());
            assert_eq!(tab.acts_on().await, Some((2, threads[1])), "{case:?}");
            // When one of the two pauses ends
            match ends {
                "detached" => drop(tab.state.lock().await.forget_frame_target("T-1")),
                _ => tab.tell(ends, json!({}), of).await,
            }
            // Then the tools act on the other, and on none once that one runs too
            let line = |thread| if thread == threads[0] { 1 } else { 2 };
            let paused = left.map(|left| (line(left), left));
            assert_eq!(tab.acts_on().await, paused, "{case:?}");
            let stepping = tab.state.lock().await.stepping.is_on();
            assert_eq!(stepping, steps, "{case:?}");
            tab.tell(RESUMED, json!({}), left.unwrap_or(0)).await;
            assert_eq!(tab.acts_on().await, None, "{case:?}");
            assert_eq!(tab.lines().await, [None; 3], "{case:?}");
        }
    }

    /// #463: with several threads paused, the tools act on each in its turn, the last one
    /// first, and another is named beside each. One that is stepped goes before the rest, and
    /// one that pauses again, with no word that it ran, has that pause alone.
    #[tokio::test]
    async fn paused_threads_have_their_turn() {
        // Given a tab whose threads are all paused
        let all = async || Threads::paused(&[0, 1, 2]).await;
        let tab = all().await;
        assert_eq!(tab.lines().await, [Some(1), Some(2), Some(3)]);
        let beside = async |thread: usize| {
            let state = tab.state.lock().await;
            let at = state.paused_beside(tab.sessions[thread].as_deref());
            at.map(|at| at.line)
        };
        assert_eq!((beside(2).await, beside(1).await), (Some(2), Some(3)));
        // When each runs on, Then the one before it is next
        tab.tell(RESUMED, json!({}), 2).await;
        assert_eq!(tab.acts_on().await, Some((2, 1)));
        tab.tell(RESUMED, json!({}), 1).await;
        assert_eq!(tab.acts_on().await, Some((1, 0)));
        assert_eq!((beside(1).await, beside(0).await), (Some(1), None));
        // When the first is stepped, Then the others come after it
        let tab = all().await;
        tab.state.lock().await.act_on(None);
        assert_eq!(tab.acts_on().await, Some((1, 0)));
        assert_eq!(tab.lines().await, [Some(1), Some(2), Some(3)]);
        tab.tell(RESUMED, json!({}), 0).await;
        assert_eq!(tab.acts_on().await, Some((3, 2)));
        // When one pauses once more
        for (threads, left) in [
            (vec![0, 1, 0], [Some(3), Some(2), None]),
            (vec![0, 0], [Some(2), None, None]),
        ] {
            let tab = Threads::paused(&threads).await;
            assert_eq!(tab.lines().await, left);
            let paused = left.iter().flatten().count();
            assert_eq!(tab.state.lock().await.earlier_pauses.len() + 1, paused);
            tab.tell(RESUMED, json!({}), 0).await;
            let paused = left[1].map(|_| (2, 1));
            assert_eq!(tab.acts_on().await, paused, "{threads:?}");
        }
    }

    /// A tab with a breakpoint and a frame of another origin, both listened to over its
    /// connection, as the browser's events come in one order. Its page is paused at the line 1.
    struct PausedTab {
        mock: &'static MockDevTools,
        handler: crate::handler::McpHandler,
        state: Arc<Mutex<DebuggerState>>,
        /// The sessions of its page and of the frame.
        page: String,
        frame: String,
        _listening: ListenerHandles,
    }

    impl PausedTab {
        async fn start() -> Self {
            let mock = spawn_recording_mock().await;
            let handler = mock_handler(mock.http_port);
            let session = handler.session(None).await.unwrap();
            register_tab_on(&session, mock.http_port).await;
            let target = session.target(None).await.unwrap();
            let state = session.debugger_state(None).unwrap();
            let breakpoint = ChromeBreakpoint::on_tab("b");
            state.lock().await.breakpoints.add(breakpoint);
            let page = target.page_tab().unwrap();
            let browser = BrowserClient::from_client(page.client().clone());
            let (_, frame) = debug_frame(&browser, "T-frame", &state).await;
            let inner = CdpTarget::tab(state.lock().await.frames[&frame].tab.clone());
            let mut listening = ListenerHandles::default();
            for (target, of) in [(&target, None), (&inner, Some(frame.clone()))] {
                listening.push(start_debugger_listener_in(target, state.clone(), of));
            }
            let page = page.session_id().to_string();
            let tab = Self {
                mock,
                handler,
                state,
                page,
                frame,
                _listening: listening,
            };
            tab.pauses(1, &tab.page).await;
            tab
        }

        /// Has the thread of `session` pause at `line`, until the tools act on that.
        async fn pauses(&self, line: u32, session: &str) {
            self.mock.emit(PAUSED, pause_at(line), Some(session));
            self.acts_on(line).await;
        }

        /// Waits until the pause that the tools act on is at `line`.
        async fn acts_on(&self, line: u32) {
            let at = async || kept(&*self.state.lock().await).map(|(line, _)| line);
            eventually(async || at().await == Some(line)).await;
        }

        /// What it is before a command has it go on.
        async fn going_on(&self) -> Going<impl Events + use<>> {
            let session = self.handler.session(None).await.unwrap();
            let target = session.target(None).await.unwrap();
            going_on(&target, &self.state, false).await
        }
    }

    /// The line that the reply of `tool` says the tab is paused at, if it is, and whether
    /// that is in another thread.
    async fn halted_at(handler: &crate::handler::McpHandler, tool: &str) -> Option<(u64, bool)> {
        use crate::handler::cdp_domains::debugger::{resume::ResumeTool, step_over::StepOverTool};
        let params = call(tool, json!({}));
        let reply = match tool {
            "resume" => ResumeTool::handle(params, handler).await,
            _ => StepOverTool::handle(params, handler).await,
        };
        let text = reply_text(&reply.unwrap());
        let told: Value = serde_json::from_str(&text[text.find('{').unwrap()..]).unwrap();
        assert_eq!(told["paused"] == true, told["location"].is_object());
        let beside = text.contains("Another thread of the tab");
        told["location"]["line_number"]
            .as_u64()
            .map(|line| (line, beside))
    }

    /// The line of [`halted_at`].
    async fn stopped_at(handler: &crate::handler::McpHandler, tool: &str) -> Option<u64> {
        halted_at(handler, tool).await.map(|(line, _)| line)
    }

    /// #463: a step is over as its own thread stops, though another one pauses before, and
    /// the next one is in that thread too. The reply says where the other is paused when its
    /// own does not stop, and so does that of `resume`.
    #[tokio::test]
    async fn a_step_stays_in_its_thread() {
        for stops in [Some(3), None] {
            // Given a tab whose page is paused, and a frame that pauses as that is stepped
            let tab = PausedTab::start().await;
            let (mock, handler) = (tab.mock, &tab.handler);
            let (page, frame) = (tab.page.clone(), tab.frame.clone());
            mock.respond_with("Debugger.stepOver", move |_| {
                mock.emit(RESUMED, json!({}), Some(&page));
                let first = mock.commands_named("Debugger.stepOver").len() == 1;
                let beside = first.then_some((9, &frame));
                let pauses = beside.into_iter().chain(stops.map(|line| (line, &page)));
                pauses.for_each(|(line, of)| mock.emit(PAUSED, pause_at(line), Some(of)));
                json!({})
            });
            // When it is stepped, Then it is where the page stops, or else the frame
            let told = halted_at(handler, "step_over").await;
            let wanted = stops.map_or((9, true), |line| (line.into(), false));
            assert_eq!(told, Some(wanted));
            resumes(mock);
            if stops.is_some() {
                // And so the next step is the page's, until it runs again
                assert_eq!(stopped_at(handler, "step_over").await, Some(3));
                let stepped = sessions_of(mock, "Debugger.stepOver");
                assert_eq!(stepped, [Some(tab.page.clone()), Some(tab.page.clone())]);
                assert_eq!(halted_at(handler, "resume").await, Some((9, true)));
            }
            assert_eq!(stopped_at(handler, "resume").await, None);
            let resumed = sessions_of(mock, "Debugger.resume");
            assert_eq!(resumed.last(), Some(&Some(tab.frame.clone())));
        }
    }

    /// #463: a step answers once the tab has the pause of its own thread, where the tools act
    /// then, though another one paused since, or before the tab had that.
    #[tokio::test]
    async fn a_step_is_over_in_its_own_thread() {
        const LIMIT: std::time::Duration = std::time::Duration::from_secs(2);
        // Given a tab whose page stops as it is stepped, and then its frame does
        let tab = PausedTab::start().await;
        let mut going = tab.going_on().await;
        tab.mock.emit(RESUMED, json!({}), Some(&tab.page));
        tab.mock.emit(PAUSED, pause_at(2), Some(&tab.page));
        tab.pauses(3, &tab.frame).await;
        // When the step is over, Then the tools act on the page
        let stopped = going.stopped_again(LIMIT, &tab.state).await;
        assert_eq!(stopped.map(|at| at.line), Some(2));
        assert_eq!(kept(&*tab.state.lock().await), Some((2, None)));

        // Given one whose page stops, which the tab reads only once it has that of the frame
        let (_mock, handler, frame) = handler_with_frame().await;
        let session = handler.session(None).await.unwrap();
        let state = session.debugger_state(None).unwrap();
        let breakpoint = ChromeBreakpoint::on_tab("b");
        state.lock().await.breakpoints.add(breakpoint);
        let paused = |line| make_event(PAUSED, pause_at(line));
        process_debugger_event_in(&paused(1), &state, None).await;
        let mut going = Going {
            thread: session.target(None).await.unwrap(),
            frame: None,
            recorded: 1,
            events: tokio_stream::iter([Ok(paused(3))]),
        };
        process_debugger_event_in(&paused(2), &state, Some(&frame)).await;
        let later = state.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            process_debugger_event_in(&make_event(RESUMED, json!({})), &later, None).await;
            process_debugger_event_in(&paused(3), &later, None).await;
        });
        // When the step is over, Then the tab has that pause
        let stopped = going.stopped_again(LIMIT, &state).await;
        assert_eq!(stopped.map(|at| at.line), Some(3));
        assert_eq!(kept(&*state.lock().await), Some((3, None)));
    }

    /// Found with #463 (Chrome): a step in a tab with nothing left to pause at has its own
    /// thread alone pause. Told to all of them, a `debugger;` of the page's stopped it as its
    /// frame was to be stepped, and the step was the page's.
    #[tokio::test]
    async fn a_step_lets_its_own_thread_pause_alone() {
        for frame_last in [true, false] {
            // Given a tab whose page and frame are paused, and its last breakpoint removed
            let tab = PausedTab::start().await;
            let mock = tab.mock;
            tab.pauses(2, &tab.frame).await;
            if !frame_last {
                tab.pauses(3, &tab.page).await;
            }
            tab.state.lock().await.breakpoints = Default::default();
            let (stepped, other) = match frame_last {
                true => (&tab.frame, &tab.page),
                false => (&tab.page, &tab.frame),
            };
            mock.clear_commands();
            let of = stepped.clone();
            mock.respond_with("Debugger.stepOver", move |_| {
                mock.emit(RESUMED, json!({}), Some(&of));
                mock.emit(PAUSED, pause_at(5), Some(&of));
                json!({})
            });
            // When it is stepped
            assert_eq!(stopped_at(&tab.handler, "step_over").await, Some(5));
            // Then that thread was told to pause before, and the other one to go on without
            assert_eq!(
                sessions_of(mock, "Debugger.stepOver"),
                [Some(stepped.clone())]
            );
            let told = mock.commands_named("Debugger.setSkipAllPauses").into_iter();
            let mut told = told
                .map(|command| (command.session_id.unwrap(), command.params["skip"] == true))
                .collect::<Vec<_>>();
            told.sort();
            let mut wanted = vec![(stepped.clone(), false), (other.clone(), true)];
            wanted.sort();
            assert_eq!(told, wanted);
            // And a pause of the other one is not the tab's
            mock.emit(PAUSED, pause_at(7), Some(other));
            let resumed = async || sessions_of(mock, "Debugger.resume").len() == 1;
            eventually(resumed).await;
            assert_eq!(sessions_of(mock, "Debugger.resume"), [Some(other.clone())]);
            tab.acts_on(5).await;
            // And a frame that comes meanwhile goes on without any too
            mock.clear_commands();
            let page = tab.handler.session(None).await.unwrap();
            let page = page.target(None).await.unwrap();
            let browser = BrowserClient::from_client(page.page_tab().unwrap().client().clone());
            let comes = browser.attach("T-late").await.unwrap();
            prepare_frame(&comes, &tab.state).await;
            let told = mock.commands_named("Debugger.setSkipAllPauses");
            assert_eq!(told[0].session_id.as_deref(), Some(comes.session_id()));
            assert_eq!(told[0].params["skip"], true);
        }
    }

    /// A pause whose thread is gone is the error that Chrome gives when that is the page's,
    /// whose tab is then gone. When it is a frame's, which alone may be told that the one it
    /// was in went, nothing is paused.
    #[tokio::test]
    async fn a_pause_of_a_frame_that_is_gone_is_none() {
        use crate::handler::cdp_domains::debugger::{resume::ResumeTool, step_over::StepOverTool};
        for (in_a_frame, tool) in [
            (true, "resume"),
            (true, "step_over"),
            (false, "resume"),
            (false, "step_over"),
        ] {
            // Given a tab that is paused there alone
            let tab = PausedTab::start().await;
            let gone = match in_a_frame {
                true => {
                    tab.pauses(2, &tab.frame).await;
                    tab.mock.emit(RESUMED, json!({}), Some(&tab.page));
                    let paused = async || tab.state.lock().await.earlier_pauses.len();
                    eventually(async || paused().await == 0).await;
                    &tab.frame
                }
                false => &tab.page,
            };
            for method in ["Debugger.resume", "Debugger.stepOver"] {
                refuses(tab.mock, method, (gone.clone(), REFUSALS[1]));
            }
            // When it is to go on
            let params = call(tool, json!({}));
            let reply = match tool {
                "resume" => ResumeTool::handle(params, &tab.handler).await,
                _ => StepOverTool::handle(params, &tab.handler).await,
            };
            // Then the reply says which of the two it is
            let told = reply.map_or_else(|e| e.to_string(), |reply| reply_text(&reply));
            let wanted = match (in_a_frame, tool) {
                (false, _) => REFUSALS[1].1,
                (true, "resume") => crate::handler::debugging::NOTHING_TO_RESUME,
                (true, _) => crate::handler::debugging::NOT_PAUSED,
            };
            assert!(told.contains(wanted), "{in_a_frame} {tool}: {told}");
            let kept = kept(&*tab.state.lock().await);
            assert_eq!(kept.is_none(), in_a_frame, "{tool}");
        }
    }

    /// Has the thread of `of` pause at `line` in a while.
    async fn pauses_soon(mock: &'static MockDevTools, line: u32, of: Option<String>) {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        mock.emit(PAUSED, pause_at(line), of.as_deref());
    }

    /// Found with #463 (Chrome): two calls sent at once to go on take their turns, so both are
    /// of the thread that the first has go on: it ran for a moment, and the second went to
    /// the other one.
    #[tokio::test]
    async fn calls_to_go_on_take_their_turn() {
        for second in ["step_over", "resume"] {
            // Given a tab whose page and frame are paused, and steps that take a while
            let tab = PausedTab::start().await;
            let (mock, handler) = (tab.mock, &tab.handler);
            tab.pauses(2, &tab.frame).await;
            resumes(mock);
            mock.respond_with("Debugger.stepOver", move |_| {
                let asked = mock.commands_named("Debugger.stepOver");
                let (line, of) = (2 + asked.len(), asked.last().unwrap().session_id.clone());
                mock.emit(RESUMED, json!({}), of.as_deref());
                tokio::spawn(pauses_soon(mock, line.try_into().unwrap(), of));
                json!({})
            });
            // When two are sent at once
            let later = async {
                let stepped = async || sessions_of(mock, "Debugger.stepOver").len() == 1;
                eventually(stepped).await;
                halted_at(handler, second).await
            };
            let told = tokio::join!(halted_at(handler, "step_over"), later);
            // Then each has the frame go on, from where the one before left it
            let wanted = match second {
                "resume" => (1, true),
                _ => (4, false),
            };
            assert_eq!(told, (Some((3, false)), Some(wanted)));
            let methods = ["Debugger.stepOver", "Debugger.resume"];
            let asked = methods.map(|method| sessions_of(mock, method)).concat();
            assert_eq!(asked, [Some(tab.frame.clone()), Some(tab.frame.clone())]);
        }
    }

    /// Has the thread that is asked to resume do so.
    fn resumes(mock: &'static MockDevTools) {
        mock.respond_with("Debugger.resume", move |_| {
            let asked = mock.commands_named("Debugger.resume").pop().unwrap();
            mock.emit(RESUMED, json!({}), asked.session_id.as_deref());
            json!({})
        });
    }

    /// How Chrome refuses to have a thread go on that runs, and one that is gone.
    const REFUSALS: [(i32, &str); 2] = [
        (-32000, "Can only perform operation while paused."),
        (-32001, "Session with given id not found."),
    ];

    /// Has Chrome refuse `method` for the thread of `runs`, which is not paused, with
    /// `refusal`, and any other go on, to stop at the line 3 when that is a step.
    fn refuses(
        mock: &'static MockDevTools,
        method: &'static str,
        (runs, refusal): (String, (i32, &'static str)),
    ) {
        mock.respond_with(method, move |_| {
            let asked = mock.commands_named(method).pop().unwrap().session_id;
            if asked.as_ref() == Some(&runs) {
                let (code, message) = refusal;
                return json!({"error": {"code": code, "message": message}});
            }
            mock.emit(RESUMED, json!({}), asked.as_deref());
            if method == "Debugger.stepOver" {
                let step = json!({"reason": "step", "callFrames": pause_at(3)["callFrames"]});
                mock.emit(PAUSED, step, asked.as_deref());
            }
            json!({})
        });
    }

    /// #463: of a tab with two threads paused, what Chrome refuses for the last, as that one
    /// runs already, or its frame is gone, goes to the other. A step is the agent's there too:
    /// its pause is kept.
    #[tokio::test]
    async fn what_is_refused_for_a_thread_goes_to_the_one_before() {
        let tools = [
            ("resume", "Debugger.resume"),
            ("step_over", "Debugger.stepOver"),
        ];
        let cases = tools
            .iter()
            .flat_map(|tool| REFUSALS.map(|why| (tool, why)));
        for (&(tool, method), refusal) in cases {
            // Given a tab whose page is paused, and its frame for the server alone
            let tab = PausedTab::start().await;
            let (mock, frame) = (tab.mock, &tab.frame);
            tab.pauses(2, frame).await;
            refuses(mock, method, (frame.clone(), refusal));
            // When it is called
            let told = stopped_at(&tab.handler, tool).await;
            // Then the page goes on, and the frame is paused no more
            let stops = (tool == "step_over").then_some(3);
            assert_eq!(told, stops.map(u64::from), "{tool}");
            let asked = sessions_of(mock, method);
            let in_turn = [Some(frame.clone()), Some(tab.page.clone())];
            assert_eq!(asked, in_turn, "{tool}");
            let left = kept(&*tab.state.lock().await);
            assert_eq!(left, stops.map(|line| (line, None)), "{tool}");
        }
    }

    /// Of two calls sent at once to go on, the second is refused for a thread that the first
    /// had run: it ends that pause alone, and neither that of another thread, which is the
    /// last by then, nor one that came since.
    #[tokio::test]
    async fn a_refusal_ends_no_other_pause() {
        for since in [None, Some(3)] {
            // Given a tab whose page and frame are paused, and two calls that read that
            let tab = PausedTab::start().await;
            let (mock, frame) = (tab.mock, &tab.frame);
            tab.pauses(2, frame).await;
            let second = tab.going_on().await;
            // When the first has the frame run on, which may pause again
            mock.emit(RESUMED, json!({}), Some(frame));
            if let Some(line) = since {
                mock.emit(PAUSED, pause_at(line), Some(frame));
            }
            let last = since.unwrap_or(1);
            tab.acts_on(last).await;
            // Then the refusal of the second ends nothing, and the tab is paused still
            let mut state = tab.state.lock().await;
            assert!(state.runs_already(&second));
            assert_eq!(kept(&state), Some((last, since.map(|_| frame.clone()))));
            assert_eq!(state.earlier_pauses.len(), since.iter().count());
        }
    }

    /// ISSUE-36: a detached frame's scripts go, and its late events are
    /// ignored.
    #[tokio::test]
    async fn detached_frames_are_forgotten() {
        let (_mock, handler, frame) = handler_with_frame().await;
        let state = handler
            .session(None)
            .await
            .unwrap()
            .debugger_state(None)
            .unwrap();
        let parsed = json!({"scriptId": "7", "hash": "h", "url": "http://b/inner.js"});
        process_debugger_event_in(
            &make_event("Debugger.scriptParsed", parsed),
            &state,
            Some(&frame),
        )
        .await;
        let mut kept = state.lock().await;
        assert_eq!(kept.scripts.len(), 1);
        kept.scripts_left_out = [(None, 1), (Some(1), 2)].into();
        kept.forget_frame_target("T-frame");
        assert!(kept.scripts.is_empty());
        assert_eq!(kept.scripts_left_out, [(None, 1)].into());
        drop(kept);
        let parsed = json!({"scriptId": "8", "hash": "h", "url": "http://b/late.js"});
        process_debugger_event_in(
            &make_event("Debugger.scriptParsed", parsed),
            &state,
            Some(&frame),
        )
        .await;
        assert!(state.lock().await.scripts.is_empty());
    }

    /// ISSUE-36: a breakpoint by URL is set in the tab and the frame, says
    /// where the frame bound it when the tab did not, and is removed from
    /// both; one by a frame script's id goes to that frame with Chrome's id.
    #[tokio::test]
    async fn breakpoints_reach_the_frames() {
        use crate::handler::cdp_domains::debugger::remove_breakpoint::RemoveBreakpointTool;
        use crate::handler::cdp_domains::debugger::set_breakpoint::SetBreakpointTool;
        // Given a tab with no such script and a frame that binds it in script 7
        let (mock, handler, frame) = handler_with_frame().await;
        // (the tab is asked first, then the frame)
        let calls = std::sync::atomic::AtomicUsize::new(0);
        mock.respond_with("Debugger.setBreakpointByUrl", move |_| {
            let locations = match calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
                0 => json!([]),
                _ => json!([{"scriptId": "7", "lineNumber": 1, "columnNumber": 2}]),
            };
            json!({"breakpointId": "B", "locations": locations})
        });
        mock.respond_with(
            "Debugger.setBreakpoint",
            |_| json!({"breakpointId": "S", "actualLocation": {"scriptId": "7", "lineNumber": 3}}),
        );
        // When a breakpoint is set by URL
        let args = json!({"url": "http://b/inner.js", "line_number": 1});
        let reply = SetBreakpointTool::handle(call("set_breakpoint", args), &handler)
            .await
            .unwrap();
        // Then both sessions got it, and the reply is where the frame bound it
        let sent = sessions_of(mock, "Debugger.setBreakpointByUrl");
        assert_eq!(sent.len(), 2, "{sent:?}");
        assert_eq!(sent[1].as_deref(), Some(frame.as_str()));
        let text = reply_text(&reply);
        assert!(
            text.contains("\"resolved\": true") && text.contains("\"column_number\": 2"),
            "{text}"
        );
        // And removing it removes it from both
        let removed = call("remove_breakpoint", json!({"breakpoint_id": "bp-1"}));
        RemoveBreakpointTool::handle(removed, &handler)
            .await
            .unwrap();
        assert_eq!(sessions_of(mock, "Debugger.removeBreakpoint").len(), 2);
        // When a breakpoint is set by the frame script's id
        let args = json!({"script_id": "1.7", "line_number": 3});
        SetBreakpointTool::handle(call("set_breakpoint", args), &handler)
            .await
            .unwrap();
        // Then it went to the frame, with Chrome's id
        let by_id = mock.commands_named("Debugger.setBreakpoint");
        assert_eq!(by_id[0].session_id.as_deref(), Some(frame.as_str()));
        assert_eq!(by_id[0].params["location"]["scriptId"], "7");
    }

    /// ISSUE-36: a frame's script is read in the frame; a pause in the
    /// frame is resumed there.
    #[tokio::test]
    async fn frame_scripts_and_pauses_are_handled_in_the_frame() {
        use crate::handler::cdp_domains::debugger::resume::ResumeTool;
        use crate::handler::cdp_domains::debugger::search_scripts::SearchScriptsTool;
        // Given frame 1's script 7, and a pause in that frame
        let (mock, handler, frame) = handler_with_frame().await;
        mock.respond_with(
            "Debugger.getScriptSource",
            |_| json!({"scriptSource": "function innerHandler() {}"}),
        );
        let state = handler
            .session(None)
            .await
            .unwrap()
            .debugger_state(None)
            .unwrap();
        let parsed = json!({"scriptId": "7", "hash": "h", "url": "http://b/inner.js"});
        process_debugger_event_in(
            &make_event("Debugger.scriptParsed", parsed),
            &state,
            Some(&frame),
        )
        .await;
        {
            let mut state = state.lock().await;
            state.paused_call_frame_id = Some("c1".into());
            state.paused_frame = Some(frame.clone());
        }
        // When the scripts are searched, Then frame 1's is read in the frame
        let found = SearchScriptsTool::handle(
            call("search_scripts", json!({"query": "innerHandler"})),
            &handler,
        )
        .await
        .unwrap();
        assert!(
            reply_text(&found).contains("\"scriptId\": \"1.7\""),
            "{}",
            reply_text(&found)
        );
        let read = mock.commands_named("Debugger.getScriptSource");
        assert_eq!(read[0].session_id.as_deref(), Some(frame.as_str()));
        assert_eq!(read[0].params["scriptId"], "7");
        // When resume runs, Then the frame resumes
        ResumeTool::handle(call("resume", json!({})), &handler)
            .await
            .unwrap();
        assert_eq!(sessions_of(mock, "Debugger.resume"), [Some(frame)]);
    }

    /// #388: the document that replaces a paused one is freed: Chrome stops
    /// the frame's process with no pause to resume, and the frame stayed
    /// blank. The pause that frees it is not the tab's, and a document
    /// replaced once more meanwhile, for which Chrome forgets the command,
    /// is freed too.
    #[tokio::test]
    async fn the_document_after_a_paused_one_is_freed() {
        // Given a frame of a tab with a breakpoint, paused
        let (mock, handler, frame) = handler_with_frame().await;
        let session = handler.session(None).await.unwrap();
        let state = session.debugger_state(None).unwrap();
        let breakpoint = ChromeBreakpoint::on_tab("b");
        state.lock().await.breakpoints.add(breakpoint);
        let target = CdpTarget::tab(state.lock().await.frames[&frame].tab.clone());
        let listener = Some(frame.clone());
        let _listener = {
            let mut owned = ListenerHandles::default();
            owned.push(start_debugger_listener_in(&target, state.clone(), listener));
            owned
        };
        let emit = |method: &str, params: Value| mock.emit(method, params, Some(&frame));
        let pause = |function: &str| {
            json!({"callFrames": [{"callFrameId": "c1", "functionName": function, "url": "",
                "location": {"scriptId": "7", "lineNumber": 1}}]})
        };
        emit("Debugger.paused", pause("hit"));
        eventually(async || state.lock().await.paused_frame.is_some()).await;
        let freed = || mock.commands_named("Runtime.evaluate");
        for times in 1..=2 {
            // When its document is replaced, and the server's world comes
            // before the page's (#443)
            emit("Runtime.executionContextsCleared", json!({}));
            emit("Runtime.executionContextsCleared", json!({}));
            let own = json!({"context": {"auxData": {"isDefault": false, "type": "isolated"}}});
            emit("Runtime.executionContextCreated", own);
            let page = json!({"context": {"auxData": {"isDefault": true}}});
            emit("Runtime.executionContextCreated", page);
            // Then the new one is told to pause, in the frame, once
            eventually(async || freed().len() == times).await;
            let told = freed().pop().unwrap();
            assert_eq!(told.session_id.as_deref(), Some(frame.as_str()));
            let expression = told.params["expression"].as_str().unwrap().to_string();
            assert!(expression.contains("debugger;"), "{expression}");
            assert!(state.lock().await.paused_frame.is_none());
        }
        // And that pause is resumed at once, and not the tab's
        emit("Debugger.paused", pause(UNFREEZE));
        eventually(async || !mock.commands_named("Debugger.resume").is_empty()).await;
        assert!(state.lock().await.paused_frame.is_none());
        // And once it goes on, a document that replaces it is left alone
        emit("Debugger.resumed", json!({}));
        emit("Runtime.executionContextsCleared", json!({}));
        emit("Runtime.executionContextCreated", json!({"context": {}}));
        emit("Debugger.paused", pause("hit"));
        eventually(async || state.lock().await.paused_frame.is_some()).await;
        assert_eq!(freed().len(), 2);
    }

    /// Waits (at most 5 s) for `holds`.
    async fn eventually(holds: impl AsyncFn() -> bool) {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while !holds().await {
            assert!(tokio::time::Instant::now() < deadline, "it never held");
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }
}
