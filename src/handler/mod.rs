pub(crate) mod arguments;
pub(crate) mod arrivals;
pub(crate) mod audit;
pub mod cdp_domains;
pub(crate) mod changes;
pub mod chrome_instance;
pub(crate) mod css_styles;
pub(crate) mod debugging;
pub(crate) mod dialogs;
pub(crate) mod downloads;
pub(crate) mod evaluation;
pub(crate) mod frame_moves;
pub(crate) mod frames;
pub(crate) mod front;
pub(crate) mod idle;
pub(crate) mod init_script;
pub(crate) mod insights;
pub(crate) mod interruption;
pub(crate) mod isolation;
pub(crate) mod issues;
pub(crate) mod lighthouse;
pub(crate) mod navigation;
pub(crate) mod page_wait;
mod registry;
pub(crate) mod routes;
mod schema_compat;
pub(crate) mod settle;
pub(crate) mod shutdown;
pub(crate) mod stay_local;

pub(crate) use registry::group_enabled;

use async_trait::async_trait;
use cdp_browser_lite::CdpClient;
use rust_mcp_sdk::{McpServer, mcp_server::ServerHandler, schema::*};
use std::sync::Arc;
use tokio::sync::Mutex;

#[derive(Clone, Debug, ::serde::Serialize, ::serde::Deserialize)]
pub(crate) struct ScriptInfo {
    pub hash: String,
    pub start_line: i32,
    pub start_column: i32,
    /// The script's last line in its resource (`endLine`).
    #[serde(default)]
    pub end_line: i32,
    /// The script's URL (empty for inline evals).
    #[serde(default)]
    pub url: String,
}

/// Most parsed scripts remembered per tab (oldest forgotten first).
pub(crate) const MAX_SCRIPTS: usize = 2000;

/// Most tabs an instance tracks, on both browsers: each holds listeners and
/// bounded buffers. A page opened beyond it is counted, not tracked
/// (ISSUE-95).
pub(crate) const MAX_TABS: usize = 16;
/// Most ids of pause_on_load's script remembered per tab (one per document
/// of the tab that runs it: the page and its same-origin frames).
pub(crate) const MAX_PAUSE_ON_LOAD_SOURCES: usize = 64;
/// The `target_type` of what the tab's service worker logged or requested
/// (Chrome's name for its target, #211).
pub(crate) const SERVICE_WORKER: &str = "service_worker";
/// The domains the session-level page connection enables while it feeds
/// the fallback states (`Debugger` after its listener starts).
const FALLBACK_DOMAINS: [&str; 7] = [
    "Runtime",
    "Page",
    "Network",
    "Log",
    "Performance",
    "Audits",
    "Debugger",
];
/// Most WebSocket connections remembered per tab, with their frames.
pub(crate) const MAX_WS_CONNECTIONS: usize = 100;
/// Most ids of WebSocket connections forgotten beyond
/// [`MAX_WS_CONNECTIONS`] remembered per tab, so their later frames are
/// dropped too (#176).
pub(crate) const MAX_WS_EVICTED: usize = 1000;

#[derive(Default)]
pub(crate) struct DebuggerState {
    pub scripts: crate::util::bounded::BoundedMap<String, ScriptInfo, MAX_SCRIPTS>,
    /// How many scripts it left out for newer ones, of the tab's document
    /// (`None`) and of each of its frames in a session of its own, by number.
    pub scripts_left_out: std::collections::BTreeMap<Option<u32>, u64>,
    pub paused_call_frame_id: Option<String>,
    /// How many pauses the listener recorded: a tool that saw a pause on
    /// its own subscription waits for this to grow past what it was then
    /// (Chrome's call frame ids repeat from one pause to the next, so they
    /// cannot tell a new pause from the previous one; ISSUE-94).
    pub pauses_recorded: u64,
    /// Which of them the kept one is, counting from 1.
    pub(crate) pause_number: u64,
    /// Where the kept pause stopped (`Debugger.paused`'s top frame).
    pub paused_at: Option<debugging::PauseLocation>,
    /// The session of the frame of another origin the kept pause is in;
    /// `None` for the tab.
    pub paused_frame: Option<String>,
    /// Identifier of the `debugger;` script `pause_on_load` installed, removed
    /// on the next `resume` so later navigations do not pause again.
    pub pause_on_load_script: Option<String>,
    /// Script ids of that `debugger;` script in the tab's documents (it
    /// names itself with its sourceURL): not page scripts, and a pause in
    /// one is pause_on_load's (ISSUE-84). At most
    /// [`MAX_PAUSE_ON_LOAD_SOURCES`]; forgotten with the document.
    pub pause_on_load_sources: std::collections::BTreeSet<String>,
    /// Breakpoints by MCP id (`bp-N`) → CDP breakpoint ids.
    pub breakpoints: debugging::BreakpointIds<cdp_domains::debugger::frames::ChromeBreakpoint>,
    /// The tab's frames of another origin whose debugger feeds this state,
    /// by session id (see `cdp_domains::debugger::frames`).
    pub frames: std::collections::BTreeMap<String, cdp_domains::debugger::frames::DebuggedFrame>,
    /// How many frames were registered: the next one's number.
    frame_count: u32,
    /// The pauses and resumes of those frames, for the calls waiting.
    pub frame_events: cdp_domains::debugger::frames::FrameEvents,
    /// The kept pause's stack, innermost first (ISSUE-67), its frames'
    /// URLs filled in when read, and the ids and scope chains of those
    /// frames, for `evaluate_on_call_frame`'s `frame_index` and `scope`.
    pub paused_stack: Option<debugging::CallStack>,
    pub paused_frames: Vec<debugging::PausedFrame>,
    /// The pauses of the tab's other threads, the last one last: its page and each
    /// of its frames of another origin pause by themselves. The tools act on the
    /// kept one, and on these in their turn (`Self::end_pause`).
    pub(crate) earlier_pauses: Vec<cdp_domains::debugger::frames::EarlierPause>,
    /// When the tab pauses on exceptions (`pause_on_exceptions`).
    pub pause_on_exceptions: debugging::PauseOnExceptions,
    /// The thread that the agent stepped since the last `resume`, if any: the
    /// pause a step brings is the agent's, kept though the tab skips the page's
    /// pauses ([`Self::drops_pauses`]). Removing the last breakpoint while paused
    /// made the next step's pause resumed at once, the step answering it
    /// as a pause (found with #283).
    pub(crate) stepping: cdp_domains::debugger::frames::Stepping,
    /// Held by the call that has a thread of the tab go on, until it says where that
    /// stopped: of two steps sent at once with two threads paused, the second went to
    /// the other one, as the first ran meanwhile.
    pub(crate) going_on: Arc<Mutex<()>>,
    /// Held while Chrome is told how the tab pauses: of two calls at once,
    /// the later tells the settings as both left them
    /// (`cdp_domains::debugger::sync_pauses`).
    pub(crate) telling_pauses: Arc<Mutex<()>>,
    /// The inputs the tab's page is owed once it runs again.
    pub(crate) owes: cdp_domains::input::gesture::Debts,
    /// Held by the call that has the tab's `DOM` and `CSS` on
    /// (`CdpTarget::styles_turn`).
    pub(crate) reading_styles: Arc<Mutex<()>>,
}

impl DebuggerState {
    /// Whether the page must not pause: the debugger is always attached, so
    /// without a breakpoint or a `pause_on_load` the only pauses are the
    /// page's own `debugger;` statements, which anti-debugging pages loop on
    /// to freeze every tool.
    pub(crate) fn skips_pauses(&self) -> bool {
        self.breakpoints.is_empty()
            && self.pause_on_load_script.is_none()
            && self.pause_on_exceptions == debugging::PauseOnExceptions::None
    }

    /// Whether a pause that comes now of the thread of `frame` (`None`: the page) is
    /// resumed at once, unrecorded: the tab skips the page's pauses
    /// ([`Self::skips_pauses`]) and the agent does not step that one
    /// ([`Self::stepping`]).
    pub(crate) fn drops_pauses(&self, frame: Option<&str>) -> bool {
        self.skips_pauses() && !self.stepping.is_of(frame)
    }

    /// Whether a thread of the tab may pause: at a breakpoint, an exception, a step.
    pub(crate) fn may_pause(&self) -> bool {
        !self.skips_pauses() || self.stepping.is_on()
    }

    /// Forgets the kept pause.
    pub(crate) fn clear_pause(&mut self) {
        self.paused_call_frame_id = None;
        self.paused_frame = None;
        self.paused_at = None;
        self.paused_stack = None;
        self.paused_frames.clear();
    }
}

#[derive(Clone, Debug, Default, ::serde::Serialize, ::serde::Deserialize)]
pub struct NetworkRequest {
    pub url: String,
    pub method: String,
    pub resource_type: Option<String>,
    pub request_headers: Option<serde_json::Value>,
    pub request_post_data: Option<String>,
    /// `"base64"` when `request_post_data` is base64 (a binary body; only
    /// Firefox reports one).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_post_data_encoding: Option<String>,
    pub response_status: Option<i64>,
    pub response_status_text: Option<String>,
    pub response_headers: Option<serde_json::Value>,
    pub response_body: Option<String>,
    /// `"base64"` when `response_body` is base64 (a binary body).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_body_encoding: Option<String>,
    /// Why the response body is not in the reply, when the browser was not
    /// asked for it (over `get_network_logs::BODY_LIMIT`): without it the
    /// body read as a bare null (ISSUE-78).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_body_omitted: Option<String>,
    /// Why the request failed (the browser's network error), when it did:
    /// without it a failed request looked like one still waiting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The page canceled the request after its response arrived (an
    /// `EventSource` it closed): the status stands, it did not fail.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub canceled_by_page: bool,
    /// The hops this request was redirected through, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub redirects: Vec<RedirectHop>,
    /// The kind of target that made it, when not the tab's page, its
    /// frames or dedicated workers: `service_worker` (Chrome, #211); its
    /// line says so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_type: Option<String>,
    /// The request carries a body the browser can be asked for (Firefox:
    /// `bodySize`; Chrome reports the body itself).
    #[serde(skip)]
    pub has_request_body: bool,
    /// The response finished loading (or failed): only then is its body
    /// asked for (an open stream never finishes).
    #[serde(skip)]
    pub finished: bool,
    /// The size of the response body as received, once it finished
    /// (Chrome: what `Network.loadingFinished` counts past the headers;
    /// Firefox: `bodySize`). A body without `Content-Length` (sent in
    /// chunks) is judged by it against `get_network_logs::BODY_LIMIT`
    /// (#278: Chrome fetched a 2.5 MB one, and Firefox, which keeps none
    /// that large, gave no reason for its missing body).
    #[serde(skip)]
    pub body_size: Option<u64>,
    /// On Chrome, the bytes received with the response's headers, which
    /// [`Self::body_size`] leaves out.
    #[serde(skip)]
    pub header_bytes: u64,
    /// On Chrome, the body as `Network.dataReceived` reported it so far.
    #[serde(skip)]
    pub received: BodyReceived,
    /// On Chrome, the session of the frame of another origin that made the
    /// request: its body is only known there.
    #[serde(skip)]
    pub session: Option<String>,
    /// On Chrome, the `timestamp` of the request's last
    /// `requestWillBeSent`: the same event received again from a second
    /// session (a popup's, #141) is not a redirect hop.
    #[serde(skip)]
    pub sent_at: Option<f64>,
    /// Who made it: the page, or the browser for itself (see [`MadeBy`]).
    #[serde(skip)]
    pub made_by: MadeBy,
}

/// Who made a request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MadeBy {
    /// The page (its document, scripts, elements, workers).
    #[default]
    Page,
    /// The browser, for itself: the page's favicon, which it asks for once
    /// the page loaded, so a click right after a navigation counted it and
    /// waited for it. Chrome calls it `Other` with an initiator `other`;
    /// Firefox gives it the destination `image` and no `initiatorType`
    /// (measured on Chrome 158 and Firefox 162).
    Browser,
}

/// What Chrome's `Network.dataReceived` reported of a response's body.
#[derive(Clone, Debug, Default)]
pub struct BodyReceived {
    /// Its bytes, decoded.
    pub decoded: u64,
    /// Its bytes as received (an encoded body's are fewer).
    pub encoded: u64,
    /// Whether all of it arrived (as many bytes as its `Content-Length`)
    /// before `loadingFinished`: Chrome sends none for a `no-store`
    /// response the page never reads (#299, measured on Chrome 158), and
    /// the settle watch waits for no such request.
    pub arrived: bool,
}

/// One hop of a redirect chain: the URL redirected from, with the status
/// and `Location` of its response (ISSUE-78: the hops were bare URLs).
#[derive(Clone, Debug, Default, PartialEq, Eq, ::serde::Serialize, ::serde::Deserialize)]
pub struct RedirectHop {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
}

#[derive(Clone, Debug, ::serde::Serialize, ::serde::Deserialize)]
pub struct WebSocketFrame {
    pub url: String,
    /// The payload, within [`WS_PAYLOAD_MAX`] characters.
    pub payload_data: String,
    /// Length of the whole payload (bytes).
    pub payload_len: usize,
    pub is_sent: bool,
    /// When the browser sent or received it, by its own stamp (Unix time,
    /// ms; #383): the server may read a burst well after it happened.
    pub at: f64,
    /// Whether the tab shows another page since (#436).
    #[serde(skip)]
    pub(crate) earlier_page: bool,
}

/// Most characters kept of a WebSocket payload: 500 frames of a connection
/// streaming megabytes would fill memory and every reply.
pub(crate) const WS_PAYLOAD_MAX: usize = 64_000;

impl WebSocketFrame {
    /// A frame sent or received at `at`, keeping at most
    /// [`WS_PAYLOAD_MAX`] characters of `payload`.
    pub(crate) fn new(url: String, payload: String, is_sent: bool, at: f64) -> Self {
        Self {
            url,
            payload_len: payload.len(),
            payload_data: crate::util::text::capped(&payload, WS_PAYLOAD_MAX),
            is_sent,
            at: to_tenth(at),
            earlier_page: false,
        }
    }
}

/// A WebSocket connection: its URL and, once the browser reports it, how
/// it ended (#153: a socket that closed looked open forever). Chrome gives
/// no close code or reason; Firefox gives no frame errors.
#[derive(Clone, Debug, Default, PartialEq, ::serde::Serialize)]
pub struct WsConnection {
    pub url: String,
    /// When it opened (Unix time, ms): on Chrome its stamp of the server's
    /// answer; on Firefox, which stamps no opening, when the server read it,
    /// or the first frame's `at` if that is earlier.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opened_at: Option<f64>,
    /// When it closed, on the clock of its frames' `at`: on Chrome its
    /// stamp of the close; on Firefox, which stamps none, its stamp of the
    /// close frames once both were exchanged; else when the server saw it
    /// close, or on Chrome its page or frame go. Never before its last
    /// frame.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub close_code: Option<u16>,
    /// The close frame's reason, or why the connection was taken for
    /// closed when the browser reports no close (#154).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub close_reason: Option<String>,
    /// Whether the closing handshake completed (Firefox).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub was_clean: Option<bool>,
    /// Why a frame failed (Chrome's `webSocketFrameError`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// On Chrome, the targets of the frames of another origin the socket
    /// lives in, outermost first: when one goes, the socket is closed, as
    /// Chrome detaches the frame before it reports the close (#167).
    #[serde(skip)]
    pub(crate) frames: Vec<String>,
    /// On Chrome, whether the tab's service worker opened it: it goes on
    /// under the next page of the worker's scope (#436). Its worker's target
    /// is its only one in `frames`.
    #[serde(skip)]
    pub(crate) of_service_worker: bool,
    /// On Firefox, whether the connection was made for a close that named
    /// no socket, from an accepted handshake no socket claimed: a guess,
    /// moved when a socket opening late claims that handshake (#174).
    #[serde(skip)]
    pub(crate) guessed: bool,
    /// On Firefox, its closing handshake as its close frames tell it.
    #[serde(skip)]
    pub(crate) closing: WsClosing,
    /// What a clearing `get_network_logs` returned of it, its frames apart.
    #[serde(skip)]
    pub(crate) cleared: WsCleared,
    /// When its first and its last frame came, the cleared ones too.
    #[serde(skip)]
    pub(crate) frames_at: Option<(f64, f64)>,
    /// Whether the tab shows another page since: the page's start says
    /// nothing of its frames, though the last may come after it, as the
    /// old page runs until the new one's answer arrives (#383).
    #[serde(skip)]
    pub(crate) earlier_page: bool,
}

/// What a clearing `get_network_logs` last returned of a connection, its
/// frames apart: it is not listed again.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum WsCleared {
    #[default]
    Nothing,
    /// That it was open while no frame had come (#383).
    Quiet,
    /// Its close: it is kept for its frames left only (#337).
    Close,
}

/// The code and reason a WebSocket close frame carries (each optional).
pub(crate) type CloseFrame = (Option<u16>, Option<String>);

/// The closing handshake of a Firefox WebSocket, read from its close
/// frames: Firefox reports no `webSocketClosed` for the socket of a
/// dedicated worker it terminated (#178).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct WsClosing {
    /// Whether the browser sent its close frame.
    pub(crate) sent: bool,
    /// The code and reason of the peer's close frame, once received.
    pub(crate) received: Option<CloseFrame>,
    /// Whether the connection's close was told by them: a close the
    /// browser reports later replaces it.
    pub(crate) inferred: bool,
}

impl WsConnection {
    /// The time of a frame the browser stamps `at`, noted: no earlier than
    /// the frame before it, whatever the clocks did meanwhile.
    fn frame_at(&mut self, at: f64) -> f64 {
        let (first, at) = match self.frames_at {
            Some((first, last)) => (first, at.max(last)),
            None => (at, at),
        };
        self.frames_at = Some((first, at));
        self.opened_at = self.opened_at.map(|opened| opened.min(first));
        at
    }

    /// Records that it opened at `at` (the first time told counts).
    fn open_at(&mut self, at: f64) {
        let at = self.frames_at.map_or(at, |(first, _)| at.min(first));
        self.opened_at.get_or_insert(to_tenth(at));
    }

    /// Records that it closed at `at`, or as its last frame came when that
    /// is later (a close the server saw is on its own clock).
    fn close_at(&mut self, at: f64) {
        let last = self.frames_at.map(|(_, last)| last).or(self.opened_at);
        self.closed_at = Some(to_tenth(last.map_or(at, |last| at.max(last))));
    }

    /// Whether the connection closed or failed.
    pub(crate) fn ended(&self) -> bool {
        self.closed_at.is_some() || self.error.is_some()
    }

    /// Whether `get_network_logs` lists its close: it ended, and no
    /// clearing call returned the close yet.
    pub(crate) fn close_listed(&self) -> bool {
        self.ended() && self.cleared != WsCleared::Close
    }

    /// Whether `get_network_logs` lists it though no frame came yet: it is
    /// open, and no clearing call returned it.
    pub(crate) fn quiet_listed(&self) -> bool {
        let quiet = self.opened_at.is_some() && self.frames_at.is_none();
        quiet && !self.ended() && self.cleared != WsCleared::Quiet
    }

    /// How the connection closed, if it did.
    pub(crate) fn close(&self) -> Option<WsClose> {
        Some(WsClose {
            at: self.closed_at?,
            code: self.close_code,
            reason: self.close_reason.clone(),
            was_clean: self.was_clean,
        })
    }
}

/// How a WebSocket closed, as the browser reports it (all optional).
#[derive(Clone, Debug, Default)]
pub(crate) struct WsClose {
    /// When (Unix time, ms; see [`WsConnection::closed_at`]).
    pub at: f64,
    pub code: Option<u16>,
    pub reason: Option<String>,
    pub was_clean: Option<bool>,
}

/// `ms` to the tenth: more digits are noise an agent reads and pays for.
fn to_tenth(ms: f64) -> f64 {
    (ms * 10.0).round() / 10.0
}

/// The current Unix time in milliseconds (0 if the clock is before 1970).
pub(crate) fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |since| since.as_secs_f64() * 1000.0)
}

pub(crate) const MAX_REQUESTS_PER_NAVIGATION: usize = 1000;
pub(crate) const MAX_NAVIGATIONS_RETAINED: usize = 3;
pub(crate) const MAX_WS_FRAMES_PER_CONNECTION: usize = 500;
/// Navigations whose document request id is remembered (Firefox).
pub(crate) const MAX_DOCUMENTS: usize = 16;

impl NetworkRequest {
    /// The value of the response header `name` (any case).
    pub(crate) fn response_header(&self, name: &str) -> Option<&str> {
        let headers = self.response_headers.as_ref()?.as_object()?;
        let (_, value) = headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))?;
        value.as_str()
    }

    /// Whether the response's body came encoded (`Content-Encoding`).
    pub(crate) fn came_encoded(&self) -> bool {
        self.response_header("content-encoding")
            .is_some_and(|encoding| !encoding.trim().eq_ignore_ascii_case("identity"))
    }

    /// Whether the response asks to be saved (`Content-Disposition:
    /// attachment`), so the browser downloads it instead of showing it.
    pub(crate) fn is_attachment(&self) -> bool {
        self.response_header("content-disposition")
            .is_some_and(|value| value.trim().to_ascii_lowercase().starts_with("attachment"))
    }
}
pub(crate) const MAX_CONSOLE_MESSAGES: usize = 1000;

#[derive(Default, Clone)]
pub(crate) struct NavigationBucket {
    pub requests: std::collections::HashMap<String, NetworkRequest>,
    pub order: std::collections::VecDeque<String>,
    /// On Firefox, the navigation that started the bucket, until its
    /// document is shown: Chrome starts a bucket when a navigation
    /// commits, Firefox when it starts, and one that never shows a
    /// document (a 204, a download) left the page it did not leave out of
    /// `current_navigation_only` (#356).
    pub pending: Option<String>,
    /// How many of its requests the full bucket left out for newer ones since
    /// a `clear` told it.
    pub left_out: u64,
}

impl NavigationBucket {
    /// Adds request `id` as the newest. The oldest makes room past
    /// [`MAX_REQUESTS_PER_NAVIGATION`], and is counted.
    fn add(&mut self, id: String, request: NetworkRequest) {
        self.order.push_back(id.clone());
        self.requests.insert(id, request);
        if self.order.len() > MAX_REQUESTS_PER_NAVIGATION
            && let Some(oldest) = self.order.pop_front()
        {
            self.requests.remove(&oldest);
            self.left_out += 1;
        }
    }
}

/// How many WebSocket connections, or frames of one, the full log left out for
/// newer ones since a `clear` told it.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct WsLeftOut {
    /// Of every page.
    all: u64,
    /// Of the page the tab shows (`current_navigation_only`).
    shown: u64,
}

impl WsLeftOut {
    /// Counts one more, of an `earlier` page than the one shown or not.
    fn add(&mut self, earlier: bool) {
        self.all += 1;
        self.shown += u64::from(!earlier);
    }

    /// How many, of the page shown alone (`current_only`) or of every one.
    fn count(self, current_only: bool) -> u64 {
        match current_only {
            true => self.shown,
            false => self.all,
        }
    }

    /// What is left to tell once a `clear` told [`Self::count`]: of the page shown
    /// alone, an earlier page's are not told yet.
    fn told(self, current_only: bool) -> Self {
        Self {
            all: self.all.saturating_sub(self.count(current_only)),
            shown: 0,
        }
    }
}

pub(crate) struct NetworkState {
    pub navigations: std::collections::VecDeque<NavigationBucket>,
    pub ws_connections: crate::util::bounded::BoundedMap<String, WsConnection, MAX_WS_CONNECTIONS>,
    pub ws_frames: crate::util::bounded::BoundedMap<
        String,
        std::collections::VecDeque<WebSocketFrame>,
        MAX_WS_CONNECTIONS,
    >,
    /// On Chrome, the Unix time (ms) its `timestamp`s count from: a
    /// monotonic clock, the same for every session (the tab's, its frames'
    /// and workers'). See [`Self::event_time`].
    chrome_epoch: Option<f64>,
    /// The connections forgotten beyond [`MAX_WS_CONNECTIONS`]: their
    /// frames and closes that come later are dropped, not listed as a
    /// socket without URL that never closes (#176).
    pub ws_evicted: crate::util::bounded::BoundedMap<String, (), MAX_WS_EVICTED>,
    /// How many they are.
    ws_connections_left_out: WsLeftOut,
    /// How many frames each connection left out, for those that did.
    ws_frames_left_out: std::collections::BTreeMap<String, WsLeftOut>,
    /// Document request id per navigation id, where they differ (BiDi's
    /// `navigation`; Chrome's document request id is its loader id).
    pub documents: crate::util::bounded::BoundedMap<String, String, MAX_DOCUMENTS>,
    /// Headers Chrome reports only in its ExtraInfo events (Cookie,
    /// Set-Cookie...), per request id: they may come before or after the
    /// request and its response, so they are kept and merged each time.
    pub extra_headers: crate::util::bounded::BoundedMap<String, ExtraHeaders, MAX_EXTRA_HEADERS>,
    /// The navigations the browser turned into downloads (Firefox's
    /// `browsingContext.downloadWillBegin`), with the URL saved.
    pub downloads: crate::util::bounded::BoundedMap<String, String, MAX_DOCUMENTS>,
    /// How many times navigations asked for a login (Firefox's
    /// `network.authRequired`), and the last one.
    auth_asked: u64,
    last_auth: Option<navigation::LoginAsked>,
    /// Firefox: the status and `Location` of the responses its mocked
    /// routes gave, by request id: Firefox reports no response for one, so
    /// a mocked redirect's hop takes them from here (#198).
    mocked: crate::util::bounded::BoundedMap<String, (i64, Option<String>), MAX_EXTRA_HEADERS>,
    /// On Chrome, whether the tab's document loaded before the server
    /// connected to it (a page of an attached browser): the requests it
    /// sent then are not captured, which the tab's first
    /// `get_network_logs` says, whichever tool connected (#304). Off once
    /// it said so, or the tab navigated.
    pub(crate) loaded_before_connection: bool,
}

/// URL schemes of the browser's own requests (the new-tab page, DevTools,
/// extensions) and of inline data: never the page traffic an agent asks
/// about, and the bulk of a fresh browser's log.
const INTERNAL_SCHEMES: &[&str] = &[
    "chrome:",
    "chrome-extension:",
    "chrome-untrusted:",
    "chrome-search:",
    "devtools:",
    "data:",
    "about:",
    "moz-extension:",
    "resource:",
];

/// Whether `url` is one of the browser's own requests ([`INTERNAL_SCHEMES`]).
fn is_internal_url(url: &str) -> bool {
    INTERNAL_SCHEMES.iter().any(|scheme| {
        url.as_bytes()
            .get(..scheme.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(scheme.as_bytes()))
    })
}

/// Requests whose ExtraInfo headers are kept.
pub(crate) const MAX_EXTRA_HEADERS: usize = 256;

/// ExtraInfo events kept of each kind for one request, and hops told to
/// have none: Chrome follows at most 20 redirects.
pub(crate) const MAX_EXTRA_HOPS: usize = 32;

/// The ExtraInfo of one request id (see [`NetworkState::extra_headers`]),
/// hop by hop: a redirect's hops share the id, and Chrome's ExtraInfo
/// events name no hop. Each hop takes the next event of each kind, in the
/// order Chrome sent them, as Chrome's DevTools pairs them; a hop Chrome
/// says has none (`redirectHasExtraInfo` or `hasExtraInfo` false: a
/// redirect made inside the browser, a cached answer) takes none (#357:
/// the final response merged the 302 hop's `Location`).
#[derive(Clone, Debug, Default)]
pub struct ExtraHeaders {
    /// From `Network.requestWillBeSentExtraInfo`, in the order sent.
    pub requests: Vec<ExtraInfo>,
    /// From `Network.responseReceivedExtraInfo`, in the order sent.
    pub responses: Vec<ExtraInfo>,
    /// The hops (0: the first request) Chrome said have no ExtraInfo.
    pub bare_hops: Vec<usize>,
}

/// One ExtraInfo event of a request.
#[derive(Clone, Debug, PartialEq)]
pub struct ExtraInfo {
    pub headers: serde_json::Value,
    /// A response's status, and its text when the answer has a status
    /// line ([`NetworkState::apply_extra_headers`]).
    pub status: Option<(i64, Option<String>)>,
    /// A request's `connectTiming.requestTime`: the same event a second
    /// session delivers again (a popup's, #141) carries the same, another
    /// hop another.
    pub stamp: Option<f64>,
}

impl ExtraHeaders {
    /// Where the ExtraInfo of hop `hop` is in each list: past those of the
    /// hops before it that have some; `None` for a hop that has none.
    fn slot(&self, hop: usize) -> Option<usize> {
        if self.bare_hops.contains(&hop) {
            return None;
        }
        Some(hop - self.bare_hops.iter().filter(|bare| **bare < hop).count())
    }
}

/// The text of the status line `HTTP/1.1 200 OK` that starts
/// `headers_text` (`OK`).
pub(crate) fn status_text(headers_text: &str) -> Option<String> {
    let line = headers_text.lines().next()?;
    line.splitn(3, ' ').nth(2).map(str::to_string)
}

/// Whether `headers`, a request's, say it fetches the script of a shared
/// worker (`Sec-Fetch-Dest: sharedworker`).
fn fetches_a_shared_worker(headers: Option<&serde_json::Value>) -> bool {
    let headers = headers.and_then(serde_json::Value::as_object);
    headers.is_some_and(|headers| {
        headers.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("sec-fetch-dest") && value == "sharedworker"
        })
    })
}

/// `extra` merged into `headers` (a name in any case replaces the same name).
fn merge_headers(headers: &mut Option<serde_json::Value>, extra: &serde_json::Value) {
    let Some(extra) = extra.as_object() else {
        return;
    };
    let merged = headers.get_or_insert_with(|| serde_json::json!({}));
    let Some(map) = merged.as_object_mut() else {
        return;
    };
    for (name, value) in extra {
        map.retain(|key, _| !key.eq_ignore_ascii_case(name));
        map.insert(name.clone(), value.clone());
    }
}

impl Default for NetworkState {
    fn default() -> Self {
        let mut navigations = std::collections::VecDeque::new();
        navigations.push_back(NavigationBucket::default());
        Self {
            navigations,
            ws_connections: Default::default(),
            ws_evicted: Default::default(),
            ws_connections_left_out: Default::default(),
            ws_frames_left_out: Default::default(),
            ws_frames: Default::default(),
            chrome_epoch: None,
            documents: Default::default(),
            extra_headers: Default::default(),
            downloads: Default::default(),
            auth_asked: 0,
            last_auth: None,
            mocked: Default::default(),
            loaded_before_connection: false,
        }
    }
}

impl NetworkState {
    pub(crate) fn insert_request(&mut self, id: String, req: NetworkRequest) {
        // A redirect reuses the request id: keep one entry, remember the hop.
        // Taken only by a hop: the route may note its response before the
        // request it answered is logged.
        let hop = self.find_request_mut(&id).is_some();
        let mocked = hop.then(|| self.mocked.remove(&id)).flatten();
        if let Some(existing) = self.find_request_mut(&id) {
            let previous = std::mem::replace(existing, req);
            let reported = previous.response_status.is_some();
            let (status, location) = match mocked {
                Some((status, location)) if !reported => (Some(status), location),
                _ => (
                    previous.response_status,
                    previous.response_header("location").map(str::to_string),
                ),
            };
            let hop = RedirectHop {
                location,
                status,
                url: previous.url,
            };
            existing.redirects = previous.redirects;
            existing.redirects.push(hop);
            return;
        }
        if is_internal_url(&req.url) {
            return;
        }
        if self.navigations.is_empty() {
            self.navigations.push_back(NavigationBucket::default());
        }
        if let Some(bucket) = self.navigations.front_mut() {
            bucket.add(id, req);
        }
    }

    /// Notes the response a mocked route gave request `id` (`status`,
    /// `headers`), which Firefox does not report: a redirect hop takes its
    /// status and `Location` from it (#198).
    pub(crate) fn note_mocked_response(
        &mut self,
        id: &str,
        status: u16,
        headers: &[(String, String)],
    ) {
        let location = headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("location"))
            .map(|(_, value)| value.clone());
        self.mocked
            .insert(id.to_string(), (i64::from(status), location));
    }

    /// Whether a mocked response was noted for request `id`.
    #[cfg(test)]
    pub(crate) fn was_mocked(&self, id: &str) -> bool {
        self.mocked.get(id).is_some()
    }

    /// Notes that navigation `navigation` became a download of `url`.
    pub(crate) fn note_download(&mut self, navigation: &str, url: &str) {
        self.downloads
            .insert(navigation.to_string(), url.to_string());
    }

    /// Notes that the navigation request `id` asked for a login, and what
    /// becomes of it.
    pub(crate) fn note_auth(&mut self, id: &str, answer: navigation::LoginAnswer) {
        self.auth_asked += 1;
        let again = self
            .last_auth
            .take()
            .filter(|last| last.answer == answer && last.request == id);
        self.last_auth = Some(navigation::LoginAsked {
            request: id.to_string(),
            answer,
            times: again.map_or(1, |last| last.times.saturating_add(1)),
        });
    }

    /// How many times navigations asked for a login so far.
    pub(crate) fn auth_asked(&self) -> u64 {
        self.auth_asked
    }

    /// The last login a navigation asked for, with its request, if one did
    /// after `before` ([`Self::auth_asked`]).
    pub(crate) fn auth_asked_since(
        &mut self,
        before: u64,
    ) -> Option<(navigation::LoginAsked, &NetworkRequest)> {
        if self.auth_asked <= before {
            return None;
        }
        let asked = self.last_auth.clone()?;
        let request = self.find_request_mut(&asked.request)?;
        Some((asked, &*request))
    }

    /// Whether navigation `navigation` became a download.
    pub(crate) fn is_download(&self, navigation: &str) -> bool {
        self.downloads.contains_key(navigation)
    }

    /// The kept ExtraInfo of `id`, made when there is none yet.
    fn extra_of(&mut self, id: &str) -> Option<&mut ExtraHeaders> {
        if self.extra_headers.get_mut(id).is_none() {
            self.extra_headers
                .insert(id.to_string(), ExtraHeaders::default());
        }
        self.extra_headers.get_mut(id)
    }

    /// Keeps an ExtraInfo event of `id` (`response` false: the request's),
    /// unless a second session delivered it already, and merges what is
    /// known into the logged request.
    pub(crate) fn note_extra_info(&mut self, id: &str, response: bool, info: ExtraInfo) {
        if let Some(extra) = self.extra_of(id) {
            let kept = match response {
                true => &mut extra.responses,
                false => &mut extra.requests,
            };
            if !kept.contains(&info) && kept.len() < MAX_EXTRA_HOPS {
                kept.push(info);
            }
        }
        self.apply_extra_headers(id);
    }

    /// Notes that the hop of `id` logged now has no ExtraInfo, as Chrome
    /// says of its response (`hasExtraInfo`, or the next hop's
    /// `redirectHasExtraInfo`).
    pub(crate) fn note_hop_without_extra_info(&mut self, id: &str) {
        let Some(hop) = self.find_request_mut(id).map(|r| r.redirects.len()) else {
            return;
        };
        if let Some(extra) = self.extra_of(id)
            && !extra.bare_hops.contains(&hop)
            && extra.bare_hops.len() < MAX_EXTRA_HOPS
        {
            extra.bare_hops.push(hop);
        }
    }

    /// Merges the kept ExtraInfo of the hop of `id` logged now into it.
    pub(crate) fn apply_extra_headers(&mut self, id: &str) {
        let Some(extra) = self.extra_headers.get(id).cloned() else {
            return;
        };
        let Some(request) = self.find_request_mut(id) else {
            return;
        };
        let Some(slot) = extra.slot(request.redirects.len()) else {
            return;
        };
        if let Some(info) = extra.requests.get(slot) {
            merge_headers(&mut request.request_headers, &info.headers);
        }
        let Some(info) = extra.responses.get(slot) else {
            return;
        };
        merge_headers(&mut request.response_headers, &info.headers);
        // The script of a shared worker: Chrome reports its answer to the
        // worker's own target, which is no tab's, and to the tab only this
        // ExtraInfo of it. Without its status the request stayed `pending`.
        if request.response_status.is_none()
            && fetches_a_shared_worker(request.request_headers.as_ref())
            && let Some((status, text)) = info.status.clone()
        {
            request.response_status = Some(status);
            request.response_status_text = text;
        }
    }

    /// Records that `request_id` is the document of navigation `navigation`.
    pub(crate) fn note_document(&mut self, navigation: String, request_id: String) {
        self.documents.insert(navigation, request_id);
    }

    /// The document request of navigation (or loader) `id`.
    pub(crate) fn document(&self, id: &str) -> Option<&NetworkRequest> {
        let request_id = self.documents.get(id).map_or(id, String::as_str);
        self.navigations
            .iter()
            .find_map(|bucket| bucket.requests.get(request_id))
    }

    /// Marks the latest request to `url` without an error as failed with
    /// `error`: Firefox answers a cross-origin request the page may not
    /// read and says so only in the console (ISSUE-78).
    pub(crate) fn note_blocked(&mut self, url: &str, error: &str) {
        let latest = self.navigations.iter_mut().find_map(|bucket| {
            let id = bucket.order.iter().rev().find(|id| {
                bucket
                    .requests
                    .get(*id)
                    .is_some_and(|r| r.url == url && r.error.is_none())
            })?;
            let id = id.clone();
            bucket.requests.get_mut(&id)
        });
        if let Some(request) = latest {
            request.error = Some(error.to_string());
        }
    }

    pub(crate) fn find_request_mut(&mut self, id: &str) -> Option<&mut NetworkRequest> {
        for bucket in &mut self.navigations {
            if let Some(req) = bucket.requests.get_mut(id) {
                return Some(req);
            }
        }
        None
    }

    /// Starts a new navigation's bucket. `document` is the request id of
    /// the navigation's document when it was sent before the split (Chrome
    /// reports `frameNavigated` after the request): it moves to the new
    /// bucket, where `current_navigation_only` looks for it.
    pub(crate) fn split_after_navigation(&mut self, document: Option<&str>) {
        let moved = document.and_then(|id| {
            let bucket = self.navigations.front_mut()?;
            let request = bucket.requests.remove(id)?;
            bucket.order.retain(|other| other != id);
            Some((id.to_string(), request))
        });
        self.push_navigation(None);
        self.navigations.truncate(MAX_NAVIGATIONS_RETAINED);
        if let (Some((id, request)), Some(bucket)) = (moved, self.navigations.front_mut()) {
            bucket.order.push_back(id.clone());
            bucket.requests.insert(id, request);
        }
    }

    /// Puts an empty bucket before the others, of the navigation `pending`
    /// (Firefox) when it is starting.
    fn push_navigation(&mut self, pending: Option<&str>) {
        self.navigations.push_front(NavigationBucket {
            pending: pending.map(str::to_string),
            ..Default::default()
        });
        self.loaded_before_connection = false;
    }

    /// Starts the bucket of navigation `navigation` as it starts (Firefox),
    /// its document not shown yet ([`Self::show_navigation`]). The
    /// navigation before it, when it never showed one (a 204, a download,
    /// one stopped), leaves its requests to the bucket of the page it did
    /// not leave, and takes none of the navigations kept: the oldest of
    /// them is dropped once this one shows its document (#358: it was
    /// dropped here, for a link to a 204 too).
    pub(crate) fn start_navigation(&mut self, navigation: &str) {
        let unshown = self.navigations.len() > 1
            && self
                .navigations
                .front()
                .is_some_and(|front| !self.is_shown(front));
        if unshown
            && let Some(mut ended) = self.navigations.pop_front()
            && let Some(left) = self.navigations.front_mut()
        {
            left.left_out += ended.left_out;
            for id in ended.order {
                if let Some(request) = ended.requests.remove(&id) {
                    left.add(id, request);
                }
            }
        }
        self.push_navigation(Some(navigation));
        self.navigations.truncate(MAX_NAVIGATIONS_RETAINED + 1);
    }

    /// Notes that navigation `navigation` showed its document (Firefox's
    /// `navigationCommitted`, or its `load`).
    pub(crate) fn show_navigation(&mut self, navigation: &str) {
        for bucket in &mut self.navigations {
            if bucket.pending.as_deref() == Some(navigation) {
                bucket.pending = None;
            }
        }
        self.navigations.truncate(self.listed_buckets());
    }

    /// Whether the document of `bucket`'s navigation is shown: it said so,
    /// or it fetched none (a page the back-forward cache restored, which
    /// Firefox shows without a commit).
    fn is_shown(&self, bucket: &NavigationBucket) -> bool {
        let pending = bucket.pending.as_ref();
        pending.is_none_or(|navigation| !self.documents.contains_key(navigation))
    }

    /// How many buckets, from the newest, hold the current document's
    /// requests: the newest, and the one before it while the newest
    /// navigation has not shown its document.
    fn current_buckets(&self) -> usize {
        match self.navigations.front() {
            Some(front) if !self.is_shown(front) => 2,
            _ => 1,
        }
    }

    /// How many buckets, from the newest, are listed: those of the
    /// navigations kept, and the newest one's too while it has not shown
    /// its document, as it may show none and then is no navigation of its
    /// own.
    fn listed_buckets(&self) -> usize {
        MAX_NAVIGATIONS_RETAINED + self.current_buckets() - 1
    }

    /// How many buckets, from the newest, a reply lists: the front ones are the
    /// current navigation's (`current_only`).
    fn wanted_buckets(&self, current_only: bool) -> usize {
        match current_only {
            true => self.current_buckets(),
            false => self.listed_buckets(),
        }
    }

    /// The buckets listed, the newest first (see [`Self::listed_buckets`]).
    fn listed(&self) -> impl DoubleEndedIterator<Item = &NavigationBucket> {
        self.navigations.iter().take(self.listed_buckets())
    }

    /// Remembers a WebSocket connection; beyond the cap one is forgotten
    /// with its frames ([`Self::forget_ws_connection`]). A connection already known (the
    /// same event from a popup's session and its tab's) is kept as it is,
    /// but gets `url` if it had none: Firefox may report a socket's frames
    /// before it opened, and then its frames get `url` too (#158).
    pub(crate) fn insert_ws_connection(&mut self, id: String, url: String) {
        if let Some(known) = self.ws_connections.get_mut(&id) {
            if known.url.is_empty() && !url.is_empty() {
                let frames = self.ws_frames.get_mut(&id).into_iter().flatten();
                for frame in frames.filter(|f| f.url.is_empty()) {
                    frame.url.clone_from(&url);
                }
                known.url = url;
            }
            return;
        }
        if self.ws_evicted.contains_key(&id) {
            return;
        }
        if self.ws_connections.len() >= MAX_WS_CONNECTIONS {
            let known = self.ws_connections.keys_oldest_first().cloned().collect();
            self.forget_ws_connection(known);
        }
        let connection = WsConnection {
            url,
            ..Default::default()
        };
        self.ws_connections.insert(id, connection);
    }

    /// Forgets the WebSocket connection of `ids` (oldest first) that ended
    /// first, or the oldest when all are open, with its frames, and counts it:
    /// the oldest of all may be the one in use, and what it got since was lost.
    fn forget_ws_connection(&mut self, ids: Vec<String>) {
        let ended = |id: &&String| self.ws_connections.get(*id).is_some_and(|c| c.ended());
        let Some(id) = ids.iter().find(ended).or(ids.first()).cloned() else {
            return;
        };
        let connection = self.ws_connections.remove(&id);
        let frames = self.ws_frames.remove(&id).unwrap_or_default();
        let earlier = match &connection {
            Some(connection) => connection.earlier_page,
            None => frames.iter().all(|frame| frame.earlier_page),
        };
        self.ws_connections_left_out.add(earlier);
        self.ws_frames_left_out.remove(&id);
        self.ws_evicted.insert(id, ());
    }

    /// The URL of the WebSocket connection `id` (empty when unknown).
    pub(crate) fn ws_url(&self, id: &str) -> String {
        self.ws_connections
            .get(id)
            .map(|c| c.url.clone())
            .unwrap_or_default()
    }

    /// Learns what Chrome's `timestamp`s count from, from an event that
    /// gives its `wallTime` too: the last one counts, as the computer's
    /// clock may be set, and the monotonic one stops while it sleeps.
    pub(crate) fn learn_clock(&mut self, params: &serde_json::Value) {
        let seconds = |key: &str| params.get(key).and_then(serde_json::Value::as_f64);
        if let (Some(wall), Some(stamp)) = (seconds("wallTime"), seconds("timestamp")) {
            self.chrome_epoch = Some((wall - stamp) * 1000.0);
        }
    }

    /// When the Chrome event `params` happened (Unix time, ms): its own
    /// `timestamp`, not when the server reads it, which a burst delays.
    /// Before any event told what the stamps count from (a socket older
    /// than the connection to the browser), this one is taken as just
    /// happened.
    pub(crate) fn event_time(&mut self, params: &serde_json::Value) -> f64 {
        let now = now_ms();
        let stamp = params.get("timestamp").and_then(serde_json::Value::as_f64);
        let Some(stamp) = stamp.map(|seconds| seconds * 1000.0) else {
            return now;
        };
        stamp + *self.chrome_epoch.get_or_insert(now - stamp)
    }

    /// Records that the WebSocket connection `id` opened at `at`.
    pub(crate) fn open_ws_connection(&mut self, id: &str, at: f64) {
        if let Some(connection) = self.ws_connections.get_mut(id) {
            connection.open_at(at);
        }
    }

    /// Records that the WebSocket connection `id` closed. The first close
    /// counts (a second session may deliver the same event later), unless
    /// it was told by the close frames only (#178): then only its time
    /// stays, the browser's stamp of those frames.
    pub(crate) fn close_ws_connection(&mut self, id: &str, close: WsClose) {
        let Some(connection) = self.ws_connections.get_mut(id) else {
            return;
        };
        if connection.closed_at.is_some() && !connection.closing.inferred {
            return;
        }
        connection.closing.inferred = false;
        if connection.closed_at.is_none() {
            connection.close_at(close.at);
        }
        connection.close_code = close.code;
        connection.close_reason = close.reason;
        connection.was_clean = close.was_clean;
    }

    /// The page that opened the WebSocket connections is gone (#154): they
    /// are an earlier page's, and those still open are closed, for
    /// `reason`.
    pub(crate) fn close_open_ws_connections(&mut self, reason: &str) {
        let at = now_ms();
        self.note_earlier_ws_connections(|_| false);
        let open = self.ws_connections.values_mut();
        for connection in open.filter(|c| c.earlier_page && c.closed_at.is_none()) {
            connection.close_at(at);
            connection.close_reason = Some(reason.to_string());
        }
    }

    /// The tab shows another page: the WebSocket connections known and their
    /// frames are an earlier page's, but those `own` says are its own. A
    /// service worker's open one goes on: only its frames so far are (#436).
    /// So are those of a connection Chrome tells by its frames alone, open
    /// before the server attached to the browser.
    pub(crate) fn note_earlier_ws_connections(&mut self, own: impl Fn(&str) -> bool) {
        let told = self.ws_connections.keys().chain(self.ws_frames.keys());
        let earlier: Vec<String> = told.filter(|id| !own(id)).cloned().collect();
        for id in &earlier {
            if let Some(connection) = self.ws_connections.get_mut(id) {
                connection.earlier_page |= connection.ended() || !connection.of_service_worker;
            }
            for frame in self.ws_frames.get_mut(id).into_iter().flatten() {
                frame.earlier_page = true;
            }
            if let Some(left_out) = self.ws_frames_left_out.get_mut(id) {
                left_out.shown = 0;
            }
        }
        self.ws_connections_left_out.shown = 0;
    }

    /// Notes that the service worker whose Chrome target is `worker` opened
    /// the WebSocket connection `id` (#436).
    pub(crate) fn give_ws_connection_to_worker(&mut self, id: &str, worker: &str) {
        self.place_ws_connection(id, &[worker.to_string()]);
        if let Some(connection) = self.ws_connections.get_mut(id) {
            connection.of_service_worker = true;
        }
    }

    /// Notes the frames of another origin (Chrome target ids, outermost
    /// first) the WebSocket connection `id` lives in (#167).
    pub(crate) fn place_ws_connection(&mut self, id: &str, frames: &[String]) {
        if let Some(connection) = self.ws_connections.get_mut(id)
            && connection.frames.is_empty()
        {
            connection.frames = frames.to_vec();
        }
    }

    /// Closes, for `reason`, the WebSocket connections still open that live
    /// in the frame of another origin whose target is `frame`, or in a
    /// frame nested in it: it went away, and Chrome reports no close for
    /// them (#167).
    pub(crate) fn close_ws_connections_in(&mut self, frame: &str, reason: &str) {
        let at = now_ms();
        let open = self.ws_connections.values_mut();
        for connection in open.filter(|c| c.closed_at.is_none()) {
            if connection.frames.iter().any(|f| f == frame) {
                connection.close_at(at);
                connection.close_reason = Some(reason.to_string());
                // The tab left the pages the worker serves.
                connection.earlier_page |= connection.of_service_worker;
            }
        }
    }

    /// Forgets the WebSocket connection `id` once a clear returned its close
    /// and none of its frames is left (#337).
    pub(crate) fn forget_cleared_ws_connection(&mut self, id: &str) {
        let id = id.to_string();
        let cleared = self
            .ws_connections
            .get(&id)
            .is_some_and(|c| c.cleared == WsCleared::Close);
        let frames = self.ws_frames.get(&id);
        if cleared && frames.is_none_or(std::collections::VecDeque::is_empty) {
            self.ws_frames.remove(&id);
            self.ws_frames_left_out.remove(&id);
            self.ws_connections.remove(&id);
        }
    }

    /// Records why a frame of the WebSocket connection `id` failed (the
    /// first error counts).
    pub(crate) fn fail_ws_connection(&mut self, id: &str, error: &str) {
        if let Some(connection) = self.ws_connections.get_mut(id) {
            connection.error.get_or_insert_with(|| error.to_string());
        }
    }

    /// Keeps a frame of the WebSocket connection `id`, unless the
    /// connection was forgotten beyond the cap (#176). A frame may come
    /// before its connection (Firefox, #158).
    pub(crate) fn push_ws_frame(&mut self, id: String, mut frame: WebSocketFrame) {
        if self.ws_evicted.contains_key(&id) {
            return;
        }
        if let Some(connection) = self.ws_connections.get_mut(&id) {
            frame.at = connection.frame_at(frame.at);
            frame.earlier_page = connection.earlier_page;
        }
        if !self.ws_frames.contains_key(&id) {
            if self.ws_frames.len() >= MAX_WS_CONNECTIONS {
                let known = self.ws_frames.keys_oldest_first().cloned().collect();
                self.forget_ws_connection(known);
            }
            self.ws_frames
                .insert(id.clone(), std::collections::VecDeque::new());
        }
        if let Some(frames) = self.ws_frames.get_mut(&id) {
            frames.push_back(frame);
            if frames.len() > MAX_WS_FRAMES_PER_CONNECTION
                && let Some(oldest) = frames.pop_front()
            {
                let left_out = self.ws_frames_left_out.entry(id).or_default();
                left_out.add(oldest.earlier_page);
            }
        }
    }

    /// What a reply that lists the requests says of those the log left out, of
    /// the current navigation alone (`current_only`) or of all it keeps; a
    /// `clear` told of them (`clear`).
    pub(crate) fn tell_requests_left_out(
        &mut self,
        current_only: bool,
        clear: bool,
    ) -> Option<String> {
        let wanted = self.wanted_buckets(current_only);
        let mut count = 0;
        for bucket in self.navigations.iter_mut().take(wanted) {
            count += bucket.left_out;
            if clear {
                bucket.left_out = 0;
            }
        }
        let kept = format!("the newest {MAX_REQUESTS_PER_NAVIGATION} of each navigation");
        crate::util::bounded::left_out(count, "request(s)", &kept)
    }

    /// What a reply that lists the WebSocket frames of the connections whose
    /// URL `listed` takes says of the frames and connections the log left out,
    /// of the page shown alone (`current_only`) or of every one; a `clear` told
    /// of them (`clear`).
    pub(crate) fn tell_ws_left_out(
        &mut self,
        listed: impl Fn(&str) -> bool,
        current_only: bool,
        clear: bool,
    ) -> Vec<String> {
        let connections = self.ws_connections_left_out.count(current_only);
        let of = |id: &String| {
            let url = self.ws_url(id);
            let frames = || self.ws_frames.get(id).and_then(|frames| frames.front());
            match url.is_empty() {
                true => frames().map(|frame| frame.url.clone()).unwrap_or_default(),
                false => url,
            }
        };
        let told: Vec<(String, u64)> = self
            .ws_frames_left_out
            .iter()
            .filter(|(id, _)| listed(&of(id)))
            .map(|(id, left_out)| (id.clone(), left_out.count(current_only)))
            .filter(|(_, count)| *count > 0)
            .collect();
        if clear {
            self.ws_connections_left_out = self.ws_connections_left_out.told(current_only);
            for (id, _) in &told {
                if let Some(left_out) = self.ws_frames_left_out.get_mut(id) {
                    *left_out = left_out.told(current_only);
                }
            }
        }
        let kept = format!("the newest {MAX_WS_FRAMES_PER_CONNECTION} of each connection");
        let frames = told.iter().filter_map(|(id, count)| {
            crate::util::bounded::left_out(*count, &format!("WebSocket frame(s) of {id}"), &kept)
        });
        let kept = format!("{MAX_WS_CONNECTIONS}, the open ones the longest");
        let connections =
            crate::util::bounded::left_out(connections, "WebSocket connection(s)", &kept);
        frames.chain(connections).collect()
    }

    pub(crate) fn iter_all(&self) -> std::collections::HashMap<String, NetworkRequest> {
        let mut all = std::collections::HashMap::new();
        for bucket in self.listed().rev() {
            for (id, req) in &bucket.requests {
                all.insert(id.clone(), req.clone());
            }
        }
        all
    }

    /// The ids of the logged requests, oldest first (`current_only`: of
    /// the current navigation).
    pub(crate) fn ordered_ids(&self, current_only: bool) -> Vec<String> {
        let wanted = self.wanted_buckets(current_only);
        let buckets = self.navigations.iter().take(wanted).rev();
        buckets
            .flat_map(|bucket| bucket.order.iter().cloned())
            .collect()
    }

    /// The ids of every logged request.
    pub(crate) fn known_ids(&self) -> std::collections::HashSet<String> {
        self.navigations
            .iter()
            .flat_map(|bucket| bucket.requests.keys().cloned())
            .collect()
    }

    /// The requests not in `known`, the browser's own left out: `(how
    /// many, how many still loading)`.
    pub(crate) fn new_since(&self, known: &std::collections::HashSet<String>) -> (usize, usize) {
        let new = self
            .navigations
            .iter()
            .flat_map(|bucket| bucket.requests.iter())
            .filter(|(id, _)| !known.contains(*id));
        let new = new.filter(|(_, request)| request.made_by == MadeBy::Page);
        new.fold((0, 0), |(seen, loading), (_, request)| {
            let open = !request.finished && !request.received.arrived && request.error.is_none();
            (seen + 1, loading + usize::from(open))
        })
    }

    /// The current document's requests (see [`Self::current_buckets`]).
    pub(crate) fn iter_current(&self) -> std::collections::HashMap<String, NetworkRequest> {
        let current = self.navigations.iter().take(self.current_buckets());
        current
            .flat_map(|bucket| bucket.requests.iter())
            .map(|(id, request)| (id.clone(), request.clone()))
            .collect()
    }

    pub(crate) fn current_ids(&self) -> std::collections::HashSet<String> {
        let current = self.navigations.iter().take(self.current_buckets());
        current
            .flat_map(|bucket| bucket.requests.keys().cloned())
            .collect()
    }

    /// Forgets the requests `ids` (a `clear` that returned them).
    pub(crate) fn remove_requests<'a>(&mut self, ids: impl Iterator<Item = &'a String>) {
        let ids: std::collections::HashSet<&String> = ids.collect();
        for bucket in &mut self.navigations {
            bucket.requests.retain(|id, _| !ids.contains(id));
            bucket.order.retain(|id| !ids.contains(id));
        }
    }
}

#[derive(Clone, Debug, ::serde::Serialize, ::serde::Deserialize)]
pub struct CustomEvent {
    pub method: String,
    pub params: serde_json::Value,
    pub timestamp: String,
}

#[derive(Default)]
pub(crate) struct CustomState {
    pub events: std::collections::VecDeque<CustomEvent>,
    /// How many the full buffer left out for newer ones since a `clear` told
    /// it.
    pub left_out: u64,
    pub active_domains: std::collections::HashSet<String>,
    pub handles: cdp_domains::event_pump::ListenerHandles,
    /// On Chrome, held while the agent's own `Fetch` answers the logins of
    /// the tab's requests (#393).
    pub logins: Option<cdp_domains::fetch::unseen_logins::Aside>,
}

pub(crate) const MIN_SUPPORTED_CHROME_MAJOR: u32 = 120;

#[derive(Clone, Debug, Default, ::serde::Serialize, ::serde::Deserialize)]
pub struct BrowserVersion {
    pub product: Option<String>,
    pub revision: Option<String>,
    pub protocol_version: Option<String>,
    pub js_version: Option<String>,
}

/// A tool's text for a protocol reply: `prefix` then the reply's `result` as
/// pretty JSON (chrome-debug-mcp printed the Rust `Debug` of the whole
/// message, unreadable for agents and tied to CDP; specs D24).
pub(crate) fn reply_text(prefix: &str, reply: &cdp_browser_lite::WsResponse) -> String {
    let empty = serde_json::json!({});
    let body =
        serde_json::to_string_pretty(reply.result.as_ref().unwrap_or(&empty)).unwrap_or_default();
    if prefix.is_empty() {
        body
    } else {
        format!("{prefix}\n{body}")
    }
}

/// Parses a tool's arguments into its argument struct.
pub(crate) fn parse_args<T: serde::de::DeserializeOwned>(
    params: CallToolRequestParams,
) -> std::result::Result<T, CallToolError> {
    let value = serde_json::Value::Object(params.arguments.unwrap_or_default());
    serde_json::from_value(value).map_err(|e| CallToolError::from_message(e.to_string()))
}

/// The CDP target of `instance_id` / `tab_id` (defaults: the default
/// instance, its active tab).
pub(crate) async fn resolve_target(
    handler: &McpHandler,
    instance_id: Option<String>,
    tab_id: Option<String>,
) -> std::result::Result<cdp_domains::cdp_target::CdpTarget, CallToolError> {
    // Two statements: the error type is not `Send` across an await.
    let session = handler.session(instance_id).await?;
    session.target(tab_id).await
}

/// The `instance_id` / `tab_id` pair every tool accepts (other fields of the
/// arguments are ignored when parsing into this).
#[derive(Debug, Default, serde::Deserialize)]
pub(crate) struct TargetArgs {
    pub(crate) instance_id: Option<String>,
    pub(crate) tab_id: Option<String>,
}

/// Sends one command; a failure becomes `"<failure>: <error>"` (a command a
/// dialog interrupted gives the dialog's message alone).
pub(crate) async fn send_or(
    target: &cdp_domains::cdp_target::CdpTarget,
    method: &str,
    params: serde_json::Value,
    failure: &str,
) -> std::result::Result<cdp_browser_lite::WsResponse, CallToolError> {
    target
        .send_raw_command(method, params)
        .await
        .map_err(|e| CallToolError::from_message(cdp_failure(failure, &e)))
}

/// A CDP error as the agent reads it: `"<failure>: <error text>"`, or the
/// message alone for a command something interrupted (a JavaScript dialog,
/// a debugger pause, a crash or a closing tab).
pub(crate) fn cdp_failure(failure: &str, error: &cdp_browser_lite::CdpError) -> String {
    match error {
        cdp_browser_lite::CdpError::ProtocolError { message, .. }
            if dialogs::interrupted(error) =>
        {
            message.clone()
        }
        cdp_browser_lite::CdpError::Disconnected => format!(
            "{failure}: the DevTools connection to Chrome dropped. A reply over 256 MB (a huge evaluate_js result, page, script or response body) closes it: keep results small (slice strings, query the DOM). The next call reconnects; tab ids are re-assigned (call list_tabs)."
        ),
        other => format!("{failure}: {other}"),
    }
}

/// [`send_or`] for a step of an input action, unless the page blocks
/// before it answers (a dialog its handlers opened, a pause): then what
/// blocked it, as the step's effect still comes once the page runs again.
pub(crate) async fn send_unless_blocked(
    target: &cdp_domains::cdp_target::CdpTarget,
    method: &str,
    params: serde_json::Value,
) -> std::result::Result<interruption::Blockable<cdp_browser_lite::WsResponse>, CallToolError> {
    unless_blocked(target.send_interruptible(method, params).await)
}

/// The outcome of a command of an input action, or what blocked the page
/// before it answered.
pub(crate) fn unless_blocked(
    outcome: std::result::Result<
        cdp_browser_lite::CdpResult<cdp_browser_lite::WsResponse>,
        interruption::Interruption,
    >,
) -> std::result::Result<interruption::Blockable<cdp_browser_lite::WsResponse>, CallToolError> {
    match outcome {
        Ok(Ok(reply)) => Ok(Ok(reply)),
        Ok(Err(e)) => Err(CallToolError::from_message(cdp_failure("CDP Error", &e))),
        Err(blocked) => Ok(Err(blocked)),
    }
}

/// [`snippet_value`] unless the page blocks before it answers (see
/// [`send_unless_blocked`]): the snippet runs to its end once the page
/// runs again.
pub(crate) async fn snippet_unless_blocked(
    target: &cdp_domains::cdp_target::CdpTarget,
    expression: &str,
) -> std::result::Result<interruption::Blockable<serde_json::Value>, CallToolError> {
    let params = serde_json::json!({"expression": expression, "returnByValue": true});
    match unless_blocked(target.evaluate_own_interruptible(params).await)? {
        Ok(reply) => snippet_outcome(reply.result.unwrap_or_default()).map(Ok),
        Err(blocked) => Ok(Err(blocked)),
    }
}

/// The value of a `util::js` snippet, evaluated by value in the world the
/// server has in the page (`CdpTarget::evaluate_own`). A thrown exception, such
/// as the `SyntaxError` of an invalid selector, is an error with its message
/// rather than a missing value.
pub(crate) async fn snippet_value(
    target: &cdp_domains::cdp_target::CdpTarget,
    expression: &str,
) -> std::result::Result<serde_json::Value, CallToolError> {
    let params = serde_json::json!({"expression": expression, "returnByValue": true});
    let reply = snippet_reply(target, params).await?;
    snippet_outcome(reply.result.unwrap_or_default())
}

/// The `Runtime.evaluate` params of `expression`, which reads something among
/// the scripts of the page. What they throw to it (a getter of theirs) is for
/// it to catch, not for the debugger to pause at: hence `silent` (#460). Chrome
/// lists nothing of what such a call throws, so what acts on the page, whose
/// errors the console must show, is not run so.
pub(crate) fn page_read(expression: &str) -> serde_json::Value {
    serde_json::json!({"expression": expression, "returnByValue": true, "silent": true})
}

/// The value of `expression` evaluated among the scripts of the page
/// ([`page_read`]): for the little that only they are told, by a page or by
/// Chrome.
pub(crate) async fn page_value(
    target: &cdp_domains::cdp_target::CdpTarget,
    expression: &str,
) -> std::result::Result<serde_json::Value, CallToolError> {
    let params = page_read(expression);
    let reply = send_or(target, "Runtime.evaluate", params, "CDP Error").await?;
    snippet_outcome(reply.result.unwrap_or_default())
}

/// The reply to a snippet evaluated as `params` say (`CdpTarget::evaluate_own`),
/// a failure as [`send_or`] gives it.
pub(crate) async fn snippet_reply(
    target: &cdp_domains::cdp_target::CdpTarget,
    params: serde_json::Value,
) -> std::result::Result<cdp_browser_lite::WsResponse, CallToolError> {
    let reply = target.evaluate_own(params).await;
    reply.map_err(|e| CallToolError::from_message(cdp_failure("CDP Error", &e)))
}

/// A tool's arguments and the Chrome target they address (`ids` reads its
/// `instance_id` and `tab_id`, `at` the selector that decides the frame it
/// acts in, see [`resolve_target_at`]).
pub(crate) async fn args_and_target<T: serde::de::DeserializeOwned>(
    params: CallToolRequestParams,
    handler: &McpHandler,
    ids: impl Fn(&T) -> (Option<String>, Option<String>),
    at: impl Fn(&T) -> Option<String>,
) -> std::result::Result<(T, cdp_domains::cdp_target::CdpTarget), CallToolError> {
    let args: T = parse_args(params)?;
    let (instance_id, tab_id) = ids(&args);
    let selector = at(&args);
    let target = resolve_target_at(handler, instance_id, tab_id, selector.as_deref()).await?;
    Ok((args, target))
}

/// The target of a call acting on the element `at` names: the tab's, or,
/// when `at` is inside a frame of another origin (`f2e5`, `f2 >>> css`),
/// the tab entered into that frame. A bare frame (`f2`) is no element.
pub(crate) async fn resolve_target_at(
    handler: &McpHandler,
    instance_id: Option<String>,
    tab_id: Option<String>,
    at: Option<&str>,
) -> std::result::Result<cdp_domains::cdp_target::CdpTarget, CallToolError> {
    let inside = at.and_then(frames::in_frame);
    if let (Some(inside), Some(selector)) = (&inside, at) {
        inside.element(selector)?;
    }
    resolve_target_in(handler, instance_id, tab_id, inside.map(|i| i.frame)).await
}

/// The target of a call in frame `frame` of the tab (`None`: its page).
pub(crate) async fn resolve_target_in(
    handler: &McpHandler,
    instance_id: Option<String>,
    tab_id: Option<String>,
    frame: Option<usize>,
) -> std::result::Result<cdp_domains::cdp_target::CdpTarget, CallToolError> {
    // Two statements: the error type is not `Send` across an await.
    let session = handler.session(instance_id).await?;
    let target = session.target(tab_id).await?;
    match frame {
        None => Ok(target),
        Some(number) => {
            cdp_domains::frame_scope::enter_frame(target, &session.frames, number).await
        }
    }
}

/// A tool that evaluates one shared `util::js` snippet in the page and
/// answers from its value, the same on every browser (`scroll`,
/// `snapshot`): on Chrome its whole handler is [`handle_snippet_tool`].
pub(crate) trait SnippetTool: serde::de::DeserializeOwned {
    /// The instance and tab it addresses.
    fn target_args(&self) -> TargetArgs;
    /// Why the arguments make no sense, checked before any browser work.
    fn check(&self) -> std::result::Result<(), CallToolError> {
        Ok(())
    }
    /// The selector that decides the frame it runs in (see
    /// [`resolve_target_at`]).
    fn at(&self) -> Option<&str> {
        None
    }
    /// The snippet.
    fn snippet(&self) -> String;
    /// The reply from the snippet's value.
    fn answer(
        &self,
        outcome: &serde_json::Value,
    ) -> std::result::Result<CallToolResult, CallToolError>;
}

/// The Chrome handler of a [`SnippetTool`].
pub(crate) async fn handle_snippet_tool<T: SnippetTool>(
    params: CallToolRequestParams,
    handler: &McpHandler,
) -> std::result::Result<CallToolResult, CallToolError> {
    let args: T = parse_args(params)?;
    args.check()?;
    let ids = args.target_args();
    let target = resolve_target_at(handler, ids.instance_id, ids.tab_id, args.at()).await?;
    let outcome = snippet_value(&target, &args.snippet()).await?;
    args.answer(&outcome)
}

/// The value of a snippet's `Runtime.evaluate` result, or the exception it
/// threw as an error (its first line).
pub(crate) fn snippet_outcome(
    result: serde_json::Value,
) -> std::result::Result<serde_json::Value, CallToolError> {
    if let Some(details) = result.get("exceptionDetails") {
        let thrown = details
            .pointer("/exception/description")
            .or_else(|| details.get("text"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("exception");
        let first_line = thrown.lines().next().unwrap_or(thrown);
        let first_line = crate::util::past_fields::as_thrown(first_line);
        return Err(CallToolError::from_message(first_line));
    }
    Ok(result.pointer("/result/value").cloned().unwrap_or_default())
}

/// `Browser.getVersion`, or `None` when it fails.
async fn read_browser_version(client: &CdpClient) -> Option<BrowserVersion> {
    let reply = client
        .send_raw_command("Browser.getVersion", cdp_browser_lite::NoParams)
        .await
        .ok()?;
    let result = reply.result?;
    let field = |name: &str| result.get(name).and_then(|v| v.as_str()).map(String::from);
    Some(BrowserVersion {
        product: field("product"),
        revision: field("revision"),
        protocol_version: field("protocolVersion"),
        js_version: field("jsVersion"),
    })
}

/// Why a tool finds no tab to act on, on both browsers (ISSUE-101: on
/// Chrome, once its last tab was closed, it said only that no Chrome target
/// was found).
pub(crate) const NO_TAB_OPEN: &str = "No tab is open in this instance: open one with open_tab.";

/// The error of a session connection that failed with `error` on a browser
/// with `pages` pages (`None`: unknown): with none, [`NO_TAB_OPEN`].
fn connect_failure(error: &str, pages: Option<usize>) -> String {
    match pages {
        Some(0) => NO_TAB_OPEN.to_string(),
        _ => format!("Failed to connect to Chrome: {error}"),
    }
}

pub(crate) fn parse_chrome_major(product: &str) -> Option<u32> {
    let prefix = if product.starts_with("HeadlessChrome/") {
        "HeadlessChrome/"
    } else if product.starts_with("Chrome/") {
        "Chrome/"
    } else {
        return None;
    };

    let rest = &product[prefix.len()..];
    let major_str = rest.split('.').next()?;
    major_str.parse::<u32>().ok()
}

/// The error of a call on an instance whose browser died (crashed, killed
/// or closed from outside): its tabs are gone and nothing is relaunched
/// behind the agent's back.
pub(crate) const BROWSER_GONE: &str = "The browser of this instance closed or crashed, and its tabs are gone. Call 'restart_browser' for this instance to start a new one (or 'close_instance' to drop the instance).";

/// How long the first call on a fresh connection waits for the browser's
/// page to register as a tab (target discovery runs in the background).
const FIRST_TAB_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// How long the first observation call waits for replayed events.
const REPLAY_SETTLE: std::time::Duration = std::time::Duration::from_millis(200);

/// The active tab of `tabs` as a target, once one is registered, polling
/// until `limit`.
async fn wait_for_active_tab(
    tabs: &std::sync::RwLock<chrome_instance::tab_registry::TabRegistry>,
    limit: std::time::Duration,
) -> Option<cdp_domains::cdp_target::CdpTarget> {
    let deadline = tokio::time::Instant::now() + limit;
    loop {
        {
            let registry = crate::util::sync::read(tabs);
            let active = registry.active_tab_id.as_ref();
            if let Some(entry) = active.and_then(|id| registry.tabs.get(id)) {
                let target = cdp_domains::cdp_target::CdpTarget::tab(entry.tab.clone());
                return Some(target.with_debugger(entry.debugger_state.clone()));
            }
        }
        if tokio::time::Instant::now() >= deadline {
            return None;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// `fn <field>(&self, tab_id)`: the tab's copy of a per-domain state, or the
/// session-level one when no tab is registered (same field name in both).
macro_rules! state_accessor {
    ($field:ident, $ty:ty) => {
        pub(crate) fn $field(
            &self,
            tab_id: Option<String>,
        ) -> std::result::Result<Arc<Mutex<$ty>>, CallToolError> {
            self.tab_or_fallback_state(tab_id, |e| e.$field.clone(), |s| s.$field.clone())
        }
    };
}

pub(crate) struct BrowserSession {
    pub(crate) client: Arc<Mutex<Option<CdpClient>>>,
    pub(crate) debugger_state: Arc<Mutex<DebuggerState>>,
    pub(crate) network_state: Arc<Mutex<NetworkState>>,
    pub(crate) log_state: Arc<Mutex<cdp_domains::log::LogState>>,
    pub(crate) tracing_state: Arc<Mutex<cdp_domains::tracing::TracingState>>,
    pub(crate) custom_state: Arc<Mutex<CustomState>>,
    pub(crate) webmcp_state: Arc<Mutex<cdp_domains::webmcp::WebmcpState>>,
    pub(crate) dialog_state: Arc<Mutex<dialogs::DialogState>>,
    pub(crate) route_state: Arc<Mutex<routes::RouteState>>,
    /// What `emulate` set on the session-level page so far.
    pub(crate) emulation_state: Arc<Mutex<cdp_domains::page::emulate::Emulation>>,
    /// The session-level page's init script.
    pub(crate) init_script_state: Arc<Mutex<init_script::InitScript>>,
    /// The session-level page's virtual authenticator (none: the tool
    /// needs a tab).
    pub(crate) webauthn_state: Arc<Mutex<cdp_domains::webauthn::WebauthnState>>,
    pub(crate) chrome_manager: Arc<Mutex<dyn chrome_instance::ChromeManager>>,
    pub(crate) tabs: Arc<std::sync::RwLock<chrome_instance::tab_registry::TabRegistry>>,
    /// The listeners of the browser-level connection (downloads, tabs).
    pub(crate) session_listeners: Arc<Mutex<cdp_domains::event_pump::ListenerHandles>>,
    /// The listeners of the session-level page connection, which feed the
    /// fallback states until the page is a registered tab (see
    /// `retire_fallback_page`).
    fallback_listeners: Arc<Mutex<cdp_domains::event_pump::ListenerHandles>>,
    pub(crate) browser_version: Arc<Mutex<Option<BrowserVersion>>>,
    pub(crate) enable_webmcp: bool,
    /// Proxy-auth handler task per target (`None` = the session-level page),
    /// so enabling it again replaces the previous handler instead of stacking.
    pub(crate) proxy_auth_tasks: cdp_domains::fetch::ProxyAuthTasks,
    /// Set when a fresh connection started target discovery and no call has
    /// waited for the browser's page to register as a tab yet.
    first_tab_pending: std::sync::atomic::AtomicBool,
    /// Set while the session-level connection feeds the fallback states;
    /// turned off once a tab is registered (see `retire_fallback_page`).
    fallback_page: std::sync::atomic::AtomicBool,
    /// The frames of another origin `snapshot` read, and the ref numbering,
    /// per tab (`frames`); the tab registry drops a closed tab's (#273).
    pub(crate) frames: Arc<frames::FrameTables>,
    /// The files the instance's pages downloaded, and where (#77).
    pub(crate) downloads: Arc<Mutex<downloads::DownloadState>>,
    /// The browser connection the tabs' `Fetch` sessions run over, made on
    /// first use (see [`Self::fetch_client`]).
    fetch_connection: Arc<Mutex<Option<cdp_browser_lite::BrowserClient>>>,
    /// Closes the logins a headless Chrome of the server's asks nobody for
    /// (#393).
    unseen_logins: Mutex<Option<cdp_domains::fetch::unseen_logins::UnseenLogins>>,
    /// The instance's mouse and keyboard, held by one input action at a
    /// time (see `registry::input_turn`, #254).
    pub(crate) input: Arc<Mutex<()>>,
    /// The browser's trace, held to its end by the call that records it:
    /// Chrome records one at a time, whichever tab asks (#456).
    pub(crate) trace: Arc<Mutex<()>>,
}

impl BrowserSession {
    /// A browser connection of the instance's own for `Fetch` (mocked
    /// routes, proxy authentication), made on first use: its events are
    /// only those of the sessions attached through it, so a burst of paused
    /// requests does not wait behind every other event of the browser.
    /// `None` when the manager cannot make one (a test double).
    pub(crate) async fn fetch_client(&self) -> Option<cdp_browser_lite::BrowserClient> {
        let mut cached = self.fetch_connection.lock().await;
        if let Some(client) = cached.as_ref() {
            return Some(client.clone());
        }
        let made = self.chrome_manager.lock().await.own_browser_client().await;
        match made {
            Ok(client) => {
                *cached = Some(client.clone());
                Some(client)
            }
            Err(e) => {
                tracing::debug!(error = %e, "no browser connection of its own for Fetch");
                None
            }
        }
    }

    /// The MCP id of the tab a call addresses: `tab_id`, else the active
    /// tab (`None` when no tab is registered yet).
    pub(crate) fn tab_id_of(&self, tab_id: Option<&str>) -> Option<String> {
        match tab_id {
            Some(id) => Some(id.to_string()),
            None => crate::util::sync::read(&self.tabs).active_tab_id.clone(),
        }
    }

    /// The browser context the tab `target` is isolated in (#384); `None`
    /// for the browser's own. Told by the target the call acts on: another
    /// call may have made another tab the active one meanwhile.
    pub(crate) fn context_of(&self, target: &cdp_domains::cdp_target::CdpTarget) -> Option<String> {
        let shown = target.page_tab()?.target_id();
        let registry = crate::util::sync::read(&self.tabs);
        let mut tabs = registry.tabs.values();
        let tab = tabs.find(|tab| tab.tab.target_id() == shown)?;
        tab.context.clone()
    }

    /// A session with empty per-domain states, launched lazily by `chrome_manager`.
    pub(crate) fn new(
        chrome_manager: Arc<Mutex<dyn chrome_instance::ChromeManager>>,
        webmcp: cdp_domains::webmcp::WebmcpAvailability,
        enable_webmcp: bool,
    ) -> Self {
        let webmcp_state = cdp_domains::webmcp::WebmcpState {
            availability: webmcp,
            ..Default::default()
        };
        let tabs = chrome_instance::tab_registry::TabRegistry::new(MAX_TABS);
        let frames = tabs.frames.clone();
        Self {
            client: Arc::new(Mutex::new(None)),
            debugger_state: Default::default(),
            network_state: Default::default(),
            log_state: Default::default(),
            tracing_state: Default::default(),
            custom_state: Default::default(),
            webmcp_state: Arc::new(Mutex::new(webmcp_state)),
            dialog_state: Default::default(),
            route_state: Default::default(),
            emulation_state: Default::default(),
            init_script_state: Default::default(),
            webauthn_state: Default::default(),
            chrome_manager,
            tabs: Arc::new(std::sync::RwLock::new(tabs)),
            session_listeners: Default::default(),
            fallback_listeners: Default::default(),
            browser_version: Default::default(),
            proxy_auth_tasks: Default::default(),
            enable_webmcp,
            first_tab_pending: Default::default(),
            fallback_page: Default::default(),
            frames,
            downloads: Default::default(),
            fetch_connection: Default::default(),
            unseen_logins: Default::default(),
            input: Default::default(),
            trace: Default::default(),
        }
    }

    /// The session saving its downloads in `root` (`--downloads-dir`'s
    /// folder of the instance) when given.
    pub(crate) fn with_downloads_root(self, root: Option<std::path::PathBuf>) -> Self {
        Self {
            downloads: Arc::new(Mutex::new(downloads::DownloadState::with_root(root))),
            ..self
        }
    }

    /// Resets the cached CDP client and clears the tab registry so that the
    /// next tool call reconnects to a freshly launched Chrome instance.
    pub(crate) async fn reset_connection_state(&self) {
        *self.client.lock().await = None;
        *self.fetch_connection.lock().await = None;
        *self.unseen_logins.lock().await = None;
        *self.session_listeners.lock().await = cdp_domains::event_pump::ListenerHandles::default();
        *self.fallback_listeners.lock().await = cdp_domains::event_pump::ListenerHandles::default();
        *self.browser_version.lock().await = None;
        self.first_tab_pending
            .store(false, std::sync::atomic::Ordering::SeqCst);
        self.fallback_page
            .store(false, std::sync::atomic::Ordering::SeqCst);
        self.proxy_auth_tasks.lock().await.clear();
        *self.route_state.lock().await = Default::default();
        *self.init_script_state.lock().await = Default::default();
        cdp_domains::custom::clear_custom_listeners(&self.custom_state).await;
        crate::util::sync::write(&self.tabs).clear();
        // A relaunched browser may have another profile (#77).
        self.downloads.lock().await.reset();
    }

    /// Returns the browser-level CDP client used for tab management.
    pub(crate) async fn browser_client(
        &self,
    ) -> std::result::Result<cdp_browser_lite::BrowserClient, CallToolError> {
        let manager = self.chrome_manager.lock().await;
        manager.browser_client().await.map_err(|e| {
            CallToolError::from_message(format!("Failed to obtain browser client: {}", e))
        })
    }

    pub(crate) async fn get_or_connect(
        &self,
    ) -> std::result::Result<tokio::sync::MutexGuard<'_, Option<CdpClient>>, CallToolError> {
        // First ensure instance is running
        {
            let mut manager = self.chrome_manager.lock().await;
            manager.ensure_instance().await.map_err(|e| {
                CallToolError::from_message(format!(
                    "Failed to ensure Chrome instance: {}",
                    chrome_instance::launch::describe_launch_failure(&e.to_string())
                ))
            })?;
        }

        let mut client_lock = self.client.lock().await;
        if client_lock.is_none() {
            let client_res = {
                let manager = self.chrome_manager.lock().await;
                manager.client().await
            };
            let client = match client_res.map_err(|e| e.to_string()) {
                Ok(client) => client,
                Err(e) => {
                    drop(client_lock);
                    let pages = self.page_count().await;
                    return Err(CallToolError::from_message(connect_failure(&e, pages)));
                }
            };
            self.prepare_client(&client).await;
            *client_lock = Some(client);
        }
        Ok(client_lock)
    }

    /// How many pages the browser has (`None` when it cannot be asked).
    pub(crate) async fn page_count(&self) -> Option<usize> {
        let browser = self
            .chrome_manager
            .lock()
            .await
            .browser_client()
            .await
            .ok()?;
        browser.list_tabs().await.ok().map(|pages| pages.len())
    }

    /// First use of a session-level client: enable the domains, read the
    /// version, start the listeners. The order matters (see each step).
    async fn prepare_client(&self, client: &CdpClient) {
        for domain in FALLBACK_DOMAINS.into_iter().filter(|d| *d != "Debugger") {
            let _ = client
                .send_raw_command(&format!("{domain}.enable"), cdp_browser_lite::NoParams)
                .await;
        }
        *self.browser_version.lock().await = read_browser_version(client).await;

        let target = cdp_domains::cdp_target::CdpTarget::client(client.clone());
        let handles = self.start_session_listeners(&target);
        // WebMCP.enable replays the page's tools: its listener runs first.
        self.enable_session_webmcp(client).await;
        // Debugger.enable replays `scriptParsed`: the listener runs first.
        let _ = client
            .send_raw_command("Debugger.enable", cdp_browser_lite::NoParams)
            .await;
        cdp_domains::debugger::pass_over_snippets(&target).await;
        cdp_domains::debugger::sync_pauses(&target, &self.debugger_state).await;
        self.fallback_page
            .store(true, std::sync::atomic::Ordering::SeqCst);
        *self.fallback_listeners.lock().await = handles;
        let mut browser = cdp_domains::event_pump::ListenerHandles::default();
        self.start_browser_listeners(&mut browser).await;
        *self.session_listeners.lock().await = browser;
    }

    /// Starts the listeners of the browser-level connection: downloads
    /// (#77) and the tab lifecycle (`Target.*`).
    async fn start_browser_listeners(
        &self,
        handles: &mut cdp_domains::event_pump::ListenerHandles,
    ) {
        let Ok(browser_client) = self.chrome_manager.lock().await.browser_client().await else {
            return;
        };
        let profile = self.chrome_manager.lock().await.profile_dir().await;
        let downloads = chrome_instance::downloads::start_download_listener(
            &browser_client,
            self.downloads.clone(),
            self.tabs.clone(),
            profile.as_deref(),
        );
        if let Some(downloads) = downloads.await {
            handles.push(downloads);
        }
        handles.push(
            chrome_instance::tab_lifecycle::start_tab_lifecycle_listener(
                browser_client,
                self.tabs.clone(),
                self.enable_webmcp,
            ),
        );
        self.first_tab_pending
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.close_unseen_logins().await;
    }

    /// Has the logins nobody would see closed from now on, over a browser
    /// connection of their own: every request of the browser is an event
    /// there.
    async fn close_unseen_logins(&self) {
        let own = {
            let manager = self.chrome_manager.lock().await;
            match manager.unseen().await {
                true => manager.own_browser_client().await.ok(),
                false => None,
            }
        };
        if let Some(own) = own {
            use cdp_domains::fetch::unseen_logins::UnseenLogins;
            let logins = UnseenLogins::close(own, self.tabs.clone()).await;
            *self.unseen_logins.lock().await = Some(logins);
        }
    }

    /// Leaves the logins to the caller while the guard lives; `None` when
    /// none are closed.
    pub(crate) async fn take_logins(&self) -> Option<cdp_domains::fetch::unseen_logins::Aside> {
        match self.unseen_logins.lock().await.as_ref() {
            Some(logins) => Some(logins.stand_aside().await),
            None => None,
        }
    }

    /// `WebMCP.enable` when the flag is on; records the resulting availability.
    async fn enable_session_webmcp(&self, client: &CdpClient) {
        use cdp_domains::webmcp::WebmcpAvailability;
        let availability = if self.enable_webmcp {
            match client
                .send_raw_command("WebMCP.enable", cdp_browser_lite::NoParams)
                .await
            {
                Ok(_) => WebmcpAvailability::Enabled,
                Err(_) => WebmcpAvailability::Unsupported,
            }
        } else {
            WebmcpAvailability::NotRequested
        };
        self.webmcp_state.lock().await.availability = availability;
    }

    /// The per-domain listeners of the session-level page client.
    fn start_session_listeners(
        &self,
        target: &cdp_domains::cdp_target::CdpTarget,
    ) -> cdp_domains::event_pump::ListenerHandles {
        let mut handles = cdp_domains::event_pump::ListenerHandles::default();
        handles.push(cdp_domains::debugger::start_debugger_listener(
            target,
            self.debugger_state.clone(),
        ));
        handles.push(cdp_domains::network::start_network_listener(
            target,
            self.network_state.clone(),
        ));
        handles.push(cdp_domains::page::start_page_listener(
            target,
            self.network_state.clone(),
            self.enable_webmcp
                .then(|| cdp_domains::webmcp::WebmcpNavSync {
                    state: self.webmcp_state.clone(),
                    target: target.clone(),
                }),
        ));
        handles.absorb(cdp_domains::log::start_log_listener(
            target,
            self.log_state.clone(),
        ));
        handles.push(cdp_domains::tracing::start_tracing_listener(
            target,
            self.tracing_state.clone(),
        ));
        if self.enable_webmcp {
            handles.push(cdp_domains::webmcp::start_webmcp_listener(
                target,
                self.webmcp_state.clone(),
            ));
        }
        let (dialog, debugger) = (self.dialog_state.clone(), self.debugger_state.clone());
        for handle in cdp_domains::page::start_dialog_listener(target, dialog, debugger) {
            handles.push(handle);
        }
        handles
    }

    /// The registered tab a call addresses: `tab_id` (an error when unknown),
    /// else the active tab; `None` when no tab is registered yet.
    fn registered_target(
        &self,
        tab_id: Option<String>,
    ) -> std::result::Result<Option<cdp_domains::cdp_target::CdpTarget>, CallToolError> {
        let registry = crate::util::sync::read(&self.tabs);
        let tab = |id: &String| {
            registry.tabs.get(id).map(|entry| {
                cdp_domains::cdp_target::CdpTarget::tab(entry.tab.clone())
                    .with_debugger(entry.debugger_state.clone())
            })
        };
        let Some(id) = tab_id else {
            return Ok(registry.active_tab_id.as_ref().and_then(tab));
        };
        if let Some(found) = tab(&id) {
            return Ok(Some(found));
        }
        let available: Vec<_> = registry.tabs.keys().cloned().collect();
        let avail_str = if available.is_empty() {
            "none (if Chrome was restarted, previous tab IDs are no longer valid)".to_string()
        } else {
            available.join(", ")
        };
        Err(CallToolError::from_message(format!(
            "Tab with ID '{}' not found in this session. Available tabs: {}. Use 'list_tabs' to discover current tab IDs.",
            id, avail_str
        )))
    }

    /// Fails with [`BROWSER_GONE`] when the browser died, forgetting its
    /// tabs and connections (they belong to the dead process).
    /// Whether a DevTools connection is open (a tab registered, or the
    /// session-level client).
    pub(crate) async fn is_connected(&self) -> bool {
        let has_tab = !crate::util::sync::read(&self.tabs).tabs.is_empty();
        has_tab || self.client.lock().await.is_some()
    }

    /// Lets the events Chrome replays on a fresh connection (console
    /// messages logged before it) reach the tab's buffers: they arrive with
    /// the domain's `enable` reply, but listener tasks apply them.
    pub(crate) async fn settle_replayed_events(&self) {
        tokio::time::sleep(REPLAY_SETTLE).await;
    }

    /// Refuses a restart of an instance attached to a Chrome this server
    /// did not launch (see [`chrome_instance::attached_restart_refused`]).
    pub(crate) async fn check_not_attached(&self) -> std::result::Result<(), CallToolError> {
        let manager = self.chrome_manager.lock().await;
        if manager.is_attached().await {
            return Err(CallToolError::from_message(
                chrome_instance::attached_restart_refused(manager.get_port()),
            ));
        }
        Ok(())
    }

    /// Also replaces a DevTools connection that dropped while the browser
    /// lives (see [`Self::reconnect_if_dropped`]).
    pub(crate) async fn check_browser(&self) -> std::result::Result<(), CallToolError> {
        let crashed = self.chrome_manager.lock().await.crashed().await;
        if crashed {
            self.reset_connection_state().await;
            return Err(CallToolError::from_message(BROWSER_GONE));
        }
        self.reconnect_if_dropped().await
    }

    /// The DevTools WebSocket closes when one of Chrome's messages exceeds
    /// the client's 256 MB limit (cdp-lite's `MAX_MESSAGE_SIZE`; a huge
    /// `evaluate_js` result, page or script): the tabs registered over it
    /// would answer `Connection lost` forever. A dead connection is
    /// forgotten with its tabs, and the session reconnects and waits for the
    /// pages to register again (with new tab ids). Closing the last tab also
    /// closes its connection: with no page left there is nothing to connect
    /// to, so the call goes on unconnected (#130: `list_tabs` lists no tab,
    /// `open_tab` creates one, the others say no tab is open).
    async fn reconnect_if_dropped(&self) -> std::result::Result<(), CallToolError> {
        let tab_client = {
            let registry = crate::util::sync::read(&self.tabs);
            registry
                .tabs
                .values()
                .next()
                .map(|e| e.tab.client().clone())
        };
        let session_client = self.client.lock().await.clone();
        let Some(client) = tab_client.or(session_client) else {
            return Ok(());
        };
        let probe = client
            .send_raw_command("Browser.getVersion", cdp_browser_lite::NoParams)
            .await;
        if !matches!(probe, Err(cdp_browser_lite::CdpError::Disconnected)) {
            return Ok(());
        }
        self.reset_connection_state().await;
        // The browser lives on: the pages a new connection finds are not its
        // start tab, whatever they look like (#190: the tab open_tab created
        // after the last one closed was taken again as the start tab).
        crate::util::sync::write(&self.tabs).start_tab_taken = true;
        if self.page_count().await == Some(0) {
            tracing::debug!("DevTools connection closed with the last page");
            return Ok(());
        }
        tracing::warn!("DevTools connection dropped; reconnecting");
        drop(self.get_or_connect().await?);
        if self
            .first_tab_pending
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            let _ = wait_for_active_tab(&self.tabs, FIRST_TAB_WAIT).await;
        }
        Ok(())
    }

    /// Retires the session-level page connection once the page is a
    /// registered tab: tools then only read the tab's state, which the tab's
    /// own session feeds. Its debugger, with no breakpoint of its own, would
    /// resume the tab's pauses (every debugger on a page can resume it), and
    /// its other listeners did the tab's work a second time: each console
    /// message, request and dialog of the page, an uncaught error's cause
    /// chain read in the page twice, Chrome keeping response bodies for
    /// both connections. Its listeners stop and its domains are disabled.
    async fn retire_fallback_page(&self) {
        if !self
            .fallback_page
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return;
        }
        drop(std::mem::take(&mut *self.fallback_listeners.lock().await));
        let client = self.client.lock().await.clone();
        let Some(client) = client else { return };
        let webmcp = self.enable_webmcp.then_some("WebMCP");
        for domain in FALLBACK_DOMAINS.into_iter().chain(webmcp) {
            let _ = client
                .send_raw_command(&format!("{domain}.disable"), cdp_browser_lite::NoParams)
                .await;
        }
    }

    /// The target a call addresses, refused while a JavaScript dialog is
    /// open on it: every command that runs page code would wait for it.
    pub(crate) async fn target(
        &self,
        tab_id: Option<String>,
    ) -> std::result::Result<cdp_domains::cdp_target::CdpTarget, CallToolError> {
        self.target_if_drawn(tab_id, true).await
    }

    /// [`Self::target`] for `navigate` and `reload`, which load a crashed
    /// page again (ISSUE-102).
    pub(crate) async fn target_to_load(
        &self,
        tab_id: Option<String>,
    ) -> std::result::Result<cdp_domains::cdp_target::CdpTarget, CallToolError> {
        self.target_if_drawn(tab_id, false).await
    }

    /// The target of `tab_id` unless a dialog blocks its page, or (with
    /// `refuse_crashed`) its page crashed.
    async fn target_if_drawn(
        &self,
        tab_id: Option<String>,
        refuse_crashed: bool,
    ) -> std::result::Result<cdp_domains::cdp_target::CdpTarget, CallToolError> {
        let found = self.target_ignoring_dialogs(tab_id.clone()).await?;
        // Bound first: the error type is not `Send` across an await.
        let dialog = self.dialog_state(tab_id)?;
        let (open, crashed) = {
            let state = dialog.lock().await;
            (state.open.clone(), state.crashed)
        };
        match open {
            Some(dialog) => Err(CallToolError::from_message(dialog.blocking())),
            None if crashed && refuse_crashed => {
                Err(CallToolError::from_message(interruption::PAGE_CRASHED))
            }
            // A dialog that opens later refuses the commands sent after it.
            None => Ok(found.guarding(dialog)),
        }
    }

    /// The target a call addresses even while a dialog is open (for
    /// `handle_dialog` and raw protocol commands).
    pub(crate) async fn target_ignoring_dialogs(
        &self,
        tab_id: Option<String>,
    ) -> std::result::Result<cdp_domains::cdp_target::CdpTarget, CallToolError> {
        self.check_browser().await?;
        // Bound first: the lookup's error type is not `Send` across an await.
        let registered = self.registered_target(tab_id)?;
        if let Some(found) = registered {
            self.retire_fallback_page().await;
            return Ok(found);
        }
        let client = self.get_or_connect().await?.clone();
        // A fresh connection discovers the browser's page in the background:
        // the first call waits for it, so its traffic lands in the tab's
        // state, which every later call reads (the session-level copy is
        // only read while no tab is registered).
        if self
            .first_tab_pending
            .swap(false, std::sync::atomic::Ordering::SeqCst)
            && let Some(tab) = wait_for_active_tab(&self.tabs, FIRST_TAB_WAIT).await
        {
            self.retire_fallback_page().await;
            return Ok(tab);
        }
        client
            .map(|client| {
                cdp_domains::cdp_target::CdpTarget::client(client)
                    .with_debugger(self.debugger_state.clone())
            })
            .ok_or_else(|| {
                CallToolError::from_message(
                    "Failed to retrieve target: no active tabs or default connection available",
                )
            })
    }

    fn tab_or_fallback_state<T, F, G>(
        &self,
        tab_id: Option<String>,
        tab_extractor: F,
        fallback_extractor: G,
    ) -> std::result::Result<Arc<Mutex<T>>, CallToolError>
    where
        F: FnOnce(&chrome_instance::tab_registry::TabEntry) -> Arc<Mutex<T>>,
        G: FnOnce(&Self) -> Arc<Mutex<T>>,
    {
        let registry = crate::util::sync::read(&self.tabs);
        if let Some(id) = tab_id {
            return if let Some(entry) = registry.tabs.get(&id) {
                Ok(tab_extractor(entry))
            } else {
                let available: Vec<_> = registry.tabs.keys().cloned().collect();
                let avail_str = if available.is_empty() {
                    "none (if Chrome was restarted, previous tab IDs are no longer valid)"
                        .to_string()
                } else {
                    available.join(", ")
                };
                Err(CallToolError::from_message(format!(
                    "Tab '{}' not found. Available tabs: {}. Use 'list_tabs' to discover current tab IDs.",
                    id, avail_str
                )))
            };
        }
        if let Some(ref active_id) = registry.active_tab_id
            && let Some(entry) = registry.tabs.get(active_id)
        {
            return Ok(tab_extractor(entry));
        }
        Ok(fallback_extractor(self))
    }

    state_accessor!(debugger_state, DebuggerState);
    state_accessor!(network_state, NetworkState);
    state_accessor!(log_state, cdp_domains::log::LogState);
    state_accessor!(tracing_state, cdp_domains::tracing::TracingState);
    state_accessor!(custom_state, CustomState);
    state_accessor!(webmcp_state, cdp_domains::webmcp::WebmcpState);
    state_accessor!(dialog_state, dialogs::DialogState);
    state_accessor!(route_state, routes::RouteState);
    state_accessor!(emulation_state, cdp_domains::page::emulate::Emulation);
    state_accessor!(init_script_state, init_script::InitScript);
    state_accessor!(webauthn_state, cdp_domains::webauthn::WebauthnState);

    /// Whether an `enable_proxy_auth` handler still runs: it owns Chrome's
    /// Fetch domain, which mocked routes need too.
    pub(crate) async fn proxy_auth_running(&self) -> bool {
        let tasks = self.proxy_auth_tasks.lock().await;
        tasks.values().any(|handler| handler.tasks.is_running())
    }
}

#[derive(Debug, Clone)]
pub struct HandlerParams {
    pub host: String,
    /// `--port`: `None` launches a Chrome of the server's own (ISSUE-96).
    pub port: Option<u16>,
    pub default_browser: crate::backend::BrowserKind,
    pub browser: crate::cli::BrowserFlags,
    pub server: crate::cli::ServerFlags,
    pub proxy: crate::cli::ProxyArgs,
    pub firefox: crate::cli::FirefoxArgs,
    pub upload: crate::cli::UploadArgs,
    pub tools: crate::cli::ToolArgs,
    /// `--secrets`, already read.
    pub secrets: crate::secrets::Secrets,
}

impl Default for HandlerParams {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".into(),
            port: None,
            default_browser: Default::default(),
            browser: Default::default(),
            server: Default::default(),
            proxy: Default::default(),
            firefox: Default::default(),
            upload: Default::default(),
            tools: Default::default(),
            secrets: Default::default(),
        }
    }
}

pub struct McpHandler {
    pub(crate) default_session: Arc<BrowserSession>,
    pub(crate) registry: Arc<chrome_instance::registry::Registry>,
    pub(crate) pool: Arc<cdp_browser_lite::BrowserPool>,
    pub(crate) base_params: chrome_instance::launch::LaunchParams,
    pub(crate) flags: crate::cli::ServerFlags,
    pub(crate) proxy: crate::cli::ProxyArgs,
    pub(crate) is_test: bool,
    /// Browser of the default instance (`--browser`).
    pub(crate) default_browser: crate::backend::BrowserKind,
    /// How Firefox instances are launched (from the command line).
    pub(crate) firefox_spec: crate::backend::bidi::launch::FirefoxSpec,
    /// `--upload-root` directories (empty: the defaults of `upload_file`).
    pub(crate) upload_roots: Vec<std::path::PathBuf>,
    /// `--downloads-dir`: each instance saves downloads in a folder of it.
    pub(crate) downloads_dir: Option<std::path::PathBuf>,
    /// `--tool-groups`: the opt-in groups listed and callable.
    pub(crate) tool_groups: Vec<crate::cli::ToolGroup>,
    /// `--secrets`: masked in every tool outcome, typed by `<secret:NAME>`.
    pub(crate) secrets: crate::secrets::Secrets,
    /// `--idle-timeout`: the gate every tool call holds, and the notes
    /// owed to the instances whose browser was closed for being idle.
    pub(crate) idle: Arc<idle::Idle>,
    /// The order the input actions came in, which they run in per
    /// instance (#324): the transport stamps each as it reads it.
    pub(crate) arrivals: Arc<arrivals::Arrivals>,
}

/// The session of the default Chrome instance, launched in `pool`.
fn default_chrome_session(
    params: &chrome_instance::launch::LaunchParams,
    pool: &Arc<cdp_browser_lite::BrowserPool>,
    enable_webmcp: bool,
    downloads_dir: Option<&std::path::Path>,
) -> Arc<BrowserSession> {
    let manager = chrome_instance::cdp_browser_manager::CdpBrowserManager::new(
        params.clone(),
        Box::new(chrome_instance::cdp_browser_manager::RealLauncher { pool: pool.clone() }),
    );
    let downloads_root = downloads_dir.map(|dir| downloads::instance_folder(dir, "default"));
    let session = BrowserSession::new(
        Arc::new(Mutex::new(manager)),
        cdp_domains::webmcp::WebmcpAvailability::initial(enable_webmcp),
        enable_webmcp,
    );
    Arc::new(session.with_downloads_root(downloads_root))
}

impl McpHandler {
    /// Where instance `id` saves downloads when `--downloads-dir` is given.
    pub(crate) fn downloads_root(&self, id: &str) -> Option<std::path::PathBuf> {
        let dir = self.downloads_dir.as_deref()?;
        Some(downloads::instance_folder(dir, id))
    }

    /// Refuses a new instance `id` (a label `open_instance` got) when
    /// `--downloads-dir` is given and its folder there would have a name
    /// file systems do not take ([`downloads::folder_too_long`]); checked
    /// before anything launches.
    pub(crate) fn check_downloads_folder(
        &self,
        id: &str,
    ) -> std::result::Result<(), CallToolError> {
        match self.downloads_dir {
            Some(_) => downloads::folder_too_long(id)
                .map_or(Ok(()), |why| Err(CallToolError::from_message(why))),
            None => Ok(()),
        }
    }

    /// The Firefox instance `id` (`None` = the default instance, created on
    /// first use when `--browser firefox`).
    pub(crate) async fn firefox(
        &self,
        id: Option<&str>,
    ) -> std::result::Result<Arc<crate::backend::bidi::session::FirefoxSession>, CallToolError>
    {
        use crate::backend::bidi::session::FirefoxSession;
        let id = id.unwrap_or("default");
        if let Some(session) = self.registry.get_firefox(id) {
            return Ok(session);
        }
        if id != "default" || self.default_browser != crate::backend::BrowserKind::Firefox {
            let ids: Vec<_> = self
                .registry
                .list_descriptors()
                .into_iter()
                .map(|d| d.id)
                .collect();
            return Err(CallToolError::from_message(format!(
                "Instance id '{id}' not found. Available instances: {}. Use 'list_instances' to discover instance IDs.",
                ids.join(", ")
            )));
        }
        let mut spec = self.firefox_spec.clone();
        spec.downloads_dir = self.downloads_root(id);
        let session = Arc::new(FirefoxSession::new(spec));
        let mut desc = chrome_instance::registry::InstanceDescriptor::default_instance(
            self.firefox_spec.firefox.firefox_port.unwrap_or(0),
            Vec::new(),
        );
        desc.browser = crate::backend::BrowserKind::Firefox;
        // Two first calls may race: the loser takes the winner's session.
        match self.registry.add_firefox(desc, session.clone()) {
            Ok(()) => Ok(session),
            Err(e) => self
                .registry
                .get_firefox(id)
                .ok_or_else(|| CallToolError::from_message(e)),
        }
    }

    /// The task closing the browsers idle for `--idle-timeout`, to spawn
    /// once the handler is owned by the MCP runtime; `None` without it.
    pub(crate) fn idle_reaper(&self) -> Option<impl Future<Output = ()> + Send + 'static> {
        self.idle.clone().reaper(self.registry.clone())
    }

    /// What stops this handler's browsers once the handler is owned by the
    /// MCP runtime.
    pub(crate) fn shutdown_hook(&self) -> shutdown::ShutdownHook {
        shutdown::ShutdownHook {
            registry: self.registry.clone(),
        }
    }

    /// The browser instance `id` runs (`None` = the default instance, which
    /// may not be registered yet). An unknown id reports Chrome: the Chrome
    /// handlers then answer with the list of valid ids.
    pub(crate) fn browser_of(&self, id: Option<&str>) -> crate::backend::BrowserKind {
        let id = id.unwrap_or("default");
        match self.registry.browser_of(id) {
            Some(browser) => browser,
            None if id == "default" => self.default_browser,
            None => crate::backend::BrowserKind::Chrome,
        }
    }

    /// What the instance `id` (`None` = the default one), of `browser`, can
    /// do under this server's flags. Whether a Firefox has its debugger
    /// follows from how that instance was started, not the default one
    /// (#378: one the server launched beside an attached default instance
    /// was refused its debugger tools).
    pub(crate) fn capabilities(
        &self,
        browser: crate::backend::BrowserKind,
        id: Option<&str>,
    ) -> crate::backend::Capabilities {
        let firefox = self.registry.get_firefox(id.unwrap_or("default"));
        let flags = crate::backend::capabilities::CapabilityFlags {
            server: self.flags,
            proxy: self.proxy.proxy_server.is_some(),
            firefox_debugger: match firefox {
                Some(session) => session.has_debugger(),
                None => self.firefox_spec.has_debugger(),
            },
        };
        crate::backend::Capabilities::new(browser, flags)
    }

    pub async fn session(
        &self,
        id: Option<String>,
    ) -> std::result::Result<Arc<BrowserSession>, CallToolError> {
        let id = id.unwrap_or_else(|| "default".to_string());
        if let Some(session) = self.registry.get_session(&id) {
            Ok(session)
        } else if id == "default" {
            // Lazily add the default session
            let default_features = {
                let mgr = self.default_session.chrome_manager.lock().await;
                mgr.features()
                    .iter()
                    .map(|f| f.as_name().to_string())
                    .collect::<Vec<_>>()
            };
            let desc = chrome_instance::registry::InstanceDescriptor::default_instance(
                self.base_params.configured_port(),
                default_features,
            );
            // Two first calls may race (#132): the loser takes the winner's session.
            match self
                .registry
                .add_session(desc, self.default_session.clone())
            {
                Ok(()) => Ok(self.default_session.clone()),
                Err(e) => self.registry.get_session(&id).ok_or_else(|| {
                    CallToolError::from_message(format!("Failed to register default session: {e}"))
                }),
            }
        } else {
            let available: Vec<_> = self
                .registry
                .list_descriptors()
                .into_iter()
                .map(|d| d.id)
                .collect();
            Err(CallToolError::from_message(format!(
                "Instance id '{}' not found. Available instances: {}. Use 'list_instances' to discover instance IDs.",
                id,
                available.join(", ")
            )))
        }
    }

    pub fn new_with_params(options: HandlerParams) -> Self {
        let mut params =
            chrome_instance::launch::LaunchParams::new(options.host, options.port, options.browser);
        let port = params.configured_port();
        params.set_enable_webmcp(options.server.enable_webmcp);
        if let Some(proxy) = &options.proxy.proxy_server {
            params.set_proxy(Some(proxy.clone()));
        }
        let pool = Arc::new(cdp_browser_lite::BrowserPool::new());
        let registry = Arc::new(chrome_instance::registry::Registry::new(8)); // max 8 instances

        let downloads_dir = options.upload.downloads_dir.as_deref();
        let session =
            default_chrome_session(&params, &pool, options.server.enable_webmcp, downloads_dir);

        let features = params.features().iter().map(|f| f.as_name().to_string());
        let mut default = chrome_instance::registry::InstanceDescriptor::default_instance(
            port,
            features.collect(),
        );
        if options.default_browser == crate::backend::BrowserKind::Firefox {
            default.browser = crate::backend::BrowserKind::Firefox;
            default.port = options.firefox.firefox_port.unwrap_or(0);
            default.features = Vec::new();
        }
        registry.register_descriptor(default);
        let firefox_spec = crate::backend::bidi::launch::FirefoxSpec {
            browser: options.browser,
            proxy: options.proxy.proxy_server.clone(),
            firefox: options.firefox,
            downloads_dir: None,
        };

        Self {
            default_session: session,
            registry,
            pool,
            base_params: params,
            flags: options.server,
            proxy: options.proxy,
            is_test: false,
            default_browser: options.default_browser,
            firefox_spec,
            upload_roots: options.upload.upload_roots,
            downloads_dir: options.upload.downloads_dir,
            tool_groups: options.tools.tool_groups,
            secrets: options.secrets,
            idle: Arc::default(),
            arrivals: Arc::default(),
        }
    }

    #[cfg(test)]
    pub fn new_test() -> Self {
        Self::new_test_with_port(9999)
    }

    #[cfg(test)]
    pub fn new_test_with_port(port: u16) -> Self {
        let params = chrome_instance::launch::LaunchParams::new(
            "127.0.0.1".into(),
            port,
            crate::cli::BrowserFlags::default(),
        );
        let pool = Arc::new(cdp_browser_lite::BrowserPool::new());
        let registry = Arc::new(chrome_instance::registry::Registry::new(8));

        let session = Arc::new(BrowserSession::new(
            Arc::new(Mutex::new(chrome_instance::MockChromeManager::new(port))),
            cdp_domains::webmcp::WebmcpAvailability::initial(false),
            false,
        ));

        registry.register_descriptor(
            chrome_instance::registry::InstanceDescriptor::default_instance(port, vec![]),
        );

        Self {
            default_session: session,
            registry,
            pool,
            base_params: params,
            flags: Default::default(),
            proxy: Default::default(),
            is_test: true,
            default_browser: Default::default(),
            firefox_spec: Default::default(),
            upload_roots: Vec::new(),
            downloads_dir: None,
            tool_groups: Vec::new(),
            secrets: Default::default(),
            idle: Arc::default(),
            arrivals: Arc::default(),
        }
    }
}

impl Default for McpHandler {
    fn default() -> Self {
        Self::new_with_params(HandlerParams::default())
    }
}

pub(crate) fn is_local_address(url_str: &str) -> bool {
    // A blank page loads nothing (the default page of `open_tab`).
    if url_str == "about:blank" {
        return true;
    }
    let Ok(url) = url::Url::parse(url_str) else {
        return false;
    };
    // localhost, 127.0.0.1, [::1], 192.168.x.x (as an IP address, not a
    // domain name that starts like one), or .local
    match url.host() {
        Some(url::Host::Domain(host)) => host == "localhost" || host.ends_with(".local"),
        Some(url::Host::Ipv4(ip)) => {
            ip.octets() == [127, 0, 0, 1] || ip.octets()[..2] == [192, 168]
        }
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

pub(crate) fn extract_from_value<'a>(
    value: &'a Option<serde_json::Value>,
    param_name: &str,
) -> Option<&'a str> {
    value
        .as_ref()
        .and_then(|p| p.get(param_name))
        .and_then(|v| v.as_str())
}

/// Whether JavaScript ends a line at `c`: LF, CR, U+2028 and U+2029 (#230:
/// both debuggers count a lone CR as a line end).
pub(crate) fn is_line_end(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// A place in a script's source, in the units the browsers' debuggers use:
/// lines end where JavaScript ends them ([`is_line_end`], a CRLF once),
/// columns count UTF-16 code units, both from 0.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Place {
    /// The byte it is at.
    pub(crate) byte: usize,
    /// The byte its line starts at.
    pub(crate) line_start: usize,
    line: usize,
    column: usize,
}

impl Place {
    /// The place of byte `to` of `source`, counted on from this one: the
    /// matches of a text are placed reading the source once (#368).
    fn moved_to(mut self, source: &str, to: usize) -> Self {
        let between = source.get(self.byte..to);
        let between = between.or_else(|| source.get(self.byte..));
        for (i, c) in between.unwrap_or_default().char_indices() {
            let next = self.byte + i + c.len_utf8();
            let crlf = c == '\r' && source.as_bytes().get(next) == Some(&b'\n');
            if is_line_end(c) && !crlf {
                (self.line, self.column, self.line_start) = (self.line + 1, 0, next);
            } else {
                self.column += c.len_utf16();
            }
        }
        self.byte = to;
        self
    }

    /// Its line and column.
    pub(crate) fn line_column(self) -> (u32, u32) {
        let number = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        (number(self.line), number(self.column))
    }
}

/// Where each match of `pattern` in `source` starts, in order.
pub(crate) fn places_of<'a>(source: &'a str, pattern: &'a str) -> impl Iterator<Item = Place> + 'a {
    let mut last = Place::default();
    source.match_indices(pattern).map(move |(at, _)| {
        last = last.moved_to(source, at);
        last
    })
}

/// The 0-based line and column of byte `at` of `source`, counted as a
/// [`Place`] counts them.
pub(crate) fn line_column_at(source: &str, at: usize) -> (u32, u32) {
    Place::default().moved_to(source, at).line_column()
}

#[async_trait]
impl ServerHandler for McpHandler {
    async fn handle_list_tools_request(
        &self,
        _request: Option<PaginatedRequestParams>,
        _runtime: Arc<dyn McpServer>,
    ) -> std::result::Result<ListToolsResult, RpcError> {
        Ok(ListToolsResult {
            tools: advertised_tools(self),
            meta: None,
            next_cursor: None,
        })
    }

    async fn handle_call_tool_request(
        &self,
        params: CallToolRequestParams,
        _runtime: Arc<dyn McpServer>,
    ) -> std::result::Result<CallToolResult, CallToolError> {
        registry::call(self, params).await
    }
}

/// The tool list `tools/list` answers, as clients get it: the tools
/// `handler`'s flags enable, normalized for strict tool-calling engines. It
/// is in the model's context in every session, so its size is budgeted
/// (CTX-01).
pub(crate) fn advertised_tools(handler: &McpHandler) -> Vec<Tool> {
    let allow_cookie_import = handler.flags.allow_cookie_import;
    registry::listed_tools(handler)
        .into_iter()
        .map(|t| schema_compat::normalize_tool_with_options(t, allow_cookie_import))
        .collect()
}

/// A handler on mock browsers, for tests of other modules.
#[cfg(test)]
pub(crate) fn test_handler() -> McpHandler {
    McpHandler::new_test()
}

/// The names of the tools `handler` lists.
#[cfg(test)]
pub(crate) fn listed_tool_names(handler: &McpHandler) -> Vec<String> {
    registry::listed_tools(handler)
        .into_iter()
        .map(|t| t.name)
        .collect()
}

#[cfg(test)]
mod tests {
    /// The most bytes the default tool list may take as `tools/list`
    /// answers it (compact JSON). Lowered with every change that shortens
    /// it, never raised: the curve is in `docs/specs/13-roadmap.md`.
    const DEFAULT_TOOL_LIST_BUDGET: usize = 19_553;

    /// CTX-01: the default tool list fits its budget.
    #[test]
    fn the_default_tool_list_fits_its_budget() {
        // Given a server started without flags
        let handler = McpHandler::new_test();
        // When its tool list is serialized as clients get it
        let size = serde_json::to_string(&advertised_tools(&handler))
            .unwrap()
            .len();
        // Then it is within the budget
        assert!(
            size <= DEFAULT_TOOL_LIST_BUDGET,
            "the default tool list takes {size} bytes, over its budget of {DEFAULT_TOOL_LIST_BUDGET}"
        );
    }

    /// #132: concurrent first calls on the default instance all get its
    /// session: the one that loses the race to register it uses the
    /// session the winner registered.
    #[tokio::test]
    async fn concurrent_first_calls_share_the_default_session() {
        // Given a fresh handler whose first calls wait at the same point
        let handler = McpHandler::new_test();
        let held = handler.default_session.chrome_manager.lock().await;
        let calls = async { tokio::join!(handler.session(None), handler.session(None)) };
        let release = async {
            tokio::task::yield_now().await;
            drop(held);
        };
        // When both register the default session at once
        let ((first, second), ()) = tokio::join!(calls, release);
        // Then both succeed, with the same session
        let (first, second) = (first.unwrap(), second.unwrap());
        assert!(Arc::ptr_eq(&first, &second));
        assert!(Arc::ptr_eq(&first, &handler.default_session));
    }

    /// #167: on Chrome, the sockets of a frame of another origin, and of the
    /// frames nested in it, are closed when it goes; those already closed
    /// and those of other frames keep what they had.
    #[test]
    fn sockets_of_a_gone_frame_are_closed() {
        // Given sockets of the tab, of a frame, of a nested frame, of another
        let mut network = NetworkState::default();
        for (id, frames) in [
            ("tab", vec![]),
            ("outer", vec!["T-1"]),
            ("inner", vec!["T-1", "T-2"]),
            ("other", vec!["T-3"]),
            ("done", vec!["T-1"]),
        ] {
            network.insert_ws_connection(id.into(), format!("ws://a/{id}"));
            let frames: Vec<String> = frames.into_iter().map(str::to_string).collect();
            network.place_ws_connection(id, &frames);
        }
        let close = WsClose {
            at: 1.0,
            code: Some(1000),
            ..Default::default()
        };
        network.close_ws_connection("done", close);
        // When the frame T-1 goes
        network.close_ws_connections_in("T-1", "gone");
        // Then its sockets and its nested frame's are closed
        for id in ["outer", "inner"] {
            assert_eq!(
                network.ws_connections[id].close_reason.as_deref(),
                Some("gone")
            );
        }
        // And the others keep what they had
        assert!(network.ws_connections["tab"].closed_at.is_none());
        assert!(network.ws_connections["other"].closed_at.is_none());
        assert_eq!(network.ws_connections["done"].close_code, Some(1000));
        assert_eq!(network.ws_connections["done"].close_reason, None);
    }

    /// SEC-18: Observation buffers are bounded.
    #[test]
    fn observation_buffers_are_bounded() {
        // Given empty per-tab states, When far more items than the caps are pushed
        let mut debugger = DebuggerState::default();
        for i in 0..5000 {
            let info = ScriptInfo {
                hash: String::new(),
                start_line: 0,
                start_column: 0,
                end_line: 0,
                url: String::new(),
            };
            debugger.scripts.insert(i.to_string(), info);
        }
        let mut network = NetworkState::default();
        for i in 0..500 {
            network.insert_ws_connection(i.to_string(), "wss://x".into());
            let frame = WebSocketFrame::new(String::new(), String::new(), true, 1.0);
            network.push_ws_frame(i.to_string(), frame);
        }
        let mut webmcp = cdp_domains::webmcp::WebmcpState::default();
        for i in 0..2000 {
            webmcp.invocations.insert(i.to_string(), Default::default());
        }
        // Then each keeps at most its cap, dropping the oldest
        assert_eq!(debugger.scripts.len(), MAX_SCRIPTS);
        assert!(!debugger.scripts.contains_key("0") && debugger.scripts.contains_key("4999"));
        assert_eq!(network.ws_connections.len(), MAX_WS_CONNECTIONS);
        assert_eq!(network.ws_frames.len(), MAX_WS_CONNECTIONS);
        assert!(
            !network.ws_frames.contains_key("0"),
            "evicted connection keeps frames"
        );
        // #176: frames of a forgotten connection that come later are not
        // kept either, nor is the connection remembered again
        network.push_ws_frame(
            "0".into(),
            WebSocketFrame::new(String::new(), String::new(), true, 1.0),
        );
        network.insert_ws_connection("0".into(), "wss://x".into());
        assert!(!network.ws_frames.contains_key("0"));
        assert!(!network.ws_connections.contains_key("0"));
        assert_eq!(
            webmcp.invocations.len(),
            cdp_domains::webmcp::MAX_INVOCATIONS
        );
    }

    use super::*;
    use serde_json::json;
    struct DummyMcpServer {}

    // A dummy implementation of McpServer for testing
    #[async_trait]
    impl McpServer for DummyMcpServer {
        async fn start(self: Arc<Self>) -> rust_mcp_sdk::error::SdkResult<()> {
            Ok(())
        }
        async fn set_client_details(
            &self,
            _client_details: InitializeRequestParams,
        ) -> rust_mcp_sdk::error::SdkResult<()> {
            Ok(())
        }
        fn server_info(&self) -> &InitializeResult {
            unimplemented!()
        }
        fn client_info(&self) -> Option<InitializeRequestParams> {
            None
        }
        async fn auth_info(
            &self,
        ) -> tokio::sync::RwLockReadGuard<'_, Option<rust_mcp_sdk::auth::AuthInfo>> {
            unimplemented!()
        }
        async fn auth_info_cloned(&self) -> Option<rust_mcp_sdk::auth::AuthInfo> {
            None
        }
        async fn update_auth_info(&self, _auth_info: Option<rust_mcp_sdk::auth::AuthInfo>) {}
        async fn wait_for_initialization(&self) {}
        fn task_store(&self) -> Option<Arc<rust_mcp_sdk::task_store::ServerTaskStore>> {
            None
        }
        fn client_task_store(&self) -> Option<Arc<rust_mcp_sdk::task_store::ClientTaskStore>> {
            None
        }
        async fn stderr_message(&self, _message: String) -> rust_mcp_sdk::error::SdkResult<()> {
            Ok(())
        }
        fn session_id(&self) -> Option<String> {
            None
        }
        async fn send(
            &self,
            _message: MessageFromServer,
            _request_id: Option<RequestId>,
            _request_timeout: Option<std::time::Duration>,
        ) -> rust_mcp_sdk::error::SdkResult<Option<ClientMessage>> {
            Ok(None)
        }
        async fn send_batch(
            &self,
            _messages: Vec<ServerMessage>,
            _request_timeout: Option<std::time::Duration>,
        ) -> rust_mcp_sdk::error::SdkResult<Option<Vec<ClientMessage>>> {
            Ok(None)
        }
    }
    #[test]
    fn test_is_local_address() {
        let local = [
            "http://localhost",
            "https://localhost:8080",
            "http://127.0.0.1",
            "http://127.0.0.1:3000/path",
            "http://[::1]",
            "http://[::1]:5173",
            "http://192.168.1.1",
            "https://192.168.0.100/admin",
            "http://mydevice.local",
            "http://service.local:8000",
            // REV-03: the default page of open_tab loads nothing.
            "about:blank",
        ];
        let remote = [
            "http://google.com",
            "https://github.com/raultov",
            "http://8.8.8.8",
            "http://10.0.0.1",
            "not a url",
            "http://local.com",
            "http://192.167.1.1",
            // REV-02: a domain name that merely starts like a LAN address.
            "http://192.168.attacker.com/",
            "http://192.168.1.1.nip.io/",
        ];
        for url in local {
            assert!(is_local_address(url), "{url} must be local");
        }
        for url in remote {
            assert!(!is_local_address(url), "{url} must not be local");
        }
    }

    #[test]
    fn test_extract_from_value() {
        let val = Some(json!({"testKey": "testValue", "numKey": 42}));
        assert_eq!(extract_from_value(&val, "testKey"), Some("testValue"));
        assert_eq!(extract_from_value(&val, "numKey"), None); // As string fails
        assert_eq!(extract_from_value(&val, "missing"), None);
        assert_eq!(extract_from_value(&None, "testKey"), None);
    }

    /// The line and column of the first match of `pattern` in `source`.
    fn find_line_column(source: &str, pattern: &str) -> Option<(u32, u32)> {
        places_of(source, pattern).next().map(Place::line_column)
    }

    /// #368: every match has its own line and column, counted on from the
    /// one before: on its line, after line ends of each kind, and past
    /// characters of 2 UTF-16 units.
    #[test]
    fn every_match_is_placed() {
        let source = "x 😀x\r\n  x;x\rx\u{2028}\nyx";
        let places: Vec<_> = places_of(source, "x").map(Place::line_column).collect();
        assert_eq!(places, [(0, 0), (0, 4), (1, 2), (1, 4), (2, 0), (4, 1)]);
        // And each is where a count from the start puts it
        for at in places_of(source, "x") {
            assert_eq!(line_column_at(source, at.byte), at.line_column());
        }
    }

    #[test]
    fn test_find_line_column() {
        let source = "function test() {\n  let a = 1;\n  console.log(a);\n}";

        let (line, col) = find_line_column(source, "let a").unwrap();
        assert_eq!(line, 1);
        assert_eq!(col, 2);

        let (line, col) = find_line_column(source, "console.log").unwrap();
        assert_eq!(line, 2);
        assert_eq!(col, 2);

        let (line, col) = find_line_column(source, "function test").unwrap();
        assert_eq!(line, 0);
        assert_eq!(col, 0);

        assert_eq!(find_line_column(source, "not_found"), None);
    }

    /// AUD-LC-04: once the browser died, every call that needs it says so
    /// and what to do (it answered `CDP Error: Disconnected` forever), and
    /// the dead tabs are forgotten.
    #[tokio::test]
    async fn calls_on_a_dead_browser_say_to_restart() {
        // Given a session whose browser crashed, with a tab still registered
        let mut manager = chrome_instance::MockChromeManager::new(0);
        manager.set_crashed(true);
        let session = BrowserSession::new(
            Arc::new(Mutex::new(manager)),
            cdp_domains::webmcp::WebmcpAvailability::NotRequested,
            false,
        );
        let port = cdp_domains::tests::spawn_mock_chrome_server().await;
        let browser = cdp_browser_lite::BrowserClient::connect(
            &format!("127.0.0.1:{port}"),
            std::time::Duration::from_secs(2),
        )
        .await
        .unwrap();
        let tab = browser.attach("T-dead").await.unwrap();
        let info = chrome_instance::tab_registry::NewTab::new(None, "about:blank");
        crate::util::sync::write(&session.tabs)
            .register_tab(tab, info, false)
            .unwrap();
        // When a tool looks for its target
        let error = session.target(None).await.unwrap_err().to_string();
        // Then it is told to restart, and the dead tab is gone
        assert_eq!(error, BROWSER_GONE);
        assert!(crate::util::sync::read(&session.tabs).tabs.is_empty());
    }

    /// ISSUE-102 (Chrome): a tool on a tab whose page crashed fails at
    /// once, saying so and naming reload (it timed out after 10-30 s with
    /// unrelated errors); reload and navigate still reach it.
    #[tokio::test]
    async fn a_crashed_page_is_refused_at_once() {
        let mock = cdp_domains::tests::spawn_recording_mock().await;
        let handler = cdp_domains::tests::mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        session.target(None).await.unwrap();
        session.dialog_state(None).unwrap().lock().await.crashed = true;
        let error = session.target(None).await.unwrap_err().to_string();
        assert_eq!(error, interruption::PAGE_CRASHED);
        assert!(session.target_to_load(None).await.is_ok());
    }

    /// ISSUE-101: a connection refused because the browser has no page
    /// left (its last tab was closed) says so and names open_tab; any other
    /// failure keeps its own error.
    #[test]
    fn a_browser_without_pages_says_to_open_a_tab() {
        let refused = "No suitable Chrome target found at host: 127.0.0.1:9";
        assert_eq!(connect_failure(refused, Some(0)), NO_TAB_OPEN);
        let other = connect_failure(refused, Some(2));
        assert!(
            other.starts_with("Failed to connect to Chrome: No suitable"),
            "{other}"
        );
        let unknown = connect_failure(refused, None);
        assert!(
            unknown.starts_with("Failed to connect to Chrome"),
            "{unknown}"
        );
        assert!(NO_TAB_OPEN.contains("open_tab"));
    }

    /// AUD-EV-07: once the page is registered as a tab, the session-level
    /// connection's debugger is turned off: with no breakpoints of its own
    /// it would resume the tab's pauses (`pause_on_load`, breakpoints). Its
    /// other domains too, and its listeners stop: they did all the tab's
    /// work a second time.
    #[tokio::test]
    async fn fallback_page_is_retired_once_a_tab_is_registered() {
        // Given a session that used its session-level connection
        let mock = cdp_domains::tests::spawn_recording_mock().await;
        let handler = cdp_domains::tests::mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        session.target(None).await.unwrap();
        let fallback = |method: &str| {
            mock.commands_named(method)
                .into_iter()
                .filter(|c| c.session_id.is_none())
                .count()
        };
        assert_eq!(fallback("Debugger.enable"), 1);
        assert_eq!(fallback("Debugger.disable"), 0);
        assert!(session.fallback_listeners.lock().await.is_running());
        // When a tab registers and calls use it, twice
        let browser = cdp_browser_lite::BrowserClient::connect(
            &format!("127.0.0.1:{}", mock.http_port),
            std::time::Duration::from_secs(2),
        )
        .await
        .unwrap();
        let tab = browser.attach("T-page").await.unwrap();
        let info = chrome_instance::tab_registry::NewTab::new(None, "about:blank");
        crate::util::sync::write(&session.tabs)
            .register_tab(tab, info, false)
            .unwrap();
        session.target(None).await.unwrap();
        session.target(None).await.unwrap();
        // Then each domain of the session-level connection was disabled once
        for domain in FALLBACK_DOMAINS {
            assert_eq!(fallback(&format!("{domain}.disable")), 1, "{domain}");
        }
        // And its listeners stopped
        assert!(!session.fallback_listeners.lock().await.is_running());
    }

    /// ISSUE-18: the browser's own requests (the new-tab page's chrome://
    /// resources, data: URLs, DevTools) are not logged; the page's are.
    #[test]
    fn internal_requests_are_not_logged() {
        let mut network = NetworkState::default();
        for (id, url) in [
            ("a", "chrome://resources/js/x.js"),
            ("b", "data:image/gif;base64,R0lGOD"),
            ("c", "devtools://devtools/bundled/x.js"),
            ("d", "http://a/page"),
            ("e", "about:blank"),
        ] {
            let request = NetworkRequest {
                url: url.into(),
                ..Default::default()
            };
            network.insert_request(id.into(), request);
        }
        let logged: Vec<String> = network.ordered_ids(false);
        assert_eq!(logged, ["d"]);
    }

    /// A request to `url` logged as id `id`, the document of navigation
    /// `navigation` when given (as Firefox's pump notes it).
    fn sent(network: &mut NetworkState, id: &str, url: &str, navigation: Option<&str>) {
        if let Some(navigation) = navigation {
            network.note_document(navigation.into(), id.into());
        }
        let request = NetworkRequest {
            url: url.into(),
            ..Default::default()
        };
        network.insert_request(id.into(), request);
    }

    /// #468, #469: a navigation that made more requests than the log keeps says
    /// how many it left out, of the page shown or of every one listed, until a
    /// `clear` told it; those of a navigation that showed no page go with its
    /// requests.
    #[test]
    fn a_navigation_says_how_many_requests_it_left_out() {
        // Given a page that made 1003 requests, and the next one, 2
        let many = |network: &mut NetworkState, name: &str, count: usize| {
            for n in 0..count {
                sent(network, &format!("{name}{n}"), "http://a/x", None);
            }
        };
        let mut network = NetworkState::default();
        many(&mut network, "a", MAX_REQUESTS_PER_NAVIGATION);
        assert_eq!(network.tell_requests_left_out(false, false), None);
        many(&mut network, "b", 3);
        network.split_after_navigation(None);
        many(&mut network, "c", 2);
        // Then the log says so, but not of the page shown
        let note =
            "3 older request(s) were left out: the log keeps the newest 1000 of each navigation";
        let told = network.tell_requests_left_out(false, false);
        assert_eq!(told.as_deref(), Some(note));
        assert_eq!(network.tell_requests_left_out(true, true), None);
        // And once a `clear` told it, no more
        assert_eq!(network.tell_requests_left_out(false, true), told);
        assert_eq!(network.tell_requests_left_out(false, false), None);
        // And those of a navigation that shows no page are the page's
        network.start_navigation("n1");
        network.show_navigation("n1");
        many(&mut network, "d", 10);
        network.start_navigation("n2");
        network.note_document("n2".into(), "e0".into());
        many(&mut network, "e", MAX_REQUESTS_PER_NAVIGATION + 1);
        network.start_navigation("n3");
        network.note_document("n3".into(), "f0".into());
        let note = network.tell_requests_left_out(true, false).unwrap();
        assert!(note.starts_with("11 older request(s)"), "{note}");
    }

    /// A network log with connections `ids`, open, each with a frame.
    fn sockets(ids: std::ops::Range<usize>) -> NetworkState {
        let mut network = NetworkState::default();
        ids.for_each(|n| socket(&mut network, &n.to_string()));
        network
    }

    /// Opens connection `id` of `network`, and sends a frame on it.
    fn socket(network: &mut NetworkState, id: &str) {
        network.insert_ws_connection(id.into(), format!("ws://a/{id}"));
        frame_on(network, id);
    }

    /// Sends a frame on connection `id` of `network`.
    fn frame_on(network: &mut NetworkState, id: &str) {
        let frame = WebSocketFrame::new(format!("ws://a/{id}"), "x".into(), true, 1.0);
        network.push_ws_frame(id.into(), frame);
    }

    /// #468: a connection with more frames than the log keeps says how many it
    /// left out, by its id, when its URL is asked for, until a `clear` told it;
    /// not of an earlier page when the page shown is.
    #[test]
    fn a_connection_says_how_many_frames_it_left_out() {
        // Given two connections, one with 502 frames
        let mut network = sockets(0..2);
        (0..MAX_WS_FRAMES_PER_CONNECTION + 1).for_each(|_| frame_on(&mut network, "1"));
        let all = |_: &str| true;
        let note = "2 older WebSocket frame(s) of 1 were left out: the log keeps the newest 500 of each connection";
        // Then it says so, of that one
        assert_eq!(network.tell_ws_left_out(all, false, false), [note]);
        let of = |wanted: &'static str| move |url: &str| url.ends_with(wanted);
        assert!(network.tell_ws_left_out(of("/0"), true, true).is_empty());
        assert_eq!(network.tell_ws_left_out(of("/1"), true, false), [note]);
        // And of the page shown, once another is, only those of its own, as a
        // service worker's connection goes on
        network.give_ws_connection_to_worker("1", "worker");
        network.note_earlier_ws_connections(|_| false);
        assert!(network.tell_ws_left_out(all, true, false).is_empty());
        (0..=MAX_WS_FRAMES_PER_CONNECTION).for_each(|_| frame_on(&mut network, "1"));
        // And a `clear` of that page leaves the others to be told
        let mut told = |current_only| network.tell_ws_left_out(all, current_only, true).concat();
        assert!(told(true).starts_with("1 older WebSocket frame(s)"));
        assert_eq!(told(true), "");
        assert!(told(false).starts_with("502 older WebSocket frame(s)"));
        assert_eq!(told(false), "");
    }

    /// #468: past 100 connections the log forgets those that ended first: one
    /// open since before them lost what it still got, unsaid. And it says how
    /// many it left out, until a `clear` told it.
    #[test]
    fn a_connection_in_use_is_forgotten_last() {
        // Given a connection open before 99 that ended
        let mut network = sockets(0..MAX_WS_CONNECTIONS);
        for n in 1..MAX_WS_CONNECTIONS {
            network.close_ws_connection(&n.to_string(), WsClose::default());
        }
        // When 2 more open
        (0..2).for_each(|n| socket(&mut network, &format!("new{n}")));
        // Then the first two that ended were forgotten, and the open one still
        // gets its frames
        frame_on(&mut network, "0");
        assert_eq!(network.ws_frames["0"].len(), 2);
        let known = |id: &str| network.ws_connections.contains_key(id);
        assert!(known("0") && !known("1") && !known("2") && known("3") && known("new1"));
        assert_eq!(network.ws_frames.len(), MAX_WS_CONNECTIONS);
        let note = "2 older WebSocket connection(s) were left out: the log keeps 100, the open ones the longest";
        let all = |_: &str| true;
        assert_eq!(network.tell_ws_left_out(all, true, false), [note]);
        // And with every one open, the oldest is
        let mut open = sockets(0..MAX_WS_CONNECTIONS + 1);
        assert!(!open.ws_connections.contains_key("0"));
        assert_eq!(open.tell_ws_left_out(all, false, true).len(), 1);
        assert!(open.tell_ws_left_out(all, false, false).is_empty());
        // And a connection that only its frames tell makes room the same way
        frame_on(&mut network, "untold");
        assert!(network.ws_frames.contains_key("0") && !network.ws_frames.contains_key("3"));
        assert!(!network.ws_connections.contains_key("3"));
    }

    /// #468: an earlier page's connections that the log left out are not told of
    /// the page shown, whether it left them out before that page came or since, to
    /// make room for its own.
    #[test]
    fn a_connection_left_out_is_of_its_page() {
        // Given a page that opened a connection more than the log keeps, and the
        // page after it, which opens one
        let mut network = sockets(0..MAX_WS_CONNECTIONS + 1);
        network.note_earlier_ws_connections(|_| false);
        let all = |_: &str| true;
        assert!(network.tell_ws_left_out(all, true, false).is_empty());
        socket(&mut network, "own");
        // Then the two left out are told, but not of the page shown, whose `clear`
        // leaves them to be told
        assert!(network.tell_ws_left_out(all, true, true).is_empty());
        let told = network.tell_ws_left_out(all, false, false);
        assert!(told[0].starts_with("2 older WebSocket connection(s)"));
    }

    /// #356: on Firefox a navigation's requests are the current ones once
    /// its document is shown (committed or loaded), as on Chrome; one that
    /// never shows one (a link to a 204, a download) leaves the page it did
    /// not leave current, its request listed with that page's.
    #[test]
    fn a_navigation_without_a_document_leaves_the_page_current() {
        // Given a page shown, with a script
        let mut network = NetworkState::default();
        network.start_navigation("n1");
        sent(&mut network, "p", "http://a/p.html", Some("n1"));
        network.show_navigation("n1");
        sent(&mut network, "s", "http://a/p.js", None);
        // When a link to a 204 starts a navigation that commits nothing
        network.start_navigation("n2");
        sent(&mut network, "nc", "http://a/nocontent", Some("n2"));
        // Then the page's requests are still the current ones, with the 204
        assert_eq!(network.ordered_ids(true), ["p", "s", "nc"]);
        let current: std::collections::HashSet<String> = ["p", "s", "nc"].map(String::from).into();
        assert_eq!(network.current_ids(), current);
        assert_eq!(
            network
                .iter_current()
                .into_keys()
                .collect::<std::collections::HashSet<_>>(),
            current
        );
        // When a download starts next, then a page that commits
        network.start_navigation("n3");
        sent(&mut network, "dl", "http://a/data.csv", Some("n3"));
        assert_eq!(network.ordered_ids(true), ["p", "s", "nc", "dl"]);
        network.start_navigation("n4");
        sent(&mut network, "q", "http://a/q.html", Some("n4"));
        network.show_navigation("n4");
        // Then only the new page's are current, and the two that showed
        // nothing were kept with the page they left: no navigation lost
        assert_eq!(network.ordered_ids(true), ["q"]);
        assert_eq!(network.ordered_ids(false), ["p", "s", "nc", "dl", "q"]);
        // (the tab's first bucket, the page's and the new page's)
        assert_eq!(network.navigations.len(), 3);
    }

    /// #358: a navigation that shows no document drops none of the 3 kept,
    /// also while it is the newest; one that shows its document, or
    /// fetches none (restored), drops the oldest.
    #[test]
    fn a_navigation_without_a_document_drops_none_of_those_kept() {
        // Given three pages shown
        let mut network = NetworkState::default();
        let load = |network: &mut NetworkState, id: &str, shown: bool| {
            network.start_navigation(id);
            sent(network, id, &format!("http://a/{id}"), Some(id));
            if shown {
                network.show_navigation(id);
            }
        };
        for page in ["p1", "p2", "p3"] {
            load(&mut network, page, true);
        }
        // When links to a 204 and a download start navigations
        load(&mut network, "nc", false);
        assert_eq!(network.ordered_ids(false), ["p1", "p2", "p3", "nc"]);
        load(&mut network, "dl", false);
        // Then the three pages are listed still
        let listed = ["p1", "p2", "p3", "nc", "dl"];
        assert_eq!(network.ordered_ids(false), listed);
        assert_eq!(network.iter_all().len(), listed.len());
        // And a fourth page drops the first once it is shown, not before
        load(&mut network, "p4", false);
        assert_eq!(network.ordered_ids(false)[0], "p1");
        network.show_navigation("p4");
        assert_eq!(network.ordered_ids(false), ["p2", "p3", "nc", "dl", "p4"]);
        // And so does a page restored, which says no more
        network.start_navigation("restored");
        assert_eq!(network.ordered_ids(false), ["p3", "nc", "dl", "p4"]);
        assert_eq!(network.iter_all().len(), 4);
    }

    /// #356: a page the back-forward cache restores is shown without a
    /// commit on Firefox, and fetches no document: its navigation's
    /// requests are current at once; a navigation still loading its
    /// document is not current until it commits.
    #[test]
    fn a_restored_page_is_current_without_a_commit() {
        // Given a page shown, then another
        let mut network = NetworkState::default();
        for (navigation, id) in [("n1", "p"), ("n2", "q")] {
            network.start_navigation(navigation);
            sent(
                &mut network,
                id,
                &format!("http://a/{id}.html"),
                Some(navigation),
            );
            network.show_navigation(navigation);
        }
        // When the first is restored, then asks for an image
        network.start_navigation("n3");
        sent(&mut network, "img", "http://a/i.png", None);
        // Then only the image is current
        assert_eq!(network.ordered_ids(true), ["img"]);
        // And a navigation whose document is still loading is not yet
        network.start_navigation("n4");
        sent(&mut network, "r", "http://a/r.html", Some("n4"));
        assert_eq!(network.ordered_ids(true), ["img", "r"]);
        network.show_navigation("n4");
        assert_eq!(network.ordered_ids(true), ["r"]);
    }

    /// AUD-EV-11: a navigation's document request is found by the
    /// navigation's id: Chrome's document request id is its loader id,
    /// Firefox maps navigation ids to request ids.
    #[test]
    fn document_request_is_found_by_navigation_id() {
        let request = |status| NetworkRequest {
            url: "http://a/".into(),
            method: "GET".into(),
            response_status: status,
            ..Default::default()
        };
        let mut network = NetworkState::default();
        network.insert_request("L1".into(), request(Some(404)));
        network.insert_request("r7".into(), request(Some(500)));
        network.note_document("nav-1".into(), "r7".into());
        let status = |id: &str| network.document(id).and_then(|r| r.response_status);
        assert_eq!(status("L1"), Some(404));
        assert_eq!(status("nav-1"), Some(500));
        assert_eq!(status("nav-2"), None);
    }

    /// AUD-OB-13: a huge WebSocket payload is kept cut, with its length.
    #[test]
    fn large_ws_payload_is_capped_with_its_length() {
        let frame = WebSocketFrame::new("wss://x".into(), "y".repeat(1_000_000), false, 1.0);
        assert_eq!(frame.payload_len, 1_000_000);
        assert!(frame.payload_data.starts_with(&"y".repeat(WS_PAYLOAD_MAX)));
        assert!(
            frame
                .payload_data
                .ends_with("[cut: the first 64000 of 1000000 characters]")
        );
        let small = WebSocketFrame::new("wss://x".into(), "ping".into(), true, 1.0);
        assert_eq!(
            (small.payload_data.as_str(), small.payload_len),
            ("ping", 4)
        );
    }

    /// AUD-EV-23: a tab whose DevTools connection dropped (Chrome closes it
    /// on a message over 256 MB) while the browser lives is forgotten and the
    /// session reconnects, instead of answering "Connection lost" forever.
    /// #190: the reconnected session cannot tell the instance's start tab
    /// from a tab an action opened, so open_tab no longer takes one.
    #[tokio::test]
    async fn dropped_connection_is_reconnected() {
        use cdp_browser_lite::test_support::mock_devtools::{MockDevTools, MockWsBehavior};
        // Given a live browser and a registered tab whose connection closed
        let live = cdp_domains::tests::spawn_recording_mock().await;
        let handler = cdp_domains::tests::mock_handler(live.http_port);
        let session = handler.session(None).await.unwrap();
        let dying = MockDevTools::start(MockWsBehavior::CloseAfterOneCommand).await;
        let browser = cdp_browser_lite::BrowserClient::connect(
            &format!("127.0.0.1:{}", dying.http_port),
            std::time::Duration::from_secs(2),
        )
        .await
        .unwrap();
        let tab = browser.attach("T-dropped").await.unwrap();
        let info = chrome_instance::tab_registry::NewTab::new(None, "about:blank");
        crate::util::sync::write(&session.tabs)
            .register_tab(tab, info, false)
            .unwrap();
        // When a tool looks for its target
        let target = session.target(None).await.unwrap();
        // Then the dead tab is gone and the call runs on a live connection
        assert!(crate::util::sync::read(&session.tabs).tabs.is_empty());
        // And no page is the start tab any more
        assert!(crate::util::sync::read(&session.tabs).start_tab_taken);
        let reply = target
            .send_raw_command("Runtime.evaluate", serde_json::json!({"expression": "1"}))
            .await;
        assert!(reply.is_ok(), "{:?}", reply.err());
    }

    /// AUD-EV-23: "Connection lost" says why and what happens next.
    #[test]
    fn lost_connection_error_is_explained() {
        let text = cdp_failure("CDP Error", &cdp_browser_lite::CdpError::Disconnected);
        assert!(text.contains("256 MB"), "{text}");
        assert!(text.contains("next call reconnects"), "{text}");
    }

    /// AUD-LC-29: the first call on a fresh Chrome waits for its page to
    /// register as a tab and uses it, so the tab's state (network, scripts)
    /// sees that call's traffic instead of a session-level copy that tools
    /// stop reading once the tab registers.
    #[tokio::test]
    async fn first_call_waits_for_the_first_tab() {
        use cdp_browser_lite::BrowserClient;
        // Given an empty registry where the page registers 50 ms later
        let tabs = Arc::new(std::sync::RwLock::new(
            chrome_instance::tab_registry::TabRegistry::new(4),
        ));
        let port = cdp_domains::tests::spawn_mock_chrome_server().await;
        let browser = BrowserClient::connect(
            &format!("127.0.0.1:{port}"),
            std::time::Duration::from_secs(2),
        )
        .await
        .unwrap();
        let tab = browser.attach("T-first").await.unwrap();
        let later = tabs.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            let info = chrome_instance::tab_registry::NewTab::new(None, "about:blank");
            crate::util::sync::write(&later)
                .register_tab(tab, info, false)
                .unwrap();
        });
        // When the first call looks for its target
        let found = wait_for_active_tab(&tabs, std::time::Duration::from_secs(2)).await;
        // Then it gets that tab
        assert!(found.as_ref().and_then(|t| t.tab_target_id()) == Some("T-first"));
        // And with no page at all it gives up after the limit
        let empty = Arc::new(std::sync::RwLock::new(
            chrome_instance::tab_registry::TabRegistry::new(4),
        ));
        assert!(
            wait_for_active_tab(&empty, std::time::Duration::from_millis(60))
                .await
                .is_none()
        );
    }

    /// AUD-DB-01: a match at the start of a line is on that line, column 0
    /// (it was reported at the end of the previous line).
    #[test]
    fn match_at_line_start_is_on_its_line() {
        assert_eq!(
            find_line_column("let a=1;\nfunction foo(){}", "function foo"),
            Some((1, 0))
        );
        assert_eq!(find_line_column("a\n\n\nfoo", "foo"), Some((3, 0)));
        assert_eq!(find_line_column("a\r\nfoo", "foo"), Some((1, 0)));
    }

    /// #230: lines end where JavaScript ends them, as the debuggers count
    /// them: at a lone CR, U+2028 and U+2029 too, a CRLF once.
    #[test]
    fn every_javascript_line_terminator_ends_a_line() {
        assert_eq!(find_line_column("a\rb\r  foo", "foo"), Some((2, 2)));
        assert_eq!(
            find_line_column("a\u{2028}b\u{2029}foo", "foo"),
            Some((2, 0))
        );
        assert_eq!(find_line_column("a\r\n\r\nfoo", "foo"), Some((2, 0)));
        assert_eq!(find_line_column("a\n\rfoo", "foo"), Some((2, 0)));
    }

    /// AUD-DB-14: columns count UTF-16 code units, as the browsers do.
    #[test]
    fn columns_count_utf16_units() {
        assert_eq!(
            find_line_column("const s = 'ñ€😀'; foo()", "foo"),
            Some((0, 18))
        );
    }

    #[test]
    fn test_handler_new_with_params() {
        let handler = McpHandler::new_with_params(HandlerParams {
            host: "host.docker.internal".into(),
            port: Some(9222),
            browser: crate::cli::BrowserFlags {
                headless: true,
                enable_automation: true,
                user_profile: false,
                ..Default::default()
            },
            server: crate::cli::ServerFlags {
                local: true,
                ..Default::default()
            },
            ..Default::default()
        });
        assert!(handler.flags.local);
        assert!(!handler.flags.allow_cookie_import);
        assert_eq!(handler.proxy.proxy_server, None);
    }

    #[test]
    fn test_handler_new_with_automation() {
        let handler = McpHandler::new_with_params(HandlerParams {
            host: "127.0.0.1".into(),
            port: Some(9444),
            default_browser: crate::backend::BrowserKind::Chrome,
            browser: crate::cli::BrowserFlags {
                headless: false,
                enable_automation: true,
                user_profile: true,
                ..Default::default()
            },
            server: crate::cli::ServerFlags {
                local: true,
                allow_cookie_import: false,
                enable_webmcp: true,
            },
            proxy: crate::cli::ProxyArgs {
                proxy_server: Some("http://proxy.example.com:8080".into()),
                proxy_username: Some("user".into()),
                proxy_password: Some("pass".into()),
            },
            firefox: Default::default(),
            upload: Default::default(),
            tools: Default::default(),
            secrets: Default::default(),
        });
        assert!(handler.flags.local);
        assert!(handler.flags.enable_webmcp);
        assert_eq!(
            handler.proxy.proxy_server,
            Some("http://proxy.example.com:8080".into())
        );
        assert_eq!(handler.proxy.proxy_username, Some("user".into()));
        assert_eq!(handler.proxy.proxy_password, Some("pass".into()));
    }

    #[tokio::test]
    async fn test_handle_list_tools_request() {
        let handler = McpHandler::new_test();
        let mock_server = Arc::new(DummyMcpServer {});

        let result = handler
            .handle_list_tools_request(None, mock_server.clone())
            .await;

        assert!(result.is_ok());
        let tools = result.unwrap().tools;

        // Without proxy, webmcp and tool groups, 31 tools are listed
        assert_eq!(tools.len(), 31);
        let tool_names: Vec<String> = tools.into_iter().map(|t| t.name).collect();
        assert!(tool_names.contains(&"scroll".to_string()));
        assert!(tool_names.contains(&"capture_screenshot".to_string()));
        assert!(tool_names.contains(&"click_element".to_string()));
        assert!(tool_names.contains(&"fill_input".to_string()));
        assert!(tool_names.contains(&"evaluate_js".to_string()));
        assert!(tool_names.contains(&"navigate".to_string()));
        assert!(tool_names.contains(&"restart_browser".to_string()));
        assert!(tool_names.contains(&"stop_browser".to_string()));
        assert!(tool_names.contains(&"get_console_logs".to_string()));
        assert!(!tool_names.contains(&"get_performance_metrics".to_string()));
        assert!(!tool_names.contains(&"profile_page_performance".to_string()));
        assert!(!tool_names.contains(&"enable_proxy_auth".to_string()));
        assert!(!tool_names.contains(&"webmcp_list_tools".to_string()));
    }

    #[tokio::test]
    async fn test_handle_list_tools_request_with_proxy() {
        let mut handler = McpHandler::new_test();
        handler.proxy.proxy_server = Some("http://proxy.example.com:8080".to_string());
        let mock_server = Arc::new(DummyMcpServer {});

        let result = handler
            .handle_list_tools_request(None, mock_server.clone())
            .await;

        assert!(result.is_ok());
        let tools = result.unwrap().tools;

        // With proxy configured (and webmcp disabled), 32 tools are listed
        assert_eq!(tools.len(), 32);
        let tool_names: Vec<String> = tools.into_iter().map(|t| t.name).collect();
        assert!(tool_names.contains(&"enable_proxy_auth".to_string()));
    }

    #[tokio::test]
    async fn test_handle_list_tools_request_with_webmcp() {
        let mut handler = McpHandler::new_test();
        handler.flags.enable_webmcp = true;
        let mock_server = Arc::new(DummyMcpServer {});

        let result = handler
            .handle_list_tools_request(None, mock_server.clone())
            .await;

        assert!(result.is_ok());
        let tools = result.unwrap().tools;

        // With webmcp configured (31 + 5 = 36 tools)
        assert_eq!(tools.len(), 36);
        let tool_names: Vec<String> = tools.into_iter().map(|t| t.name).collect();
        assert!(tool_names.contains(&"webmcp_list_tools".to_string()));
        assert!(tool_names.contains(&"webmcp_invoke_tool".to_string()));
        assert!(tool_names.contains(&"webmcp_get_invocation".to_string()));
        assert!(tool_names.contains(&"webmcp_list_invocations".to_string()));
    }

    /// Gemini rejects a function declaration whose `items` sits next to a
    /// non-scalar `type`, so every published schema must use a single type
    /// name and give any array an `items` subschema.
    /// TOL-05: Every listed schema stays strict.
    #[tokio::test]
    async fn given_listed_tools_when_inspecting_schemas_then_types_are_scalar_and_arrays_are_typed()
    {
        let handler = McpHandler::new_test();
        let tools = handler
            .handle_list_tools_request(None, Arc::new(DummyMcpServer {}))
            .await
            .expect("listing tools must succeed")
            .tools;

        fn assert_strict(schema: &serde_json::Value, path: &str) {
            let serde_json::Value::Object(map) = schema else {
                return;
            };
            if let Some(type_) = map.get("type") {
                assert!(
                    type_.is_string(),
                    "{path}.type must be a single type name, got {type_}"
                );
            }
            if map.contains_key("items") {
                assert_eq!(
                    map.get("type").and_then(|t| t.as_str()),
                    Some("array"),
                    "{path} declares items so it must be typed as an array; got {schema}"
                );
            }
            for (key, child) in map {
                assert_strict(child, &format!("{path}.{key}"));
            }
        }

        for tool in tools {
            let schema = serde_json::to_value(&tool.input_schema).unwrap();
            assert_strict(&schema, &tool.name);
        }
    }

    #[tokio::test]
    async fn test_handle_call_tool_request_unknown_tool() {
        let handler = McpHandler::new_test();
        let mock_server = Arc::new(DummyMcpServer {});

        let params: CallToolRequestParams = serde_json::from_value(json!({
            "name": "non_existent_tool_123",
            "arguments": {}
        }))
        .unwrap();

        let result = handler.handle_call_tool_request(params, mock_server).await;
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(
            err.to_string()
                .contains("Unknown tool: non_existent_tool_123")
        );
    }

    /// CDP-04: Lazy connection still enables the same domains, in order.
    #[tokio::test]
    async fn lazy_connect_enables_domains_in_order() {
        // Given a Chrome instance over the mock DevTools server
        let mock = cdp_domains::tests::spawn_recording_mock().await;
        let handler = cdp_domains::tests::mock_handler(mock.http_port);
        // When the first tool call needs the browser
        let session = handler.session(None).await.unwrap();
        drop(session.get_or_connect().await.unwrap());
        // Then the domains were enabled before the version was read, and the
        // debugger last (its listener must be running first)
        let sent: Vec<String> = mock
            .commands()
            .into_iter()
            .map(|c| c.method)
            .filter(|m| m.ends_with(".enable") || m == "Browser.getVersion")
            .collect();
        assert_eq!(
            sent,
            [
                "Runtime.enable",
                "Page.enable",
                "Network.enable",
                "Log.enable",
                "Performance.enable",
                "Audits.enable",
                "Browser.getVersion",
                "Debugger.enable"
            ]
        );
        // And the debugger was told once to pass over the server's snippets,
        // which have their name on this connection too (#460)
        let told = mock.commands_named("Debugger.setBlackboxPatterns");
        assert_eq!(told.len(), 1);
        let target = session.target(None).await.unwrap();
        snippet_value(&target, "1").await.unwrap();
        let snippet = &mock.commands_named("Runtime.evaluate")[0].params;
        assert_eq!(
            snippet["expression"],
            cdp_domains::own_world::named("1").as_str()
        );
    }

    #[test]
    fn test_parse_chrome_major() {
        assert_eq!(parse_chrome_major("Chrome/152.0.6367.60"), Some(152));
        assert_eq!(parse_chrome_major("HeadlessChrome/151.0.1"), Some(151));
        assert_eq!(parse_chrome_major("Chrome/120.0"), Some(120));
        assert_eq!(parse_chrome_major("MockChrome/1.0"), None);
        assert_eq!(parse_chrome_major("Firefox/110.0"), None);
        assert_eq!(parse_chrome_major(""), None);
    }
}
