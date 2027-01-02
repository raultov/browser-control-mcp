use crate::handler::cdp_domains::cdp_target::CdpTarget;
use crate::handler::{McpHandler, NetworkRequest, WebSocketFrame, WsCleared, WsConnection};
use crate::util::{charset, json::str_field};
use rust_mcp_sdk::{
    macros,
    schema::{CallToolError, CallToolRequestParams, CallToolResult},
};
use serde_json::json;
use std::collections::{HashMap, HashSet, VecDeque};

#[macros::mcp_tool(
    name = "get_network_logs",
    description = "Lists the tab's requests over its last 3 navigations, oldest first, one line each (id, method, URL, status, type), and its WebSocket frames and closes. request_id gives one request's headers and bodies."
)]
#[derive(Debug, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema)]
pub struct GetNetworkLogsTool {
    /// Default: 'default'.
    pub instance_id: Option<String>,
    /// Default: the active tab.
    pub tab_id: Option<String>,
    /// Remove the returned entries. Default: false.
    #[serde(default)]
    pub clear: Option<bool>,

    /// 'rest', 'websocket' or 'both' (default).
    #[serde(default)]
    pub type_filter: Option<String>,

    /// Case-insensitive URL substring.
    #[serde(default)]
    pub url_filter: Option<String>,

    /// 'sent', 'received' or 'both' (default).
    #[serde(default)]
    pub ws_direction_filter: Option<String>,

    /// Case-insensitive WebSocket payload substring.
    #[serde(default)]
    pub ws_content_filter: Option<String>,

    /// Every request's headers and bodies, as JSON. Default: false.
    #[serde(default)]
    pub include_details: Option<bool>,

    /// Show every header's value (Authorization, Cookie, an app's own X-... headers) and request bodies. Default: false.
    #[serde(default)]
    pub include_sensitive_headers: Option<bool>,

    /// Only the current navigation. Default: false.
    #[serde(default)]
    pub current_navigation_only: Option<bool>,

    /// An id from the summary.
    #[serde(default)]
    pub request_id: Option<String>,
}

type Requests = HashMap<String, NetworkRequest>;
type Frames = HashMap<String, VecDeque<WebSocketFrame>>;
type Connections = HashMap<String, WsConnection>;

/// The note of a tab's first reply when its page loaded before the server
/// connected to it: Chrome replays console messages to a new connection,
/// but not network traffic.
const NOT_CAPTURED_BEFORE: &str = "the page loaded before the server connected to the browser: requests sent before the connection are not captured (reload to see the page's own requests)";

/// The parsed filters of one call, all lowercase.
struct Filters {
    want_rest: bool,
    want_ws: bool,
    url: String,
    ws_direction: String,
    ws_content: String,
    include_details: bool,
    pages: Pages,
    request_id: Option<String>,
}

/// Of which pages of the tab the entries are.
#[derive(Clone, Copy, PartialEq)]
enum Pages {
    /// Every one the log keeps.
    Kept,
    /// The one the tab shows (`current_navigation_only`).
    Shown,
}

impl Pages {
    /// Whether they are the ones of an entry, which is an `earlier` page's
    /// than the one shown or not.
    fn have(self, earlier: bool) -> bool {
        self == Self::Kept || !earlier
    }
}

impl Filters {
    fn new(args: &GetNetworkLogsTool) -> Self {
        let lower =
            |v: &Option<String>, default: &str| v.as_deref().unwrap_or(default).to_lowercase();
        let type_filter = lower(&args.type_filter, "both");
        Self {
            want_rest: type_filter == "rest" || type_filter == "both",
            want_ws: type_filter == "websocket" || type_filter == "both",
            url: lower(&args.url_filter, ""),
            ws_direction: lower(&args.ws_direction_filter, "both"),
            ws_content: lower(&args.ws_content_filter, ""),
            include_details: args.include_details.unwrap_or(false),
            pages: match args.current_navigation_only {
                Some(true) => Pages::Shown,
                _ => Pages::Kept,
            },
            request_id: args.request_id.clone(),
        }
    }

    fn url_matches(&self, url: &str) -> bool {
        self.url.is_empty() || url.to_lowercase().contains(&self.url)
    }

    /// Whether the request's URL, or that of a hop it was redirected
    /// through, matches.
    fn request_matches(&self, request: &NetworkRequest) -> bool {
        self.url_matches(&request.url)
            || request
                .redirects
                .iter()
                .any(|hop| self.url_matches(&hop.url))
    }

    fn frame_matches(&self, frame: &WebSocketFrame) -> bool {
        let direction_ok = match self.ws_direction.as_str() {
            "sent" => frame.is_sent,
            "received" => !frame.is_sent,
            _ => true,
        };
        direction_ok
            && self.pages.have(frame.earlier_page)
            && self.url_matches(&frame.url)
            && (self.ws_content.is_empty()
                || frame.payload_data.to_lowercase().contains(&self.ws_content))
    }

    /// Whether a connection's close is listed: it has no payload, so not
    /// when a payload is searched.
    fn close_matches(&self, connection: &WsConnection) -> bool {
        self.ws_content.is_empty()
            && self.pages.have(connection.earlier_page)
            && self.url_matches(&connection.url)
    }

    /// Whether an open connection without a frame is listed: the summary
    /// has no line for it, and frames of a kind are not its.
    fn quiet_matches(&self, connection: &WsConnection) -> bool {
        let any = !matches!(self.ws_direction.as_str(), "sent" | "received");
        self.include_details && any && self.close_matches(connection)
    }
}

/// A filtered copy of a tab's network buffers.
#[derive(Default)]
pub(crate) struct NetworkSnapshot {
    pub(crate) requests: Requests,
    pub(crate) frames: Frames,
    /// Every WebSocket connection known.
    connections: Connections,
    /// Those that closed or failed (#153).
    pub(crate) closes: Connections,
    /// Those open on which no frame came yet (#383).
    quiet: Connections,
    /// When the page the tab shows started (Unix time, ms), once read (see
    /// [`Self::read_page_start`]).
    page_start: Option<f64>,
    /// Ids of the current navigation's requests.
    pub(crate) current_ids: HashSet<String>,
    /// Ids of `requests`, oldest first.
    pub(crate) order: Vec<String>,
    /// What the full log left out of what the filters may pick (#468).
    left_out: Vec<String>,
}

/// When the page the tab shows started (Unix time, ms), as it says itself:
/// so for one restored from the back-forward cache, loaded before the
/// server connected, or that made no request.
pub(crate) const PAGE_START: &str = "performance.timeOrigin";

/// Longest wait for [`PAGE_START`]: on Firefox a page in a long script
/// answers once it ends (Chrome interrupts it to answer).
const PAGE_START_WAIT: std::time::Duration = std::time::Duration::from_millis(500);

/// Why the frames have no time since the page started.
const NO_PAGE_START: &str = "the page did not say in time when it started (a long script runs?): include_details gives the time of each WebSocket frame";

impl NetworkSnapshot {
    /// Reads, with `read`, when the page shown started ([`PAGE_START`]), if
    /// the summary of `args` gives its WebSocket frames and closes their
    /// time since then (#383); a note when the page does not say.
    pub(crate) async fn read_page_start<E>(
        &mut self,
        args: &GetNetworkLogsTool,
        read: impl Future<Output = Result<serde_json::Value, E>>,
    ) -> Option<String> {
        let frames = self.frames.values().flatten().map(|f| f.earlier_page);
        let mut earlier = frames.chain(self.closes.values().map(|c| c.earlier_page));
        let timed = earlier.any(|earlier| !earlier);
        if args.include_details.unwrap_or(false) || !timed {
            return None;
        }
        let read = tokio::time::timeout(PAGE_START_WAIT, read).await;
        let start = read.ok().and_then(Result::ok);
        self.page_start = start.and_then(|start| start.as_f64());
        let unread = self.page_start.is_none();
        unread.then(|| NO_PAGE_START.to_string())
    }

    /// The time from the start of the page shown to `at` (`+2.61s`); none
    /// for what is an `earlier` page's.
    fn since_start(&self, earlier: bool, at: f64) -> Option<String> {
        let since = at - self.page_start.filter(|_| !earlier)?;
        (since >= 0.0).then(|| format!("+{:.2}s", since / 1000.0))
    }

    /// The summary's lines of the connection `id`: its frames, then its
    /// close.
    fn lines_of(&self, id: &str) -> Vec<String> {
        let frames = self.frames.get(id).into_iter().flatten();
        let mut lines: Vec<String> = frames
            .map(|frame| frame_line(id, frame, self.since_start(frame.earlier_page, frame.at)))
            .collect();
        if let Some(close) = self.closes.get(id) {
            let since = |at| self.since_start(close.earlier_page, at);
            lines.push(close_line(id, close, close.closed_at.and_then(since)));
        }
        lines
    }

    /// The connections still open: those of the listed frames, and those
    /// without a frame. The ended ones are in `closes`.
    fn open(&self) -> Connections {
        let of_frames = self.frames.keys().filter_map(|id| {
            let connection = self.connections.get(id).filter(|c| !c.ended())?;
            Some((id.clone(), connection.clone()))
        });
        of_frames.chain(self.quiet.clone()).collect()
    }
}

impl GetNetworkLogsTool {
    pub async fn handle(
        params: CallToolRequestParams,
        handler: &McpHandler,
    ) -> Result<CallToolResult, CallToolError> {
        let args: GetNetworkLogsTool = crate::handler::parse_args(params)?;
        let session = handler.session(args.instance_id.clone()).await?;
        // Connected first (see get_console_logs): an instance nothing has
        // connected to yet has empty buffers.
        let first = !session.is_connected().await;
        let target = session.target(args.tab_id.clone()).await?;
        if first {
            session.settle_replayed_events().await;
        }
        let network_state = session.network_state(args.tab_id.clone())?;
        let mut snapshot = args.collect(&network_state).await;
        // Once per tab, whichever tool connected (#304).
        let uncaptured = std::mem::take(&mut network_state.lock().await.loaded_before_connection);
        let mut notes: Vec<String> = uncaptured
            .then(|| NOT_CAPTURED_BEFORE.to_string())
            .into_iter()
            .collect();
        if args.wants_bodies() {
            let loading =
                fetch_bodies(&target, &mut snapshot.requests, &snapshot.current_ids).await;
            note_earlier_bodies(&mut snapshot.requests, &snapshot.current_ids);
            notes.extend(still_loading_note(loading));
        }
        let start = crate::handler::snippet_value(&target, PAGE_START);
        notes.extend(snapshot.read_page_start(&args, start).await);
        args.finish(snapshot, notes)
    }

    /// Whether response bodies should be fetched (REST requests with
    /// details, or the one `request_id` names).
    pub(crate) fn wants_bodies(&self) -> bool {
        let filters = Filters::new(self);
        filters.want_rest && (filters.include_details || filters.request_id.is_some())
    }

    /// Copies the tab's buffers and applies the type, URL, direction and
    /// content filters; with `clear`, removes from the buffers exactly what
    /// is returned: a close returned is not listed again, nor an open
    /// connection without a frame, a connection keeps its URL while it has
    /// frames or is open, and a closed one is forgotten once its close is
    /// returned and no frame is left (#337: a close returned with frames of
    /// the other direction left was listed again). Shared by every browser.
    pub(crate) async fn collect(
        &self,
        network_state: &std::sync::Arc<tokio::sync::Mutex<crate::handler::NetworkState>>,
    ) -> NetworkSnapshot {
        let filters = Filters::new(self);
        let mut st = network_state.lock().await;
        let current_only = filters.pages == Pages::Shown;
        let requests = if current_only {
            st.iter_current()
        } else {
            st.iter_all()
        };
        let connections: Connections = st.ws_connections.clone().into_iter().collect();
        let those = |listed: fn(&WsConnection) -> bool| -> Connections {
            let of = connections.iter().filter(|(_, c)| listed(c));
            of.map(|(id, c)| (id.clone(), c.clone())).collect()
        };
        let mut snapshot = NetworkSnapshot {
            requests,
            frames: st.ws_frames.clone().into_iter().collect(),
            closes: those(WsConnection::close_listed),
            quiet: those(WsConnection::quiet_listed),
            connections,
            current_ids: st.current_ids(),
            order: st.ordered_ids(current_only),
            page_start: None,
            left_out: Vec::new(),
        };
        filters.apply(&mut snapshot);
        let clear = self.clear.unwrap_or(false);
        snapshot.left_out = filters.tell_left_out(&mut st, clear);
        if clear {
            st.remove_requests(snapshot.requests.keys());
            for id in snapshot.frames.keys() {
                if let Some(frames) = st.ws_frames.get_mut(id) {
                    frames.retain(|f| !filters.frame_matches(f));
                }
            }
            let quiet = snapshot.quiet.keys().map(|id| (id, WsCleared::Quiet));
            let closes = snapshot.closes.keys().map(|id| (id, WsCleared::Close));
            for (id, returned) in quiet.chain(closes) {
                if let Some(connection) = st.ws_connections.get_mut(id) {
                    connection.cleared = returned;
                }
            }
            let returned = snapshot.frames.keys().chain(snapshot.closes.keys());
            for id in returned {
                st.forget_cleared_ws_connection(id);
            }
        }
        snapshot
    }
}

impl Filters {
    /// What the full log `st` left out of what these filters may pick; a
    /// `clear` told of it (`clear`).
    fn tell_left_out(&self, st: &mut crate::handler::NetworkState, clear: bool) -> Vec<String> {
        if self.request_id.is_some() {
            return Vec::new();
        }
        let current_only = self.pages == Pages::Shown;
        let requests = match self.want_rest {
            true => st.tell_requests_left_out(current_only, clear),
            false => None,
        };
        let sockets = match self.want_ws {
            true => st.tell_ws_left_out(|url| self.url_matches(url), current_only, clear),
            false => Vec::new(),
        };
        requests.into_iter().chain(sockets).collect()
    }

    /// Keeps the requests and frames the filters select.
    fn apply(&self, snapshot: &mut NetworkSnapshot) {
        let filters = self;
        if filters.want_rest {
            let one = filters.request_id.as_deref();
            snapshot
                .requests
                .retain(|id, req| filters.request_matches(req) && one.is_none_or(|one| one == id));
        } else {
            snapshot.requests.clear();
        }
        let kept = &snapshot.requests;
        snapshot.order.retain(|id| kept.contains_key(id));
        if filters.want_ws && filters.request_id.is_none() {
            snapshot.frames.retain(|_, frames| {
                frames.retain(|f| filters.frame_matches(f));
                !frames.is_empty()
            });
            snapshot.closes.retain(|_, c| filters.close_matches(c));
            snapshot.quiet.retain(|_, c| filters.quiet_matches(c));
        } else {
            snapshot.frames.clear();
            snapshot.closes.clear();
            snapshot.quiet.clear();
        }
    }
}

impl GetNetworkLogsTool {
    /// The tool's output: one line per request and frame by default, the
    /// one request `request_id` names, or every detail as JSON; redacted
    /// unless asked otherwise; what the log left out and `notes` (browser
    /// limits, lost events) last.
    pub(crate) fn finish(
        &self,
        mut snapshot: NetworkSnapshot,
        notes: Vec<String>,
    ) -> Result<CallToolResult, CallToolError> {
        let filters = Filters::new(self);
        let left_out = std::mem::take(&mut snapshot.left_out);
        let notes: Vec<String> = left_out.into_iter().chain(notes).collect();
        let detailed = filters.include_details || filters.request_id.is_some();
        if detailed && !self.include_sensitive_headers.unwrap_or(false) {
            redact_requests(&mut snapshot.requests);
        }
        if let Some(id) = &filters.request_id {
            return one_request(id, snapshot.requests, notes);
        }
        if !filters.include_details {
            let text = summary(&filters, &snapshot, &notes);
            return Ok(CallToolResult::text_content(vec![text.into()]));
        }
        let mut output = serde_json::Map::new();
        if filters.want_rest {
            let requests = std::mem::take(&mut snapshot.requests);
            output.insert("requests".into(), requests_json(requests));
        }
        if filters.want_ws {
            let frames = serde_json::to_value(&snapshot.frames).unwrap_or_default();
            output.insert("websocket_frames".into(), frames);
            let open = snapshot.open();
            if !open.is_empty() {
                let open = serde_json::to_value(&open).unwrap_or_default();
                output.insert("websocket_open".into(), open);
            }
            if !snapshot.closes.is_empty() {
                let closes = serde_json::to_value(&snapshot.closes).unwrap_or_default();
                output.insert("websocket_closes".into(), closes);
            }
        }
        if !notes.is_empty() {
            output.insert("notes".into(), json!(notes));
        }
        Ok(CallToolResult::text_content(vec![
            serde_json::to_string_pretty(&output)
                .unwrap_or_default()
                .into(),
        ]))
    }
}

/// Longest URL in a summary line (characters).
const URL_MAX_CHARS: usize = 200;

/// Longest WebSocket payload preview in a summary line (characters).
const PAYLOAD_PREVIEW_CHARS: usize = 100;

/// `text` on one line, cut at `max` characters with an ellipsis.
fn one_line(text: &str, max: usize) -> String {
    let flat: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    match flat.char_indices().nth(max) {
        Some((cut, _)) => format!("{}…", &flat[..cut]),
        None => flat,
    }
}

/// The default reply: a line per request, oldest first, then a line per
/// WebSocket frame by connection, then the notes.
fn summary(filters: &Filters, snapshot: &NetworkSnapshot, notes: &[String]) -> String {
    let mut lines = Vec::new();
    if filters.want_rest {
        lines.push(format!(
            "{} request(s), oldest first (request_id shows one's headers and body):",
            snapshot.order.len()
        ));
        let requests = &snapshot.order;
        let rows = requests
            .iter()
            .filter_map(|id| Some(summary_line(id, snapshot.requests.get(id)?)));
        lines.extend(rows);
    }
    let count: usize = snapshot.frames.values().map(VecDeque::len).sum();
    let ended = snapshot.closes.len();
    // No frames nor closes: said only when frames were asked for alone.
    if filters.want_ws && (count > 0 || ended > 0 || !filters.want_rest) {
        let closed = if ended > 0 {
            format!(" and {ended} closed or failed connection(s)")
        } else {
            String::new()
        };
        let times = match snapshot.page_start {
            Some(_) => " (+time since the page shown started)",
            None => "",
        };
        lines.push(format!(
            "{count} WebSocket frame(s){closed}, by connection{times}:"
        ));
        let mut connections: Vec<&String> = snapshot
            .frames
            .keys()
            .chain(snapshot.closes.keys())
            .collect();
        connections.sort();
        connections.dedup();
        lines.extend(connections.iter().flat_map(|id| snapshot.lines_of(id)));
    }
    lines.extend(notes.iter().map(|note| format!("Note: {note}")));
    lines.join("\n")
}

/// One summary line: `id METHOD url => status text [type]`.
fn summary_line(id: &str, request: &NetworkRequest) -> String {
    let outcome = match (&request.error, request.response_status) {
        (Some(error), _) => format!("failed: {error}"),
        (None, Some(status)) => {
            let status = match request.response_status_text.as_deref() {
                Some(text) if !text.is_empty() => format!("{status} {text}"),
                _ => status.to_string(),
            };
            match request.canceled_by_page {
                true => format!("{status}, canceled by the page"),
                false => status,
            }
        }
        (None, None) => "pending".to_string(),
    };
    let kind = request
        .resource_type
        .as_deref()
        .map(|kind| format!(" [{kind}]"))
        .unwrap_or_default();
    let kind = match request.target_type.as_deref() {
        Some(crate::handler::SERVICE_WORKER) => format!("{kind} [service worker]"),
        _ => kind,
    };
    let url = one_line(&request.url, URL_MAX_CHARS);
    let redirected = redirected_from(request);
    format!(
        "{id} {} {url} => {outcome}{kind}{redirected}",
        request.method
    )
}

/// ` (after N redirects from <first URL>)` for a redirected request.
fn redirected_from(request: &NetworkRequest) -> String {
    let Some(first) = request.redirects.first() else {
        return String::new();
    };
    let count = request.redirects.len();
    let plural = if count == 1 { "redirect" } else { "redirects" };
    let from = one_line(&first.url, URL_MAX_CHARS);
    format!(" (after {count} {plural} from {from})")
}

/// One WebSocket frame: `id sent|received url (bytes[, since]): payload
/// preview`, `since` the time from the page's start (`+2.61s`, #383).
fn frame_line(id: &str, frame: &WebSocketFrame, since: Option<String>) -> String {
    let direction = if frame.is_sent { "sent" } else { "received" };
    let payload = one_line(&frame.payload_data, PAYLOAD_PREVIEW_CHARS);
    let since = since.map(|since| format!(", {since}")).unwrap_or_default();
    format!(
        "{id} {direction} {} ({} bytes{since}): {payload}",
        frame.url, frame.payload_len
    )
}

/// How a WebSocket connection ended: `id closed|failed url[: since][: why]`
/// (`: since, why` with both), the frame error, else the close code and
/// reason, or the reason alone (a navigation's, #154) (#153).
fn close_line(id: &str, connection: &WsConnection, since: Option<String>) -> String {
    let status = if connection.closed_at.is_some() {
        "closed"
    } else {
        "failed"
    };
    let reason = connection
        .close_reason
        .as_deref()
        .map(|r| one_line(r, PAYLOAD_PREVIEW_CHARS));
    let why = match (&connection.error, connection.close_code) {
        (Some(error), _) => Some(one_line(error, PAYLOAD_PREVIEW_CHARS)),
        (None, Some(code)) => {
            let reason = reason.map(|r| format!(" {r}")).unwrap_or_default();
            let unclean = if connection.was_clean == Some(false) {
                " (not clean)"
            } else {
                ""
            };
            Some(format!("code {code}{reason}{unclean}"))
        }
        (None, None) => reason,
    };
    let told: Vec<String> = since.into_iter().chain(why).collect();
    let told = match told.is_empty() {
        true => String::new(),
        false => format!(": {}", told.join(", ")),
    };
    let url = one_line(&connection.url, URL_MAX_CHARS);
    format!("{id} {status} {url}{told}")
}

/// The request `id` with its headers and body, or an error when the tab
/// did not log it (or the filters left it out).
fn one_request(
    id: &str,
    mut requests: Requests,
    notes: Vec<String>,
) -> Result<CallToolResult, CallToolError> {
    let Some(request) = requests.remove(id) else {
        return Err(CallToolError::from_message(format!(
            "no request '{id}' in the tab's log: take an id from the get_network_logs summary (the newest {} requests of each of the last 3 navigations are kept)",
            crate::handler::MAX_REQUESTS_PER_NAVIGATION
        )));
    };
    let detailed = requests_json(HashMap::from([(id.to_string(), request)]));
    let mut output = serde_json::Map::new();
    output.insert("request_id".into(), json!(id));
    if let Some(fields) = detailed.get(id).and_then(serde_json::Value::as_object) {
        output.extend(fields.clone());
    }
    if !notes.is_empty() {
        output.insert("notes".into(), json!(notes));
    }
    let text = serde_json::to_string_pretty(&output).unwrap_or_default();
    Ok(CallToolResult::text_content(vec![text.into()]))
}

/// Largest response body fetched for `get_network_logs` (bytes): Firefox
/// keeps none larger, and on Chrome a huge reply would drop the connection.
pub(crate) const BODY_LIMIT: u64 = 2_000_000;

/// Most characters of a request or response body in a reply.
const BODY_MAX_CHARS: usize = 64_000;

/// Longest wait for one response body: a body is only asked for once its
/// response finished, so this only bounds a browser that does not answer.
pub(crate) const BODY_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// Whether the body of `request` (`id`) is asked for on Chrome: one of
/// the current navigation's that [`body_wanted`] (Chrome keeps no body of
/// an earlier one, see [`EARLIER_BODY`]).
pub(crate) fn wants_body(id: &str, request: &NetworkRequest, current: &HashSet<String>) -> bool {
    current.contains(id) && body_wanted(request)
}

/// Whether the body of `request` is asked for, if the browser keeps it: an
/// answered request, finished loading, without a body yet, and not over
/// [`BODY_LIMIT`].
pub(crate) fn body_wanted(request: &NetworkRequest) -> bool {
    request.response_status.is_some()
        && request.finished
        && request.response_body.is_none()
        && body_size(request).is_none_or(|length| length <= BODY_LIMIT)
}

/// Why a request of an earlier navigation has no response body on Chrome:
/// Chrome drops them when the tab navigates (`Network.getResponseBody`
/// then finds no resource, measured on Chrome 158). Firefox keeps them
/// (#301).
pub(crate) const EARLIER_BODY: &str =
    "Chrome keeps no response body of the tab's earlier navigations";

/// Notes [`EARLIER_BODY`] on the requests of `requests` outside `current`
/// whose body Chrome would have been asked for ([`body_wanted`]).
fn note_earlier_bodies(requests: &mut Requests, current: &HashSet<String>) {
    let earlier = requests
        .iter_mut()
        .filter(|(id, request)| !current.contains(*id) && body_wanted(request));
    for (_, request) in earlier {
        request.response_body_omitted = Some(EARLIER_BODY.to_string());
    }
}

/// How many answered requests of the current navigation are still loading
/// (an open stream such as server-sent events, or on Chrome a response the
/// page never read, which Chrome never finishes): their bodies are not
/// asked for, as the browser would only answer once they end.
pub(crate) fn still_loading(requests: &Requests, current: &HashSet<String>) -> usize {
    requests
        .iter()
        .filter(|(id, r)| current.contains(*id) && r.response_status.is_some() && !r.finished)
        .count()
}

/// The note for `count` responses still loading, when there are any.
pub(crate) fn still_loading_note(count: usize) -> Option<String> {
    let plural = if count == 1 { "response" } else { "responses" };
    (count > 0).then(|| {
        format!("{count} {plural} still loading or never read by the page (an open stream, or a fetch whose body the page did not consume): no body")
    })
}

/// Why a request has no response body on Chrome while its page is on its way to
/// another: Chrome holds the question (#442).
const LEFT_BODY: &str = "Chrome gives no response body of a page on its way to another, and keeps none of it once that comes";

/// Whether Chrome gives the response bodies of the requests made in `session`
/// (`None`: the tab's of `target`): it does not while the page there is on its
/// way to another. Asked once: each request would wait again.
async fn gives_bodies(target: &CdpTarget, session: Option<&str>) -> bool {
    let page = match session {
        None => Some(target.clone()),
        Some(session) => target.frame_in(session).await,
    };
    let Some(page) = page else { return true };
    let answers = tokio::time::timeout(BODY_WAIT, page.page_answers(None)).await;
    matches!(answers, Ok(Ok(())))
}

/// `Network.getResponseBody` for the requests [`wants_body`] picks (bodies
/// are only kept in the returned copy), on the session of the frame that
/// made it when it was a frame of another origin; how many are still
/// loading.
async fn fetch_bodies(
    target: &CdpTarget,
    requests: &mut Requests,
    current: &HashSet<String>,
) -> usize {
    let loading = still_loading(requests, current);
    let mut gives: HashMap<Option<String>, bool> = HashMap::new();
    for (req_id, req) in requests.iter_mut() {
        if !wants_body(req_id, req, current) {
            continue;
        }
        if !gives.contains_key(&req.session) {
            let given = gives_bodies(target, req.session.as_deref()).await;
            gives.insert(req.session.clone(), given);
        }
        if gives.get(&req.session) == Some(&false) {
            req.response_body_omitted = Some(LEFT_BODY.to_string());
            continue;
        }
        let params = json!({"requestId": req_id});
        let ask = async {
            match (&req.session, target.page_tab()) {
                (Some(session), Some(tab)) => {
                    let client = tab.client();
                    client
                        .send_raw_command_to_session(session, "Network.getResponseBody", params)
                        .await
                }
                _ => {
                    target
                        .send_raw_command("Network.getResponseBody", params)
                        .await
                }
            }
        };
        let reply = tokio::time::timeout(BODY_WAIT, ask).await;
        if let Ok(Ok(reply)) = reply
            && let Some(result) = reply.result.as_ref()
        {
            let body = str_field(result, "body").map(str::to_string);
            let base64 = result.get("base64Encoded").and_then(|b| b.as_bool()) == Some(true);
            let content_type = req.response_header("content-type").unwrap_or_default();
            let text = |read| charset::chrome_text(read, content_type, req.received.decoded);
            req.response_body = if base64 { body } else { body.map(text) };
            req.response_body_encoding = base64.then(|| "base64".to_string());
        }
    }
    loading
}

/// The size of the response body: its `Content-Length` header, else the
/// size the browser reported once it finished
/// ([`NetworkRequest::body_size`]: a body sent in chunks has no header).
fn body_size(request: &NetworkRequest) -> Option<u64> {
    let header = request.response_header("content-length");
    header
        .and_then(|length| length.trim().parse().ok())
        .or(request.body_size)
}

/// The requests with their details, bodies cut at [`BODY_MAX_CHARS`]; a
/// body over [`BODY_LIMIT`] (never asked for) says so with its size.
fn requests_json(mut requests: Requests) -> serde_json::Value {
    let cap = |body: &mut Option<String>| {
        if let Some(text) = body {
            *text = crate::util::text::capped(text, BODY_MAX_CHARS);
        }
    };
    for request in requests.values_mut() {
        cap(&mut request.response_body);
        cap(&mut request.request_post_data);
        let length = body_size(request).filter(|length| *length > BODY_LIMIT);
        if let (None, Some(length)) = (&request.response_body, length) {
            request.response_body_omitted = Some(format!(
                "{length} bytes, over the {BODY_LIMIT}-byte limit of get_network_logs"
            ));
        }
    }
    serde_json::to_value(&requests).unwrap_or_default()
}

/// Hides the values of credential-carrying headers and the request bodies
/// (login forms, OAuth token exchanges) in every request.
fn redact_requests(requests: &mut Requests) {
    for request in requests.values_mut() {
        if request.request_post_data.is_some() {
            request.request_post_data = Some(crate::cli::REDACTED.to_string());
        }
        for headers in [&mut request.request_headers, &mut request.response_headers]
            .into_iter()
            .flatten()
        {
            crate::util::headers::redact_sensitive(headers);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::cdp_domains::own_world::snippet_of;
    use crate::handler::cdp_domains::tests::spawn_mock_chrome_server;
    use crate::handler::{NetworkRequest, WebSocketFrame};
    use rust_mcp_sdk::schema::ContentBlock;

    trait ContentBlockExt {
        fn as_text(&self) -> Option<&str>;
    }

    impl ContentBlockExt for ContentBlock {
        fn as_text(&self) -> Option<&str> {
            match self {
                ContentBlock::TextContent(t) => Some(&t.text),
                _ => None,
            }
        }
    }

    async fn setup_mock_data(handler: &McpHandler) {
        let mut st = handler.default_session.network_state.lock().await;

        // Mock REST request
        st.insert_request(
            "req-1".to_string(),
            NetworkRequest {
                url: "https://example.com/api/v1".to_string(),
                method: "GET".to_string(),
                resource_type: Some("XHR".to_string()),
                response_status: Some(200),
                response_status_text: Some("OK".to_string()),
                ..Default::default()
            },
        );

        st.insert_request(
            "req-2".to_string(),
            NetworkRequest {
                url: "https://google.com/search".to_string(),
                method: "GET".to_string(),
                resource_type: Some("Document".to_string()),
                response_status: Some(200),
                response_status_text: Some("OK".to_string()),
                ..Default::default()
            },
        );

        // Mock WS frames
        st.push_ws_frame(
            "ws-1".to_string(),
            WebSocketFrame::new(
                "wss://socket.com/feed".to_string(),
                "hello server".to_string(),
                true,
                1000.0,
            ),
        );
        st.push_ws_frame(
            "ws-1".to_string(),
            WebSocketFrame::new(
                "wss://socket.com/feed".to_string(),
                "welcome client".to_string(),
                false,
                2000.0,
            ),
        );
    }

    fn answered(headers: serde_json::Value, body: Option<String>) -> NetworkRequest {
        NetworkRequest {
            url: "https://example.com/big".to_string(),
            method: "POST".to_string(),
            resource_type: Some("XHR".to_string()),
            request_post_data: Some("p".repeat(BODY_MAX_CHARS + 1)),
            response_status: Some(200),
            response_status_text: Some("OK".to_string()),
            response_headers: Some(headers),
            response_body: body,
            finished: true,
            ..Default::default()
        }
    }

    /// AUD-OB-14: a response still loading (an open stream) is not asked
    /// for its body (Firefox waited 10 s for one), and is counted for a
    /// note.
    #[tokio::test]
    async fn unfinished_responses_are_noted_not_fetched() {
        use crate::handler::cdp_domains::tests::{mock_handler, spawn_recording_mock};
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let target = handler
            .session(None)
            .await
            .unwrap()
            .target(None)
            .await
            .unwrap();
        let streaming = NetworkRequest {
            finished: false,
            ..answered(json!({}), None)
        };
        let mut requests = HashMap::from([
            ("done".to_string(), answered(json!({}), None)),
            ("sse".to_string(), streaming),
        ]);
        let current = HashSet::from(["done".to_string(), "sse".to_string()]);
        let loading = fetch_bodies(&target, &mut requests, &current).await;
        assert_eq!(loading, 1);
        let fetched = mock.commands_named("Network.getResponseBody");
        assert_eq!(fetched.len(), 1);
        assert_eq!(fetched[0].params["requestId"], "done");
        let note = still_loading_note(1).unwrap();
        // ISSUE-51: Chrome never finishes a response whose body the page
        // did not read; waiting does not help, and the note says so
        assert_eq!(
            note,
            "1 response still loading or never read by the page (an open stream, or a fetch whose body the page did not consume): no body"
        );
        assert_eq!(still_loading_note(0), None);
    }

    /// AUD-OB-13: bodies are cut in the reply, on every browser.
    #[test]
    fn large_bodies_are_capped_in_the_reply() {
        let args: GetNetworkLogsTool = serde_json::from_value(
            json!({"include_sensitive_headers": true, "include_details": true}),
        )
        .unwrap();
        let body = Some("b".repeat(1_000_000));
        let snapshot = NetworkSnapshot {
            requests: HashMap::from([("r1".to_string(), answered(json!({}), body))]),
            order: vec!["r1".to_string()],
            ..Default::default()
        };
        let reply = args.finish(snapshot, Vec::new()).unwrap();
        let text = crate::handler::cdp_domains::tests::reply_text(&reply);
        let output: serde_json::Value = serde_json::from_str(&text).unwrap();
        let request = &output["requests"]["r1"];
        let cut = |key: &str| request[key].as_str().unwrap().to_string();
        assert!(cut("response_body").ends_with("[cut: the first 64000 of 1000000 characters]"));
        assert!(cut("request_post_data").ends_with("[cut: the first 64000 of 64001 characters]"));
    }

    /// AUD-OB-15: a binary body says it is base64 (it read as text).
    #[tokio::test]
    async fn base64_bodies_are_marked() {
        use crate::handler::cdp_domains::tests::{mock_handler, spawn_recording_mock};
        let mock = spawn_recording_mock().await;
        mock.respond_with(
            "Network.getResponseBody",
            |_| json!({"result": {"body": "iVBORw0K", "base64Encoded": true}}),
        );
        let handler = mock_handler(mock.http_port);
        let target = handler
            .session(None)
            .await
            .unwrap()
            .target(None)
            .await
            .unwrap();
        let mut requests = HashMap::from([("img".to_string(), answered(json!({}), None))]);
        let current = HashSet::from(["img".to_string()]);
        fetch_bodies(&target, &mut requests, &current).await;
        let request = &requests["img"];
        assert_eq!(request.response_body.as_deref(), Some("iVBORw0K"));
        assert_eq!(request.response_body_encoding.as_deref(), Some("base64"));
        let row = serde_json::to_value(request).unwrap();
        assert_eq!(row["response_body_encoding"], "base64");
    }

    /// #435 (Chrome): the UTF-8 body of a response that gives no charset is
    /// given as such: Chrome reads it as windows-1252.
    #[tokio::test]
    async fn a_body_without_a_charset_is_read_as_utf_8() {
        use crate::handler::cdp_domains::tests::{mock_handler, spawn_recording_mock};
        // Given a response of 6 bytes, and one that gives its charset
        let mock = spawn_recording_mock().await;
        let read = "\u{e6}\u{2014}\u{a5}\u{e6}\u{153}\u{ac}";
        mock.respond_with(
            "Network.getResponseBody",
            move |_| json!({"result": {"body": read, "base64Encoded": false}}),
        );
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let target = session.target(None).await.unwrap();
        let of = |content_type: &str| {
            let mut request = answered(json!({"Content-Type": content_type}), None);
            request.received.decoded = 6;
            request
        };
        let mut requests = HashMap::from([
            ("none".to_string(), of("text/plain")),
            ("given".to_string(), of("text/plain; charset=windows-1252")),
        ]);
        let current = requests.keys().cloned().collect();
        // When their bodies are asked for
        fetch_bodies(&target, &mut requests, &current).await;
        // Then the first is its UTF-8, the other what Chrome read
        let body = |id: &str| requests[id].response_body.as_deref();
        assert_eq!(body("none"), Some("\u{65e5}\u{672c}"));
        assert_eq!(body("given"), Some(read));
    }

    /// #442: the bodies of a tab on its way to another page are not asked for,
    /// one by one, but said to be missing, and why.
    #[tokio::test]
    async fn bodies_of_a_tab_on_its_way_say_why_they_are_missing() {
        use crate::handler::cdp_domains::page::leaving::Leaving;
        use crate::handler::cdp_domains::tests::{mock_handler, spawn_recording_mock};
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let target = session.target(None).await.unwrap();
        let state = session.dialog_state(None).unwrap();
        state.lock().await.leaves = Some(Leaving::silent("http://b.test/slow"));
        let ids = ["a", "b"].map(str::to_string);
        let requests = ids.clone().map(|id| (id, answered(json!({}), None)));
        let mut requests = HashMap::from(requests);
        fetch_bodies(&target, &mut requests, &HashSet::from(ids)).await;
        for request in requests.values() {
            assert_eq!(request.response_body_omitted.as_deref(), Some(LEFT_BODY));
        }
        assert!(mock.commands_named("Network.getResponseBody").is_empty());
    }

    /// ISSUE-36: the body of a request made by a frame of another origin
    /// is asked on that frame's session (the tab's does not know it).
    #[tokio::test]
    async fn frame_bodies_are_asked_on_the_frame_session() {
        use crate::handler::cdp_domains::tests::{mock_handler, spawn_recording_mock};
        // Given a request of the tab and one of a frame
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        crate::handler::cdp_domains::tests::register_tab_on(&session, mock.http_port).await;
        let target = session.target(None).await.unwrap();
        let framed = NetworkRequest {
            session: Some("FRAME-S".to_string()),
            ..answered(json!({}), None)
        };
        let mut requests = HashMap::from([
            ("tab".to_string(), answered(json!({}), None)),
            ("frame".to_string(), framed),
        ]);
        let current = HashSet::from(["tab".to_string(), "frame".to_string()]);
        // When their bodies are fetched
        fetch_bodies(&target, &mut requests, &current).await;
        // Then each is asked on its own session
        let tab = target.page_tab().unwrap().session_id().to_string();
        let mut asked: Vec<(String, Option<String>)> = mock
            .commands_named("Network.getResponseBody")
            .into_iter()
            .map(|c| {
                (
                    c.params["requestId"].as_str().unwrap().to_string(),
                    c.session_id,
                )
            })
            .collect();
        asked.sort();
        let expected = [
            ("frame".to_string(), Some("FRAME-S".to_string())),
            ("tab".to_string(), Some(tab)),
        ];
        assert_eq!(asked, expected);
    }

    /// ISSUE-18: by default the reply is one line per request, oldest
    /// first, without headers or bodies, then one line per WebSocket frame;
    /// without frames, no WebSocket line unless only frames were asked for.
    #[tokio::test]
    async fn default_reply_is_one_line_per_request() {
        // Given a tab that logged two requests and two frames
        let handler = McpHandler::new_test_with_port(spawn_mock_chrome_server().await);
        setup_mock_data(&handler).await;
        let read = |args: serde_json::Value| {
            let params = crate::handler::cdp_domains::tests::call("get_network_logs", args);
            GetNetworkLogsTool::handle(params, &handler)
        };
        // When get_network_logs runs without options
        let reply = read(json!({})).await.unwrap();
        // Then each request and frame is one line, in order
        let text = reply.content[0].as_text().unwrap().to_string();
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[0].starts_with("2 request(s), oldest first"), "{text}");
        assert_eq!(
            lines[1],
            "req-1 GET https://example.com/api/v1 => 200 OK [XHR]"
        );
        assert_eq!(
            lines[2],
            "req-2 GET https://google.com/search => 200 OK [Document]"
        );
        assert_eq!(lines[3], "2 WebSocket frame(s), by connection:");
        assert_eq!(
            lines[4],
            "ws-1 sent wss://socket.com/feed (12 bytes): hello server"
        );
        assert_eq!(
            lines[5],
            "ws-1 received wss://socket.com/feed (14 bytes): welcome client"
        );
        assert!(!text.contains("request_headers"), "{text}");
        // And without frames there is no WebSocket line, unless only frames were asked for
        handler
            .default_session
            .network_state
            .lock()
            .await
            .ws_frames
            .clear();
        let reply = read(json!({})).await.unwrap();
        assert!(!reply.content[0].as_text().unwrap().contains("WebSocket"));
        let reply = read(json!({"type_filter": "websocket"})).await.unwrap();
        assert_eq!(
            reply.content[0].as_text().unwrap(),
            "0 WebSocket frame(s), by connection:"
        );
    }

    /// ws-1 with two frames, then closed; ws-2 failed without frames.
    async fn setup_closed_connections(handler: &McpHandler) {
        setup_mock_data(handler).await;
        let mut st = handler.default_session.network_state.lock().await;
        st.insert_ws_connection("ws-1".into(), "wss://socket.com/feed".into());
        let close = crate::handler::WsClose {
            at: 1_700_000_000_000.0,
            code: Some(1001),
            reason: Some("going away".into()),
            was_clean: Some(true),
        };
        st.close_ws_connection("ws-1", close);
        st.insert_ws_connection("ws-2".into(), "wss://chat.io/".into());
        st.fail_ws_connection("ws-2", "Invalid frame header");
    }

    /// #153: a closed or failed WebSocket connection is a line after its
    /// frames (also without frames), with the close code and reason or the
    /// error; include_details lists it under `websocket_closes`.
    #[tokio::test]
    async fn websocket_closes_are_listed() {
        // Given a closed connection and a failed one
        let handler = McpHandler::new_test_with_port(spawn_mock_chrome_server().await);
        setup_closed_connections(&handler).await;
        let read = |args: serde_json::Value| {
            let params = crate::handler::cdp_domains::tests::call("get_network_logs", args);
            GetNetworkLogsTool::handle(params, &handler)
        };
        // When the frames are listed
        let reply = read(json!({"type_filter": "websocket"})).await.unwrap();
        // Then each connection's close follows its frames
        let text = reply.content[0].as_text().unwrap().to_string();
        let lines: Vec<&str> = text.lines().take(5).collect();
        assert_eq!(
            lines,
            [
                "2 WebSocket frame(s) and 2 closed or failed connection(s), by connection:",
                "ws-1 sent wss://socket.com/feed (12 bytes): hello server",
                "ws-1 received wss://socket.com/feed (14 bytes): welcome client",
                "ws-1 closed wss://socket.com/feed: code 1001 going away",
                "ws-2 failed wss://chat.io/: Invalid frame header",
            ]
        );
        // And the details say when and why
        let args = json!({"type_filter": "websocket", "include_details": true});
        let reply = read(args).await.unwrap();
        let json: serde_json::Value =
            serde_json::from_str(reply.content[0].as_text().unwrap()).unwrap();
        assert_eq!(
            json["websocket_closes"],
            json!({
                "ws-1": {"url": "wss://socket.com/feed", "closed_at": 1_700_000_000_000.0,
                    "close_code": 1001, "close_reason": "going away", "was_clean": true},
                "ws-2": {"url": "wss://chat.io/", "error": "Invalid frame header"}
            })
        );
    }

    /// #154: a close without a code (Chrome's, or a navigation's) gives
    /// its reason when there is one.
    #[test]
    fn a_close_without_a_code_gives_its_reason() {
        let navigated = WsConnection {
            url: "ws://a/feed".into(),
            closed_at: Some(1.0),
            close_reason: Some("the page navigated away".into()),
            ..Default::default()
        };
        assert_eq!(
            close_line("ws-1", &navigated, None),
            "ws-1 closed ws://a/feed: the page navigated away"
        );
        let bare = WsConnection {
            close_reason: None,
            ..navigated
        };
        assert_eq!(close_line("ws-1", &bare, None), "ws-1 closed ws://a/feed");
        // #383: and the time since the page started, when it is known
        let since = Some("+1.50s".to_string());
        assert_eq!(
            close_line("ws-1", &bare, since),
            "ws-1 closed ws://a/feed: +1.50s"
        );
    }

    /// #468: a reply that lists what a full log keeps says what it left out of
    /// it, in the summary and in the details; a `clear` is told once, and
    /// `request_id` says how many are kept when it finds none.
    #[tokio::test]
    async fn a_full_log_says_so_in_the_reply() {
        use crate::handler::{MAX_REQUESTS_PER_NAVIGATION, MAX_WS_FRAMES_PER_CONNECTION};
        // Given a page with 2 requests and 1 frame more than the log keeps
        let state = std::sync::Arc::new(tokio::sync::Mutex::new(Default::default()));
        {
            let mut st: tokio::sync::MutexGuard<'_, crate::handler::NetworkState> =
                state.lock().await;
            for n in 0..MAX_REQUESTS_PER_NAVIGATION + 2 {
                let request = NetworkRequest {
                    url: format!("http://a/{n}"),
                    ..Default::default()
                };
                st.insert_request(format!("r{n}"), request);
            }
            st.insert_ws_connection("s".into(), "ws://a/".into());
            for _ in 0..=MAX_WS_FRAMES_PER_CONNECTION {
                let frame = WebSocketFrame::new("ws://a/".into(), "x".into(), true, 9.0);
                st.push_ws_frame("s".into(), frame);
            }
        }
        let read = async |args: serde_json::Value| {
            let args: GetNetworkLogsTool = serde_json::from_value(args).unwrap();
            let snapshot = args.collect(&state).await;
            args.finish(snapshot, vec!["another".into()])
        };
        let text = async |args| {
            let reply = read(args).await.unwrap();
            crate::handler::cdp_domains::tests::reply_text(&reply)
        };
        let requests =
            "2 older request(s) were left out: the log keeps the newest 1000 of each navigation";
        let frames = "1 older WebSocket frame(s) of s were left out: the log keeps the newest 500 of each connection";
        // Then the reply says so, of what it lists
        let all = text(json!({})).await;
        assert!(
            all.ends_with(&format!(
                "\nNote: {requests}\nNote: {frames}\nNote: another"
            )),
            "{all}"
        );
        for filter in [json!({"type_filter": "rest"}), json!({"url_filter": "/b"})] {
            let filtered = text(filter).await;
            assert!(filtered.contains(requests) && !filtered.contains(frames));
        }
        let details = text(json!({"type_filter": "websocket", "include_details": true})).await;
        let details: serde_json::Value = serde_json::from_str(&details).unwrap();
        assert_eq!(details["notes"], json!([frames, "another"]));
        // And one request does not, unless the log has it no more
        let one = text(json!({"request_id": "r2"})).await;
        assert!(!one.contains("left out"), "{one}");
        let gone = read(json!({"request_id": "r1"})).await.unwrap_err();
        assert!(gone.to_string().contains("the newest 1000 requests"));
        // And a `clear` that told it is the last to
        assert!(text(json!({"clear": true})).await.contains("left out"));
        assert!(!text(json!({})).await.contains("left out"));
    }

    /// A log with a socket of an earlier page and one of the page shown,
    /// which started at 10 s.
    fn timed_sockets(st: &mut crate::handler::NetworkState) {
        let frame = |text: &str, at| WebSocketFrame::new("ws://a/".into(), text.into(), false, at);
        st.insert_ws_connection("ws-1".into(), "ws://a/".into());
        st.push_ws_frame("ws-1".into(), frame("old", 9_000.0));
        // The old page runs until the new one's answer arrives
        st.push_ws_frame("ws-1".into(), frame("late", 10_050.0));
        st.close_open_ws_connections("the page navigated away");
        st.insert_ws_connection("ws-2".into(), "ws://a/".into());
        st.open_ws_connection("ws-2", 10_100.04);
        st.push_ws_frame("ws-2".into(), frame("one", 12_606.0));
        st.push_ws_frame("ws-2".into(), frame("two", 13_106.0));
    }

    /// #383: each frame and close of the page shown has the time since that
    /// page started, which the page tells; an earlier page's have none,
    /// also when they came after it (it runs until the new one's answer).
    #[tokio::test]
    async fn frames_have_the_time_since_the_page_started() {
        use crate::handler::cdp_domains::tests::{
            call, mock_handler, reply_text, spawn_recording_mock,
        };
        // Given the frames of two pages
        let mock = spawn_recording_mock().await;
        mock.respond_with("Runtime.evaluate", |params| {
            assert_eq!(snippet_of(params), PAGE_START);
            json!({"result": {"result": {"type": "number", "value": 10_000.0}}})
        });
        let handler = mock_handler(mock.http_port);
        let network = handler.default_session.network_state.clone();
        timed_sockets(&mut *network.lock().await);
        let read = async |args| {
            let reply = GetNetworkLogsTool::handle(call("get_network_logs", args), &handler).await;
            reply_text(&reply.unwrap())
        };
        // Then the page's have their time since it started
        let text = read(json!({"type_filter": "websocket"})).await;
        assert_eq!(
            text.lines().collect::<Vec<_>>(),
            [
                "4 WebSocket frame(s) and 1 closed or failed connection(s), by connection (+time since the page shown started):",
                "ws-1 received ws://a/ (3 bytes): old",
                "ws-1 received ws://a/ (4 bytes): late",
                "ws-1 closed ws://a/: the page navigated away",
                "ws-2 received ws://a/ (3 bytes, +2.61s): one",
                "ws-2 received ws://a/ (3 bytes, +3.11s): two",
            ]
        );
        // And the details give the time of each, and of the open connection
        let details = json!({"type_filter": "websocket", "include_details": true});
        let details: serde_json::Value = serde_json::from_str(&read(details).await).unwrap();
        let frames = &details["websocket_frames"];
        assert_eq!(frames["ws-2"][0]["at"], 12_606.0);
        assert_eq!(
            details["websocket_open"],
            json!({"ws-2": {"url": "ws://a/", "opened_at": 10_100.0}})
        );
    }

    /// #383: a page that does not say when it started (a long script holds
    /// it) leaves the times out, with a note; none is asked for without a
    /// frame or a close to list, nor for the details.
    #[tokio::test(start_paused = true)]
    async fn a_page_that_does_not_answer_leaves_the_times_out() {
        // Given a frame, and a page that never answers
        let state = std::sync::Arc::new(tokio::sync::Mutex::new(Default::default()));
        timed_sockets(&mut *state.lock().await);
        let silent = || std::future::pending::<Result<serde_json::Value, ()>>();
        let summary = |args| serde_json::from_value::<GetNetworkLogsTool>(args).unwrap();
        let args = summary(json!({"url_filter": "ws://a/"}));
        let mut snapshot = args.collect(&state).await;
        // Then the reply says so, without times
        let note = snapshot.read_page_start(&args, silent()).await;
        assert_eq!(note.as_deref(), Some(NO_PAGE_START));
        assert_eq!(snapshot.since_start(false, 12_606.0), None);
        // And nothing is asked for when no frame or the details are listed
        for args in [
            json!({"url_filter": "nowhere"}),
            json!({"type_filter": "rest"}),
            json!({"include_details": true}),
        ] {
            let args = summary(args);
            let mut snapshot = args.collect(&state).await;
            assert_eq!(snapshot.read_page_start(&args, silent()).await, None);
        }
    }

    /// #383: the details list an open socket no frame came on yet, with
    /// the time it opened, unless frames of a kind are asked for; a `clear`
    /// that returned it leaves it out, until a frame comes.
    #[tokio::test]
    async fn an_open_socket_without_frames_is_in_the_details() {
        // Given an open socket, one whose server did not answer yet, and
        // one whose frames were cleared
        let state = std::sync::Arc::new(tokio::sync::Mutex::new(Default::default()));
        let frame = || WebSocketFrame::new("ws://a/quiet".into(), "x".into(), true, 9.0);
        {
            let mut st: tokio::sync::MutexGuard<'_, crate::handler::NetworkState> =
                state.lock().await;
            for id in ["quiet", "unanswered", "cleared"] {
                st.insert_ws_connection(id.into(), format!("ws://a/{id}"));
            }
            st.open_ws_connection("quiet", 7.0);
            st.open_ws_connection("cleared", 7.0);
            st.push_ws_frame("cleared".into(), frame());
            st.ws_frames.get_mut("cleared").unwrap().clear();
        }
        let open = async |args: serde_json::Value| {
            let args: GetNetworkLogsTool = serde_json::from_value(args).unwrap();
            let snapshot = args.collect(&state).await;
            let reply = args.finish(snapshot, Vec::new()).unwrap();
            let text = crate::handler::cdp_domains::tests::reply_text(&reply);
            let details = serde_json::from_str::<serde_json::Value>(&text).ok();
            details.map(|mut details| details["websocket_open"].take())
        };
        let quiet = json!({"quiet": {"url": "ws://a/quiet", "opened_at": 7.0}});
        // When the details are listed, Then it is the only one there
        for (filters, expected) in [
            (json!({}), &quiet),
            (json!({"url_filter": "QUIET"}), &quiet),
            (json!({"url_filter": "elsewhere"}), &json!(null)),
            (json!({"ws_direction_filter": "sent"}), &json!(null)),
            (json!({"ws_content_filter": "x"}), &json!(null)),
            (json!({"type_filter": "rest"}), &json!(null)),
        ] {
            let mut args = filters.clone();
            args["include_details"] = json!(true);
            assert_eq!(open(args).await.as_ref(), Some(expected), "{filters}");
        }
        // And a clear that did not return it (the summary, the requests,
        // another socket's) keeps it, one that did does not
        let clear =
            |details, url| json!({"include_details": details, "url_filter": url, "clear": true});
        assert_eq!(open(clear(false, "")).await, None);
        let requests = json!({"include_details": true, "type_filter": "rest", "clear": true});
        assert_eq!(open(requests).await, Some(json!(null)));
        assert_eq!(open(clear(true, "elsewhere")).await, Some(json!(null)));
        assert_eq!(open(clear(true, "")).await, Some(quiet.clone()));
        let details = json!({"include_details": true});
        assert_eq!(open(details.clone()).await, Some(json!(null)));
        // And its first frame lists it again
        state.lock().await.push_ws_frame("quiet".into(), frame());
        assert_eq!(open(details).await, Some(quiet));
    }

    /// #153: a payload search leaves the closes out; `clear` forgets a
    /// closed connection with no frame left.
    #[tokio::test]
    async fn websocket_closes_follow_the_filters_and_clear() {
        // Given a closed connection and a failed one
        let handler = McpHandler::new_test_with_port(spawn_mock_chrome_server().await);
        setup_closed_connections(&handler).await;
        let read = |args: serde_json::Value| {
            let params = crate::handler::cdp_domains::tests::call("get_network_logs", args);
            GetNetworkLogsTool::handle(params, &handler)
        };
        // When a payload is searched, Then no close is listed
        let args = json!({"ws_content_filter": "welcome", "type_filter": "websocket"});
        let reply = read(args).await.unwrap();
        assert!(!reply.content[0].as_text().unwrap().contains("closed"));
        // And clear forgets the ended connections with no frame left
        let args = json!({"type_filter": "websocket", "clear": true});
        read(args).await.unwrap();
        let st = handler.default_session.network_state.lock().await;
        assert!(st.ws_connections.is_empty(), "{:?}", st.ws_connections);
        assert!(st.ws_frames.is_empty());
    }

    /// #337: a close a clear returned is not listed again, though frames
    /// of the other direction are left; the connection is forgotten once
    /// a clear returns them too.
    #[tokio::test]
    async fn a_close_returned_by_a_clear_is_not_listed_again() {
        // Given a closed connection with a sent and a received frame
        let handler = McpHandler::new_test_with_port(spawn_mock_chrome_server().await);
        setup_closed_connections(&handler).await;
        let read = |args: serde_json::Value| async {
            let params = crate::handler::cdp_domains::tests::call("get_network_logs", args);
            let reply = GetNetworkLogsTool::handle(params, &handler).await.unwrap();
            reply.content[0].as_text().unwrap().to_string()
        };
        let ended = |text: &str| {
            let words = text
                .lines()
                .map(|l| l.split(' ').nth(1).unwrap_or_default());
            words.filter(|w| *w == "closed" || *w == "failed").count()
        };
        // When a clear returns the sent frames and the closes
        let sent =
            json!({"type_filter": "websocket", "ws_direction_filter": "sent", "clear": true});
        let returned = read(sent).await;
        // Then the next call lists the received frame without the closes
        let next = read(json!({"type_filter": "websocket"})).await;
        assert_eq!(ended(&returned), 2, "{returned}");
        assert_eq!(ended(&next), 0, "{next}");
        assert!(next.contains("ws-1 received"), "{next}");
        // And a clear of the received frames returns no close again, and
        // forgets the connection
        let received =
            json!({"type_filter": "websocket", "ws_direction_filter": "received", "clear": true});
        let again = read(received).await;
        assert_eq!(ended(&again), 0, "{again}");
        let st = handler.default_session.network_state.lock().await;
        assert!(st.ws_connections.is_empty(), "{:?}", st.ws_connections);
        assert!(st.ws_frames.is_empty());
    }

    /// #436: with `current_navigation_only` no frame nor close of an earlier
    /// page's socket is returned, nor removed by a `clear`.
    #[tokio::test]
    async fn an_earlier_pages_sockets_are_not_the_current_ones() {
        // Given the sockets of two pages, the page shown with a quiet one too
        let state = std::sync::Arc::new(tokio::sync::Mutex::new(Default::default()));
        {
            let mut st: tokio::sync::MutexGuard<'_, crate::handler::NetworkState> =
                state.lock().await;
            timed_sockets(&mut st);
            st.insert_ws_connection("ws-3".into(), "ws://a/".into());
            st.open_ws_connection("ws-3", 10_200.0);
        }
        let listed = async |args: serde_json::Value| {
            let mut args: GetNetworkLogsTool = serde_json::from_value(args).unwrap();
            args.include_details = Some(true);
            let snapshot = args.collect(&state).await;
            let frames = snapshot.frames.values().flatten();
            let mut texts: Vec<_> = frames.map(|f| f.payload_data.clone()).collect();
            texts.extend(snapshot.closes.keys().map(|id| format!("{id} closed")));
            texts.extend(snapshot.quiet.keys().map(|id| format!("{id} open")));
            texts.sort();
            texts
        };
        // When the current navigation's are cleared, Then only those of the
        // page shown are returned
        let current = json!({"current_navigation_only": true, "clear": true});
        assert_eq!(listed(current.clone()).await, ["one", "two", "ws-3 open"]);
        assert!(listed(current).await.is_empty());
        // And the earlier page's are left
        assert_eq!(listed(json!({})).await, ["late", "old", "ws-1 closed"]);
    }

    /// #436 (Chrome): so are the frames of a socket that was open before the
    /// server attached to the browser, of which Chrome tells no more than its
    /// frames.
    #[tokio::test]
    async fn an_earlier_pages_frames_of_an_unseen_socket_are_not_the_current_ones() {
        let state = std::sync::Arc::new(tokio::sync::Mutex::new(Default::default()));
        let frame = |text: &str| {
            let (url, text) = ("ws://a/".to_string(), text.to_string());
            crate::handler::WebSocketFrame::new(url, text, false, 1.0)
        };
        {
            // Given a frame of such a socket, and one of the page shown since
            let mut st: tokio::sync::MutexGuard<'_, crate::handler::NetworkState> =
                state.lock().await;
            st.push_ws_frame("unseen".into(), frame("old"));
            st.close_open_ws_connections("the page navigated away");
            st.push_ws_frame("unseen too".into(), frame("new"));
        }
        // When the frames of the current navigation are listed, Then it is one
        let listed = async |args: serde_json::Value| {
            let args: GetNetworkLogsTool = serde_json::from_value(args).unwrap();
            let snapshot = args.collect(&state).await;
            let frames = snapshot.frames.values().flatten();
            frames.map(|f| f.payload_data.clone()).collect::<Vec<_>>()
        };
        let current = json!({"current_navigation_only": true, "include_details": true});
        assert_eq!(listed(current).await, ["new"]);
        assert_eq!(listed(json!({"include_details": true})).await.len(), 2);
    }

    /// #211 (Chrome): a request of the tab's service worker says so.
    #[test]
    fn service_worker_requests_say_so() {
        let worker = NetworkRequest {
            url: "http://a/api".into(),
            method: "GET".into(),
            response_status: Some(200),
            resource_type: Some("Fetch".into()),
            target_type: Some(crate::handler::SERVICE_WORKER.into()),
            ..Default::default()
        };
        assert_eq!(
            summary_line("r9", &worker),
            "r9 GET http://a/api => 200 [Fetch] [service worker]"
        );
    }

    /// ISSUE-18: a failed or unanswered request says so; a long URL is cut.
    #[test]
    fn summary_lines_show_failures() {
        let failed = NetworkRequest {
            url: "http://nope.invalid/".into(),
            method: "GET".into(),
            error: Some("net::ERR_NAME_NOT_RESOLVED".into()),
            ..Default::default()
        };
        assert_eq!(
            summary_line("r1", &failed),
            "r1 GET http://nope.invalid/ => failed: net::ERR_NAME_NOT_RESOLVED"
        );
        let pending = NetworkRequest {
            url: "http://a/x".into(),
            method: "POST".into(),
            ..Default::default()
        };
        assert_eq!(
            summary_line("r2", &pending),
            "r2 POST http://a/x => pending"
        );
        let long = NetworkRequest {
            url: format!("http://a/{}", "q".repeat(500)),
            method: "GET".into(),
            response_status: Some(204),
            ..Default::default()
        };
        let line = summary_line("r3", &long);
        assert!(line.len() < 260 && line.contains("… => 204"), "{line}");
        // ISSUE-78: a stream the page closed is not a failure
        let closed = NetworkRequest {
            url: "http://a/sse".into(),
            method: "GET".into(),
            response_status: Some(200),
            response_status_text: Some("OK".into()),
            resource_type: Some("EventSource".into()),
            canceled_by_page: true,
            ..Default::default()
        };
        assert_eq!(
            summary_line("r4", &closed),
            "r4 GET http://a/sse => 200 OK, canceled by the page [EventSource]"
        );
    }

    /// ISSUE-18: request_id expands one request (headers, body); an id the
    /// tab did not log fails saying where ids come from.
    #[tokio::test]
    async fn request_id_expands_one_request() {
        let handler = McpHandler::new_test_with_port(spawn_mock_chrome_server().await);
        setup_mock_data(&handler).await;
        let read = |args: serde_json::Value| {
            let params = crate::handler::cdp_domains::tests::call("get_network_logs", args);
            GetNetworkLogsTool::handle(params, &handler)
        };
        let reply = read(json!({"request_id": "req-1"})).await.unwrap();
        let one: serde_json::Value =
            serde_json::from_str(reply.content[0].as_text().unwrap()).unwrap();
        assert_eq!(one["request_id"], "req-1");
        assert_eq!(one["url"], "https://example.com/api/v1");
        assert!(one.get("request_headers").is_some(), "{one}");
        let error = read(json!({"request_id": "nope"}))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("'nope'") && error.contains("summary"),
            "{error}"
        );
    }

    /// ISSUE-78: a body over the limit says so with its size, instead of a
    /// bare null (both browsers).
    #[test]
    fn bodies_over_the_limit_say_their_size() {
        let args: GetNetworkLogsTool =
            serde_json::from_value(json!({"include_details": true})).unwrap();
        let big = answered(json!({"Content-Length": "3000000"}), None);
        let snapshot = NetworkSnapshot {
            requests: HashMap::from([("r1".to_string(), big)]),
            current_ids: HashSet::from(["r1".to_string()]),
            order: vec!["r1".to_string()],
            ..Default::default()
        };
        let reply = args.finish(snapshot, Vec::new()).unwrap();
        let text = crate::handler::cdp_domains::tests::reply_text(&reply);
        let output: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            output["requests"]["r1"]["response_body_omitted"],
            "3000000 bytes, over the 2000000-byte limit of get_network_logs"
        );
    }

    /// #278: a body without `Content-Length` (sent in chunks) is judged by
    /// the size the browser reported once it finished: over the limit it
    /// is not asked for, and says its size; within it, it is.
    #[test]
    fn a_body_without_content_length_is_judged_by_its_size() {
        // Given chunked responses of 2 500 000 and 12 bytes
        let chunked = |size: u64| NetworkRequest {
            body_size: Some(size),
            ..answered(json!({"Transfer-Encoding": "chunked"}), None)
        };
        let current = HashSet::from(["big".to_string(), "small".to_string()]);
        // Then only the small one is asked for
        assert!(!wants_body("big", &chunked(2_500_000), &current));
        assert!(wants_body("small", &chunked(12), &current));
        // And the big one says its size
        let output = requests_json(HashMap::from([("big".to_string(), chunked(2_500_000))]));
        assert_eq!(
            output["big"]["response_body_omitted"],
            "2500000 bytes, over the 2000000-byte limit of get_network_logs"
        );
    }

    /// #301 (Chrome): Chrome keeps no response body of a tab's earlier
    /// navigations ("No resource with given identifier found", measured on
    /// Chrome 158): such a request says why its body is missing, instead
    /// of a bare null; one of the current navigation, still loading, or
    /// with its body, says nothing.
    #[test]
    fn earlier_navigations_say_why_their_body_is_missing() {
        // Given an answered request of an earlier navigation, and others
        let old = answered(json!({}), None);
        let loading = NetworkRequest {
            finished: false,
            ..old.clone()
        };
        let with_body = NetworkRequest {
            response_body: Some("ok".into()),
            ..old.clone()
        };
        let mut requests = HashMap::from([
            ("old".to_string(), old.clone()),
            ("current".to_string(), old),
            ("loading".to_string(), loading),
            ("kept".to_string(), with_body),
        ]);
        // When the missing bodies are noted
        note_earlier_bodies(&mut requests, &HashSet::from(["current".to_string()]));
        // Then only the earlier navigation's answered request says why
        let noted = |id: &str| requests[id].response_body_omitted.clone();
        assert_eq!(noted("old").as_deref(), Some(EARLIER_BODY));
        assert_eq!(
            (noted("current"), noted("loading"), noted("kept")),
            (None, None, None)
        );
    }

    /// ISSUE-78: a redirected request is found by the URL of any hop, and
    /// its summary line says where it started.
    #[tokio::test]
    async fn redirect_hops_are_matched_and_summarized() {
        let state = std::sync::Arc::new(tokio::sync::Mutex::new(
            crate::handler::NetworkState::default(),
        ));
        let hop = |url: &str, location: &str| crate::handler::RedirectHop {
            url: url.into(),
            status: Some(302),
            location: Some(location.into()),
        };
        let request = NetworkRequest {
            url: "http://a/api/json".into(),
            method: "GET".into(),
            response_status: Some(200),
            redirects: vec![
                hop("http://a/redirect?n=2", "/redirect?n=1"),
                hop("http://a/redirect?n=1", "/api/json"),
            ],
            ..Default::default()
        };
        state.lock().await.insert_request("R1".into(), request);
        let args: GetNetworkLogsTool =
            serde_json::from_value(json!({"url_filter": "/REDIRECT"})).unwrap();
        let snapshot = args.collect(&state).await;
        let text = crate::handler::cdp_domains::tests::reply_text(
            &args.finish(snapshot, Vec::new()).unwrap(),
        );
        assert!(
            text.contains(
                "R1 GET http://a/api/json => 200 (after 2 redirects from http://a/redirect?n=2)"
            ),
            "{text}"
        );
    }

    /// AUD-OB-13: Chrome does not fetch a body over BODY_LIMIT (Firefox
    /// does not keep one): bodies that large are slow, and huge ones would
    /// drop the connection.
    #[tokio::test]
    async fn bodies_over_the_limit_are_not_fetched() {
        use crate::handler::cdp_domains::tests::{mock_handler, spawn_recording_mock};
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let target = handler
            .session(None)
            .await
            .unwrap()
            .target(None)
            .await
            .unwrap();
        let mut requests = HashMap::from([
            (
                "big".to_string(),
                answered(json!({"content-length": "20000000"}), None),
            ),
            (
                "small".to_string(),
                answered(json!({"Content-Length": "12"}), None),
            ),
        ]);
        let current = HashSet::from(["big".to_string(), "small".to_string()]);
        fetch_bodies(&target, &mut requests, &current).await;
        let fetched = mock.commands_named("Network.getResponseBody");
        assert_eq!(fetched.len(), 1);
        assert_eq!(fetched[0].params["requestId"], "small");
    }

    #[tokio::test]
    async fn test_get_network_logs_filter_type_rest() {
        let handler = McpHandler::new_test_with_port(spawn_mock_chrome_server().await);
        setup_mock_data(&handler).await;

        let params: CallToolRequestParams = serde_json::from_value(json!({
            "name": "get_network_logs",
            "arguments": {
                "include_details": true,
                "type_filter": "rest"
            }
        }))
        .unwrap();

        let result = GetNetworkLogsTool::handle(params, &handler).await.unwrap();
        let json: serde_json::Value =
            serde_json::from_str(result.content[0].as_text().unwrap()).unwrap();

        assert!(json.get("requests").is_some());
        assert!(json.get("websocket_frames").is_none());
        assert_eq!(json["requests"].as_object().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn test_get_network_logs_filter_type_websocket() {
        let handler = McpHandler::new_test_with_port(spawn_mock_chrome_server().await);
        setup_mock_data(&handler).await;

        let params: CallToolRequestParams = serde_json::from_value(json!({
            "name": "get_network_logs",
            "arguments": {
                "include_details": true,
                "type_filter": "websocket"
            }
        }))
        .unwrap();

        let result = GetNetworkLogsTool::handle(params, &handler).await.unwrap();
        let json: serde_json::Value =
            serde_json::from_str(result.content[0].as_text().unwrap()).unwrap();

        assert!(json.get("requests").is_none());
        assert!(json.get("websocket_frames").is_some());
        assert_eq!(json["websocket_frames"].as_object().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn test_get_network_logs_filter_url() {
        let handler = McpHandler::new_test_with_port(spawn_mock_chrome_server().await);
        setup_mock_data(&handler).await;

        let params: CallToolRequestParams = serde_json::from_value(json!({
            "name": "get_network_logs",
            "arguments": {
                "include_details": true,
                "url_filter": "example.com"
            }
        }))
        .unwrap();

        let result = GetNetworkLogsTool::handle(params, &handler).await.unwrap();
        let json: serde_json::Value =
            serde_json::from_str(result.content[0].as_text().unwrap()).unwrap();

        assert_eq!(json["requests"].as_object().unwrap().len(), 1);
        assert!(json["requests"].as_object().unwrap().contains_key("req-1"));
        assert_eq!(json["websocket_frames"].as_object().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn test_get_network_logs_ws_direction_sent() {
        let handler = McpHandler::new_test_with_port(spawn_mock_chrome_server().await);
        setup_mock_data(&handler).await;

        let params: CallToolRequestParams = serde_json::from_value(json!({
            "name": "get_network_logs",
            "arguments": {
                "include_details": true,
                "type_filter": "websocket",
                "ws_direction_filter": "sent"
            }
        }))
        .unwrap();

        let result = GetNetworkLogsTool::handle(params, &handler).await.unwrap();
        let json: serde_json::Value =
            serde_json::from_str(result.content[0].as_text().unwrap()).unwrap();

        let frames = &json["websocket_frames"]["ws-1"];
        assert_eq!(frames.as_array().unwrap().len(), 1);
        assert!(frames[0]["is_sent"].as_bool().unwrap());
    }

    #[tokio::test]
    async fn test_get_network_logs_ws_content_filter() {
        let handler = McpHandler::new_test_with_port(spawn_mock_chrome_server().await);
        setup_mock_data(&handler).await;

        let params: CallToolRequestParams = serde_json::from_value(json!({
            "name": "get_network_logs",
            "arguments": {
                "include_details": true,
                "ws_content_filter": "welcome"
            }
        }))
        .unwrap();

        let result = GetNetworkLogsTool::handle(params, &handler).await.unwrap();
        let json: serde_json::Value =
            serde_json::from_str(result.content[0].as_text().unwrap()).unwrap();

        let frames = &json["websocket_frames"]["ws-1"];
        assert_eq!(frames.as_array().unwrap().len(), 1);
        assert!(
            frames[0]["payload_data"]
                .as_str()
                .unwrap()
                .contains("welcome")
        );
    }

    #[tokio::test]
    async fn test_get_network_logs_clear() {
        let handler = McpHandler::new_test_with_port(spawn_mock_chrome_server().await);
        setup_mock_data(&handler).await;

        let params: CallToolRequestParams = serde_json::from_value(json!({
            "name": "get_network_logs",
            "arguments": {
                "include_details": true,
                "clear": true
            }
        }))
        .unwrap();

        // First call should return data
        let result1 = GetNetworkLogsTool::handle(params.clone(), &handler)
            .await
            .unwrap();
        let json1: serde_json::Value =
            serde_json::from_str(result1.content[0].as_text().unwrap()).unwrap();
        assert!(!json1["requests"].as_object().unwrap().is_empty());

        // Second call should be empty
        let result2 = GetNetworkLogsTool::handle(params, &handler).await.unwrap();
        let json2: serde_json::Value =
            serde_json::from_str(result2.content[0].as_text().unwrap()).unwrap();
        assert!(json2["requests"].as_object().unwrap().is_empty());
        assert!(json2["websocket_frames"].as_object().unwrap().is_empty());
    }

    /// AUD-OB-04 / AUD-OB-05: `clear` removes only what the call returned
    /// (it used to empty every request and frame whatever the filters), and
    /// a live connection keeps its URL.
    #[tokio::test]
    async fn clear_removes_only_the_returned_entries() {
        let handler = McpHandler::new_test_with_port(spawn_mock_chrome_server().await);
        setup_mock_data(&handler).await;
        handler
            .default_session
            .network_state
            .lock()
            .await
            .insert_ws_connection("ws-1".into(), "wss://socket.com/feed".into());
        let read = |args: serde_json::Value| {
            let handler = &handler;
            async move {
                let params = crate::handler::cdp_domains::tests::call("get_network_logs", args);
                let reply = GetNetworkLogsTool::handle(params, handler).await.unwrap();
                serde_json::from_str::<serde_json::Value>(reply.content[0].as_text().unwrap())
                    .unwrap()
            }
        };
        // When the example.com request is read with clear
        let cleared =
            read(json!({"url_filter": "example.com", "type_filter": "rest", "clear": true, "include_details": true})).await;
        assert_eq!(cleared["requests"].as_object().unwrap().len(), 1);
        // Then the other request and every frame are still there
        let rest = read(json!({"include_details": true})).await;
        let ids: Vec<&String> = rest["requests"].as_object().unwrap().keys().collect();
        assert_eq!(ids, ["req-2"]);
        assert!(
            !rest["websocket_frames"]["ws-1"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        // And clearing the frames keeps the connection's URL for later ones
        read(json!({"type_filter": "websocket", "clear": true, "include_details": true})).await;
        let mut st = handler.default_session.network_state.lock().await;
        assert!(st.ws_frames.get_mut("ws-1").is_none_or(|f| f.is_empty()));
        assert_eq!(st.ws_url("ws-1"), "wss://socket.com/feed");
    }

    /// SEC-19: Sensitive headers are redacted by default.
    #[test]
    fn sensitive_headers_are_redacted_by_default() {
        // Given a captured request with Authorization, Cookie and Accept headers
        let request = crate::handler::NetworkRequest {
            url: "https://a/".into(),
            method: "GET".into(),
            resource_type: None,
            request_headers: Some(
                json!({"Authorization": "Bearer t", "cookie": "s=1", "Accept": "*/*"}),
            ),
            request_post_data: None,
            response_status: Some(200),
            response_status_text: None,
            response_headers: Some(json!({"Set-Cookie": "s=2"})),
            ..Default::default()
        };
        let mut requests = std::collections::HashMap::from([("R1".to_string(), request)]);
        // When the default (redacting) path runs
        redact_requests(&mut requests);
        // Then credential headers are hidden and the rest is intact
        let r = &requests["R1"];
        let req = r.request_headers.as_ref().unwrap();
        assert_eq!(req["Authorization"], crate::cli::REDACTED);
        assert_eq!(req["cookie"], crate::cli::REDACTED);
        assert_eq!(req["Accept"], "*/*");
        assert_eq!(
            r.response_headers.as_ref().unwrap()["Set-Cookie"],
            crate::cli::REDACTED
        );
    }

    /// AUD-OB-03: request bodies and API-key style headers are redacted by
    /// default too (a login POST body used to reach the agent in full).
    #[test]
    fn request_bodies_and_token_headers_are_redacted_by_default() {
        // Given a login POST with API-key and CSRF headers
        let headers = json!({
            "X-Api-Key": "k", "X-CSRF-Token": "c", "x-goog-api-key": "g",
            "X-Session-Id": "s", "WWW-Authenticate": "Basic", "Content-Type": "text/plain"
        });
        let request = crate::handler::NetworkRequest {
            url: "https://a/login".into(),
            method: "POST".into(),
            request_headers: Some(headers),
            request_post_data: Some("user=alice&password=AUDIT-SECRET-PW".into()),
            response_status: Some(200),
            ..Default::default()
        };
        let mut requests = std::collections::HashMap::from([("R1".to_string(), request)]);
        // When the default (redacting) path runs
        redact_requests(&mut requests);
        // Then the body and every credential-like header are hidden
        let r = &requests["R1"];
        assert_eq!(r.request_post_data.as_deref(), Some(crate::cli::REDACTED));
        let req = r.request_headers.as_ref().unwrap();
        for name in [
            "X-Api-Key",
            "X-CSRF-Token",
            "x-goog-api-key",
            "X-Session-Id",
        ] {
            assert_eq!(req[name], crate::cli::REDACTED, "{name}");
        }
        // And challenges and ordinary headers stay readable
        assert_eq!(req["WWW-Authenticate"], "Basic");
        assert_eq!(req["Content-Type"], "text/plain");
    }
}
