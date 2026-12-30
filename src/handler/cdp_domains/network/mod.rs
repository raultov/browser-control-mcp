pub mod get_network_logs;
pub mod set_offline;

use crate::handler::NetworkRequest;
use crate::handler::NetworkState;
use crate::handler::WebSocketFrame;
use crate::util::json::str_field;
use cdp_browser_lite::WsResponse;
use std::sync::Arc;
use tokio::sync::Mutex;

pub(crate) async fn process_network_event(event: &WsResponse, state: &Arc<Mutex<NetworkState>>) {
    let (Some(method), Some(params)) = (event.method.as_deref(), &event.params) else {
        return;
    };
    let Some(request_id) = str_field(params, "requestId") else {
        return;
    };
    let mut st = state.lock().await;
    st.learn_clock(params);
    match method {
        "Network.requestWillBeSent" => on_request(&mut st, request_id, params),
        "Network.responseReceived" => on_response(&mut st, request_id, params),
        "Network.loadingFailed" => on_failure(&mut st, request_id, params),
        "Network.loadingFinished" => on_finished(&mut st, request_id, params),
        "Network.dataReceived" => on_data(&mut st, request_id, params),
        "Network.requestWillBeSentExtraInfo" | "Network.responseReceivedExtraInfo" => {
            let response = method == "Network.responseReceivedExtraInfo";
            st.note_extra_info(request_id, response, extra_info(params, response));
        }
        "Network.webSocketCreated" => {
            let url = str_field(params, "url").unwrap_or("").to_string();
            st.insert_ws_connection(request_id.to_string(), url);
        }
        "Network.webSocketHandshakeResponseReceived" => on_ws_answer(&mut st, request_id, params),
        // #153: a socket that closed or failed looked open.
        "Network.webSocketClosed" => {
            let close = crate::handler::WsClose {
                at: st.event_time(params),
                ..Default::default()
            };
            st.close_ws_connection(request_id, close);
        }
        "Network.webSocketFrameError" => {
            let error = str_field(params, "errorMessage").unwrap_or("frame error");
            st.fail_ws_connection(request_id, error);
        }
        "Network.webSocketFrameSent" => on_ws_frame(&mut st, request_id, params, true),
        "Network.webSocketFrameReceived" => on_ws_frame(&mut st, request_id, params, false),
        _ => {}
    }
}

/// The ExtraInfo of a `Network.requestWillBeSentExtraInfo` (`response`
/// false) or `Network.responseReceivedExtraInfo` event's `params`.
fn extra_info(params: &serde_json::Value, response: bool) -> crate::handler::ExtraInfo {
    let status = params
        .get("statusCode")
        .and_then(serde_json::Value::as_i64)
        .filter(|_| response);
    let text = str_field(params, "headersText").and_then(crate::handler::status_text);
    crate::handler::ExtraInfo {
        headers: params.get("headers").cloned().unwrap_or_default(),
        status: status.map(|status| (status, text)),
        stamp: params
            .pointer("/connectTiming/requestTime")
            .and_then(serde_json::Value::as_f64),
    }
}

/// Whether Chrome says, by `field` of `params`, that a response has no
/// ExtraInfo (absent: it has).
fn without_extra_info(params: &serde_json::Value, field: &str) -> bool {
    params.get(field).and_then(serde_json::Value::as_bool) == Some(false)
}

fn on_request(st: &mut NetworkState, request_id: &str, params: &serde_json::Value) {
    let Some(req) = params.get("request") else {
        return;
    };
    // The same event from a second session (a popup's, #141): not a hop.
    let sent_at = params.get("timestamp").and_then(serde_json::Value::as_f64);
    if sent_at.is_some()
        && st
            .find_request_mut(request_id)
            .is_some_and(|known| known.sent_at == sent_at)
    {
        return;
    }
    // A redirect: the hop's response comes with the next request only.
    if let Some(hop) = params.get("redirectResponse")
        && let Some(previous) = st.find_request_mut(request_id)
    {
        answer(previous, hop);
        if without_extra_info(params, "redirectHasExtraInfo") {
            st.note_hop_without_extra_info(request_id);
        }
    }
    st.insert_request(
        request_id.to_string(),
        NetworkRequest {
            url: str_field(req, "url").unwrap_or("").to_string(),
            method: str_field(req, "method").unwrap_or("").to_string(),
            request_headers: req.get("headers").cloned(),
            request_post_data: str_field(req, "postData").map(str::to_string),
            // Known from the request on: one never answered has its type too.
            resource_type: str_field(params, "type").map(str::to_string),
            sent_at,
            made_by: made_by(params),
            ..Default::default()
        },
    );
    st.apply_extra_headers(request_id);
}

fn on_response(st: &mut NetworkState, request_id: &str, params: &serde_json::Value) {
    let Some(res) = params.get("response") else {
        return;
    };
    let Some(req) = st.find_request_mut(request_id) else {
        return;
    };
    answer(req, res);
    let headers = res
        .get("encodedDataLength")
        .and_then(serde_json::Value::as_f64);
    req.header_bytes = headers.map_or(0, |bytes| bytes as u64);
    if let Some(kind) = str_field(params, "type") {
        req.resource_type = Some(kind.to_string());
    }
    if without_extra_info(params, "hasExtraInfo") {
        st.note_hop_without_extra_info(request_id);
    }
    st.apply_extra_headers(request_id);
}

/// Who made the request of a `Network.requestWillBeSent` (`params`): the
/// browser for one it calls `Other` with an initiator `other` (the favicon).
fn made_by(params: &serde_json::Value) -> crate::handler::MadeBy {
    let initiator = params.pointer("/initiator/type");
    match (
        str_field(params, "type"),
        initiator.and_then(serde_json::Value::as_str),
    ) {
        (Some("Other"), Some("other")) => crate::handler::MadeBy::Browser,
        _ => crate::handler::MadeBy::Page,
    }
}

/// Records a CDP `Response`'s status and headers on `req`.
fn answer(req: &mut NetworkRequest, response: &serde_json::Value) {
    req.response_status = response.get("status").and_then(serde_json::Value::as_i64);
    req.response_status_text = str_field(response, "statusText").map(str::to_string);
    req.response_headers = response.get("headers").cloned();
}

/// Records that a request finished loading, with the size of its body as
/// received (`encodedDataLength` counts the headers too).
fn on_finished(st: &mut NetworkState, request_id: &str, params: &serde_json::Value) {
    let Some(req) = st.find_request_mut(request_id) else {
        return;
    };
    req.finished = true;
    let received = params
        .get("encodedDataLength")
        .and_then(serde_json::Value::as_f64);
    req.body_size = received.map(|bytes| (bytes as u64).saturating_sub(req.header_bytes));
}

/// Counts the body's bytes a `Network.dataReceived` reports, and notes
/// when they reach the response's `Content-Length` (see
/// [`crate::handler::BodyReceived::arrived`]): counted as received for an
/// encoded body (`Content-Encoding`), decoded otherwise.
fn on_data(st: &mut NetworkState, request_id: &str, params: &serde_json::Value) {
    let Some(req) = st.find_request_mut(request_id) else {
        return;
    };
    let bytes = |key: &str| {
        params
            .get(key)
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
    };
    req.received.decoded += bytes("dataLength");
    req.received.encoded += bytes("encodedDataLength");
    let length = req.response_header("content-length");
    let Some(length) = length.and_then(|l| l.trim().parse::<u64>().ok()) else {
        return;
    };
    let encoded = req
        .response_header("content-encoding")
        .is_some_and(|e| !e.trim().eq_ignore_ascii_case("identity"));
    let got = if encoded {
        req.received.encoded
    } else {
        req.received.decoded
    };
    req.received.arrived = got >= length;
}

/// Records why a request failed (`errorText`, plus why it was blocked or
/// which CORS check failed). One the page canceled after its response
/// arrived (an `EventSource` it closed) did not fail: it keeps its status.
fn on_failure(st: &mut NetworkState, request_id: &str, params: &serde_json::Value) {
    let Some(req) = st.find_request_mut(request_id) else {
        return;
    };
    req.finished = true;
    let canceled = params.get("canceled").and_then(serde_json::Value::as_bool) == Some(true);
    if canceled && req.response_status.is_some() {
        req.canceled_by_page = true;
        return;
    }
    let text = str_field(params, "errorText").unwrap_or("failed");
    let cors = params
        .get("corsErrorStatus")
        .and_then(|status| str_field(status, "corsError"));
    req.error = Some(match (str_field(params, "blockedReason"), cors) {
        (_, Some(cors)) => format!("{text} (blocked by CORS: {cors})"),
        (Some(reason), None) => format!("{text} (blocked: {reason})"),
        (None, None) => text.to_string(),
    });
}

/// The server's answer to a WebSocket's handshake: the socket opened, if it
/// accepts with a `101`, or over HTTP/2 a `200`.
fn on_ws_answer(st: &mut NetworkState, request_id: &str, params: &serde_json::Value) {
    let status = params.pointer("/response/status");
    if let Some(101 | 200) = status.and_then(serde_json::Value::as_u64) {
        let at = st.event_time(params);
        st.open_ws_connection(request_id, at);
    }
}

fn on_ws_frame(st: &mut NetworkState, request_id: &str, params: &serde_json::Value, is_sent: bool) {
    let Some(response) = params.get("response") else {
        return;
    };
    let payload_data = str_field(response, "payloadData").unwrap_or("").to_string();
    let url = st.ws_url(request_id);
    let at = st.event_time(params);
    st.push_ws_frame(
        request_id.to_string(),
        WebSocketFrame::new(url, payload_data, is_sent, at),
    );
}

/// Why a WebSocket connection is closed when its document goes away.
pub(crate) const NAVIGATED_AWAY: &str = "the page navigated away";

/// Why the sockets of a frame that went away are closed (#163, #167).
pub(crate) const FRAME_GONE: &str = "the frame was removed or navigated away";

/// [`process_network_event`] for an event of the tab's whole stream: a
/// main-frame navigation also closes the WebSocket connections the page
/// it replaced left open, as Chrome reports no close for them (#154).
async fn process_tab_event(event: &WsResponse, state: &Arc<Mutex<NetworkState>>) {
    let (Some(method), Some(params)) = (event.method.as_deref(), &event.params) else {
        return;
    };
    if crate::handler::cdp_domains::log::main_frame_commit(method, params).is_some() {
        state.lock().await.close_open_ws_connections(NAVIGATED_AWAY);
    } else if method.starts_with("Network.") {
        process_network_event(event, state).await;
    }
}

/// Feeds the tab's network state. One ordered stream of every domain
/// (filtered in [`process_tab_event`]): a navigation must close the old
/// page's sockets before the new page's open, which separate per-domain
/// tasks would not guarantee.
pub(crate) fn start_network_listener(
    target: &crate::handler::cdp_domains::cdp_target::CdpTarget,
    state: Arc<Mutex<NetworkState>>,
) -> tokio::task::JoinHandle<()> {
    let process = |event, state| async move { process_tab_event(&event, &state).await };
    crate::handler::cdp_domains::event_pump::spawn_state_listener(target, "", state, process)
}

/// [`start_network_listener`] for a frame of another origin (or a worker)
/// on Chrome, whose session is `session`: its requests note it, so their
/// bodies are asked there. Any event of a request counts: the frame's own
/// document is requested by its parent, before the frame's session exists,
/// and only its response reaches the frame's session. Its WebSockets note
/// `frames`, the targets of the frames of another origin it lives in, to
/// be closed when one of them goes (#167), or when the innermost one
/// navigates within its origin, which keeps its target (#173). One ordered
/// stream of every domain, as for the tab: the old document's sockets are
/// closed before the new one's open.
pub(crate) fn start_frame_network_listener(
    target: &crate::handler::cdp_domains::cdp_target::CdpTarget,
    state: Arc<Mutex<NetworkState>>,
    session: String,
    frames: Vec<String>,
) -> tokio::task::JoinHandle<()> {
    let frames = Arc::new(frames);
    let process = move |event, state| {
        process_placed_event(event, state, session.clone(), Arc::clone(&frames))
    };
    crate::handler::cdp_domains::event_pump::spawn_state_listener(target, "", state, process)
}

/// Feeds the tab's request log `state` from the session `session` of its
/// service worker (`target`): its requests are marked so (#211). They are
/// its own: a request of the page it answers is the page's, a request id
/// of the page's session, listed once there. The request of its own
/// script, which has the worker's target id and which its session never
/// sees answered (the browser fetches it), is left out.
pub(crate) fn start_service_worker_network_listener(
    target: &crate::handler::cdp_domains::cdp_target::CdpTarget,
    state: Arc<Mutex<NetworkState>>,
    session: String,
) -> tokio::task::JoinHandle<()> {
    let script = target.page_tab().map(|tab| tab.target_id().to_string());
    let process = move |event, state| marked_event(event, state, (session.clone(), script.clone()));
    crate::handler::cdp_domains::event_pump::spawn_state_listener(target, "Network", state, process)
}

/// [`process_frame_event`] for an event of the service worker's session
/// `session`, its request or WebSocket marked as the worker's; nothing for
/// the request `script` of the worker's own script, whose id is that of the
/// worker's target.
async fn marked_event(
    event: WsResponse,
    state: Arc<Mutex<NetworkState>>,
    (session, script): (String, Option<String>),
) {
    let id = event
        .params
        .as_ref()
        .and_then(|p| str_field(p, "requestId"))
        .map(str::to_string);
    if id.is_some() && id == script {
        return;
    }
    process_frame_event(event, Arc::clone(&state), session).await;
    let Some(id) = id else { return };
    let mut state = state.lock().await;
    if let Some(request) = state.find_request_mut(&id) {
        request.target_type = Some(crate::handler::SERVICE_WORKER.to_string());
    }
    if let Some(worker) = script {
        state.give_ws_connection_to_worker(&id, &worker);
    }
}

/// The id of the frame a `Page.frameNavigated` committed a new document
/// in (`None` for another event).
fn navigated_frame<'a>(method: &str, params: &'a serde_json::Value) -> Option<&'a str> {
    (method == "Page.frameNavigated")
        .then(|| params.get("frame").and_then(|frame| str_field(frame, "id")))
        .flatten()
}

/// [`process_frame_event`], then a socket the frame opened notes the
/// frames it lives in. A new document in the frame itself (its root frame
/// has the id of its target) closes the sockets the old one left open:
/// Chrome reports no close for them (#173).
async fn process_placed_event(
    event: WsResponse,
    state: Arc<Mutex<NetworkState>>,
    session: String,
    frames: Arc<Vec<String>>,
) {
    let (Some(method), Some(params)) = (event.method.as_deref(), &event.params) else {
        return;
    };
    if let Some(navigated) = navigated_frame(method, params) {
        if frames.last().is_some_and(|frame| frame == navigated) {
            let mut state = state.lock().await;
            state.close_ws_connections_in(navigated, FRAME_GONE);
        }
        return;
    }
    if !method.starts_with("Network.") {
        return;
    }
    let created = (event.method.as_deref() == Some("Network.webSocketCreated"))
        .then(|| {
            event
                .params
                .as_ref()
                .and_then(|p| str_field(p, "requestId"))
        })
        .flatten()
        .map(str::to_string);
    process_frame_event(event, Arc::clone(&state), session).await;
    if let Some(id) = created {
        state.lock().await.place_ws_connection(&id, &frames);
    }
}

/// [`process_network_event`] for an event of the frame (or the popup's
/// auto-attached session, see `page_attach`) whose session is `session`,
/// then notes that session on the request.
pub(crate) async fn process_frame_event(
    event: WsResponse,
    state: Arc<Mutex<NetworkState>>,
    session: String,
) {
    process_network_event(&event, &state).await;
    let id = event
        .params
        .as_ref()
        .and_then(|p| str_field(p, "requestId"));
    if let Some(id) = id
        && let Some(request) = state.lock().await.find_request_mut(id)
    {
        request.session = Some(session);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::cdp_domains::tests::make_event;
    use serde_json::json;

    #[tokio::test]
    async fn test_request_will_be_sent() {
        let state = Arc::new(Mutex::new(NetworkState::default()));
        let event = make_event(
            "Network.requestWillBeSent",
            json!({
                "requestId": "req-1",
                "request": {
                    "url": "https://example.com/api",
                    "method": "POST",
                    "headers": { "Content-Type": "application/json" },
                    "postData": "{\"foo\": \"bar\"}"
                }
            }),
        );

        process_network_event(&event, &state).await;

        let st = state.lock().await;
        let reqs = st.iter_all();
        let req = reqs.get("req-1").unwrap();
        assert_eq!(req.url, "https://example.com/api");
        assert_eq!(req.method, "POST");
        assert_eq!(req.request_post_data.as_deref(), Some("{\"foo\": \"bar\"}"));
    }

    /// Chrome's favicon request (`Other`, initiator `other`, as Chrome 158
    /// sends it) is the browser's own, which an input action does not
    /// wait for; an image the page loads, or a document, is not.
    #[tokio::test]
    async fn the_favicon_is_the_browsers_own_request() {
        let state = Arc::new(Mutex::new(NetworkState::default()));
        let sent = |id: &str, url: &str, kind: &str| {
            let request = json!({"url": url, "method": "GET", "headers": {}});
            let params = json!({"requestId": id, "request": request, "type": kind, "initiator": {"type": "other"}});
            make_event("Network.requestWillBeSent", params)
        };
        for (id, url, kind) in [
            ("1", "http://a/favicon.ico", "Other"),
            ("2", "http://a/img.png", "Image"),
            ("3", "http://a/", "Document"),
        ] {
            process_network_event(&sent(id, url, kind), &state).await;
        }
        let all = state.lock().await.iter_all();
        let own = |id: &str| all.get(id).unwrap().made_by == crate::handler::MadeBy::Browser;
        assert_eq!((own("1"), own("2"), own("3")), (true, false, false));
    }

    #[tokio::test]
    async fn test_response_received() {
        let state = Arc::new(Mutex::new(NetworkState::default()));
        // Pre-insert request
        {
            let mut st = state.lock().await;
            st.insert_request(
                "req-1".to_string(),
                NetworkRequest {
                    url: "https://example.com".into(),
                    method: "GET".into(),
                    ..Default::default()
                },
            );
        }

        let event = make_event(
            "Network.responseReceived",
            json!({
                "requestId": "req-1",
                "type": "XHR",
                "response": {
                    "status": 200,
                    "statusText": "OK",
                    "headers": { "X-Test": "val" }
                }
            }),
        );

        process_network_event(&event, &state).await;

        let mut st = state.lock().await;
        let req = st.find_request_mut("req-1").unwrap();
        assert_eq!(req.response_status, Some(200));
        assert_eq!(req.response_status_text.as_deref(), Some("OK"));
        assert_eq!(req.resource_type.as_deref(), Some("XHR"));
    }

    #[tokio::test]
    async fn test_websocket_lifecycle() {
        let state = Arc::new(Mutex::new(NetworkState::default()));

        // 1. Created
        let event_created = make_event(
            "Network.webSocketCreated",
            json!({
                "requestId": "ws-1",
                "url": "wss://socket.com"
            }),
        );
        process_network_event(&event_created, &state).await;

        // 2. Frame Sent
        let event_sent = make_event(
            "Network.webSocketFrameSent",
            json!({
                "requestId": "ws-1",
                "response": { "payloadData": "ping" }
            }),
        );
        process_network_event(&event_sent, &state).await;

        // 3. Frame Received
        let event_received = make_event(
            "Network.webSocketFrameReceived",
            json!({
                "requestId": "ws-1",
                "response": { "payloadData": "pong" }
            }),
        );
        process_network_event(&event_received, &state).await;

        let st = state.lock().await;
        assert_eq!(st.ws_url("ws-1"), "wss://socket.com");
        let frames = st.ws_frames.get("ws-1").unwrap();
        assert_eq!(frames.len(), 2);
        assert!(frames[0].is_sent);
        assert_eq!(frames[0].payload_data, "ping");
        assert!(!frames[1].is_sent);
        assert_eq!(frames[1].payload_data, "pong");
    }

    /// #383: a frame, an opening and a close happened when Chrome stamped
    /// them, not when the server read them: its monotonic `timestamp`s,
    /// told in Unix time by the last event that gave both clocks, whichever
    /// session it came from.
    #[tokio::test]
    async fn websockets_have_the_times_chrome_stamped() {
        let state = Arc::new(Mutex::new(NetworkState::default()));
        let on = |method: &str, params: serde_json::Value| {
            let event = make_event(&format!("Network.{method}"), params);
            let state = Arc::clone(&state);
            async move { process_network_event(&event, &state).await }
        };
        // Given a handshake, whose request has both clocks
        let id = "ws-1";
        on(
            "webSocketCreated",
            json!({"requestId": id, "url": "ws://a/"}),
        )
        .await;
        let clocks = json!({"requestId": id, "timestamp": 100.0, "wallTime": 1_800_000_000.0});
        on("webSocketWillSendHandshakeRequest", clocks).await;
        let answer = json!({"requestId": id, "timestamp": 100.02, "response": {"status": 101}});
        on("webSocketHandshakeResponseReceived", answer).await;
        // When frames 500 ms apart and the close are read at once
        for (method, stamp) in [
            ("webSocketFrameSent", 100.1),
            ("webSocketFrameReceived", 100.6),
        ] {
            let frame =
                json!({"requestId": id, "timestamp": stamp, "response": {"payloadData": "x"}});
            on(method, frame).await;
        }
        on(
            "webSocketClosed",
            json!({"requestId": id, "timestamp": 101.25}),
        )
        .await;
        // Then each has its own time
        let st = state.lock().await;
        let at: Vec<f64> = st.ws_frames.get(id).unwrap().iter().map(|f| f.at).collect();
        assert_eq!(at, [1_800_000_000_100.0, 1_800_000_000_600.0]);
        let connection = &st.ws_connections[id];
        assert_eq!(connection.opened_at, Some(1_800_000_000_020.0));
        assert_eq!(connection.closed_at, Some(1_800_000_001_250.0));
    }

    /// #383: the server's answer opens the socket when it accepts, with a
    /// `101`, or a `200` over HTTP/2; one it refuses opened nothing.
    #[test]
    fn an_accepted_handshake_opens_the_socket() {
        for (status, opens) in [(101, true), (200, true), (403, false)] {
            // Given a socket
            let mut st = NetworkState::default();
            st.insert_ws_connection("ws-1".into(), "wss://a/".into());
            // When its server answers
            let answer = json!({"timestamp": 5.0, "response": {"status": status}});
            on_ws_answer(&mut st, "ws-1", &answer);
            // Then it opened if the answer accepts it
            let opened = st.ws_connections["ws-1"].opened_at.is_some();
            assert_eq!(opened, opens, "{status}");
        }
    }

    /// #383: a socket older than the connection to Chrome, no event of which
    /// gave both clocks, has times by the server's clock, whose gaps are
    /// still Chrome's; and a clock set back meanwhile takes no frame before
    /// the one before it.
    #[tokio::test]
    async fn websocket_times_never_go_back() {
        // Given frames that come before any event gave both clocks
        let mut st = NetworkState::default();
        st.insert_ws_connection("ws-2".into(), "ws://a/".into());
        let frame = |stamp: f64| json!({"timestamp": stamp, "response": {"payloadData": "x"}});
        let before = crate::handler::now_ms();
        on_ws_frame(&mut st, "ws-2", &frame(5.0), true);
        on_ws_frame(&mut st, "ws-2", &frame(5.5), true);
        // When the computer's clock is set back an hour
        let first = st.ws_frames.get("ws-2").unwrap()[0].at;
        assert!(first >= before - 0.1, "{first} {before}");
        let wall = (first - 3_600_000.0) / 1000.0;
        st.learn_clock(&json!({"wallTime": wall, "timestamp": 6.0}));
        on_ws_frame(&mut st, "ws-2", &frame(6.5), true);
        // Then the gap is Chrome's, and nothing goes back, the close included
        let at: Vec<f64> = st
            .ws_frames
            .get("ws-2")
            .unwrap()
            .iter()
            .map(|f| f.at)
            .collect();
        assert!(
            (at[1] - at[0] - 500.0).abs() < 0.2 && at[2] == at[1],
            "{at:?}"
        );
        let close = crate::handler::WsClose {
            at: st.event_time(&json!({"timestamp": 7.0})),
            ..Default::default()
        };
        st.close_ws_connection("ws-2", close);
        assert_eq!(st.ws_connections["ws-2"].closed_at, Some(at[2]));
    }

    /// #153: `webSocketClosed` closes the connection, once (the popup's
    /// session and the tab's both deliver it); `webSocketFrameError`
    /// records why a frame failed.
    #[tokio::test]
    async fn websocket_closes_and_errors_are_recorded() {
        // Given two connections
        let state = Arc::new(Mutex::new(NetworkState::default()));
        for (id, url) in [("ws-1", "wss://a/feed"), ("ws-2", "wss://b/chat")] {
            let created = json!({"requestId": id, "url": url});
            process_network_event(&make_event("Network.webSocketCreated", created), &state).await;
        }
        // When the first closes, twice, and the second has a frame error
        let closed = json!({"requestId": "ws-1", "timestamp": 12.5});
        process_network_event(
            &make_event("Network.webSocketClosed", closed.clone()),
            &state,
        )
        .await;
        let first = state.lock().await.ws_connections["ws-1"].closed_at;
        process_network_event(&make_event("Network.webSocketClosed", closed), &state).await;
        let error =
            json!({"requestId": "ws-2", "timestamp": 13.0, "errorMessage": "Invalid frame header"});
        process_network_event(&make_event("Network.webSocketFrameError", error), &state).await;
        // Then the first keeps its first close time, and the second its error
        let st = state.lock().await;
        assert!(first.is_some());
        assert_eq!(st.ws_connections["ws-1"].closed_at, first);
        assert_eq!(st.ws_connections["ws-1"].close_code, None);
        let failed = &st.ws_connections["ws-2"];
        assert_eq!(failed.error.as_deref(), Some("Invalid frame header"));
        assert_eq!(failed.closed_at, None);
        // And a duplicate webSocketCreated does not reopen a closed one
        drop(st);
        let created = json!({"requestId": "ws-1", "url": "wss://a/feed"});
        process_network_event(&make_event("Network.webSocketCreated", created), &state).await;
        assert_eq!(state.lock().await.ws_connections["ws-1"].closed_at, first);
    }

    /// #154: a main-frame navigation closes the WebSocket connections of
    /// the document it replaced (Chrome reports no close for them); a
    /// frame's navigation does not, nor are the next document's sockets,
    /// created after it, closed.
    #[tokio::test]
    async fn main_frame_navigations_close_open_websockets() {
        // Given an open connection and a closed one
        let state = Arc::new(Mutex::new(NetworkState::default()));
        let event = |method: &str, params: serde_json::Value| make_event(method, params);
        for id in ["ws-1", "ws-2"] {
            let created = json!({"requestId": id, "url": format!("ws://a/{id}")});
            process_tab_event(&event("Network.webSocketCreated", created), &state).await;
        }
        let closed = json!({"requestId": "ws-2", "timestamp": 1.0});
        process_tab_event(&event("Network.webSocketClosed", closed), &state).await;
        let before = state.lock().await.ws_connections["ws-2"].clone();
        // When a frame navigates, then the main frame, then a new socket opens
        let frame = json!({"frame": {"id": "F2", "parentId": "F1", "url": "http://a/f"}});
        process_tab_event(&event("Page.frameNavigated", frame), &state).await;
        assert!(
            state.lock().await.ws_connections["ws-1"]
                .closed_at
                .is_none()
        );
        let main = json!({"frame": {"id": "F1", "url": "http://a/next"}, "type": "Navigation"});
        process_tab_event(&event("Page.frameNavigated", main), &state).await;
        let created = json!({"requestId": "ws-3", "url": "ws://a/ws-3"});
        process_tab_event(&event("Network.webSocketCreated", created), &state).await;
        // Then the old document's open socket is closed, saying why
        let st = state.lock().await;
        let gone = &st.ws_connections["ws-1"];
        assert!(gone.closed_at.is_some());
        assert_eq!(gone.close_reason.as_deref(), Some(NAVIGATED_AWAY));
        // And the one that had closed keeps its close, the new one is open
        let closed = &st.ws_connections["ws-2"];
        assert_eq!(
            (closed.closed_at, &closed.close_reason),
            (before.closed_at, &None)
        );
        assert!(!st.ws_connections["ws-3"].ended());
        // And only the new one is the page's shown (#383)
        let earlier = |id: &str| st.ws_connections[id].earlier_page;
        assert_eq!(["ws-1", "ws-2", "ws-3"].map(earlier), [true, true, false]);
    }

    /// #436 (Chrome): the socket of the tab's service worker goes on under the
    /// next page of its scope: a navigation does not close it, and its frames
    /// since are the page's shown, those before an earlier page's.
    #[tokio::test]
    async fn a_service_workers_socket_outlives_the_page() {
        // Given a service worker that opened a socket and sent a frame
        let state = Arc::new(Mutex::new(NetworkState::default()));
        let of_worker = async |method: &str, params: serde_json::Value| {
            let worker = ("S".to_string(), Some("T-worker".to_string()));
            marked_event(make_event(method, params), Arc::clone(&state), worker).await;
        };
        let sent = |text: &str| {
            json!({"requestId": "ws-1", "timestamp": 1.0,
                "response": {"payloadData": text, "opcode": 1, "mask": true}})
        };
        let created = json!({"requestId": "ws-1", "url": "ws://a/worker"});
        of_worker("Network.webSocketCreated", created).await;
        of_worker("Network.webSocketFrameSent", sent("before")).await;
        // When the tab shows another page, and the worker sends again
        let main = json!({"frame": {"id": "F1", "url": "http://a/next"}, "type": "Navigation"});
        process_tab_event(&make_event("Page.frameNavigated", main.clone()), &state).await;
        of_worker("Network.webSocketFrameSent", sent("since")).await;
        // Then it is open, and only that frame is of the page shown
        let listed = async |current: bool| {
            let args = json!({"current_navigation_only": current});
            let args: get_network_logs::GetNetworkLogsTool = serde_json::from_value(args).unwrap();
            let logs = args.collect(&state).await;
            let frames = logs.frames.values().flatten();
            let frames: Vec<_> = frames.map(|f| f.payload_data.clone()).collect();
            (frames, logs.closes.len())
        };
        assert_eq!(listed(true).await, (vec!["since".to_string()], 0));
        let both = vec!["before".to_string(), "since".to_string()];
        assert_eq!(listed(false).await, (both, 0));
        // And its close is of the page shown when it comes, and of an earlier
        // page's once the tab shows another
        let closed = json!({"requestId": "ws-1", "timestamp": 2.0});
        of_worker("Network.webSocketClosed", closed).await;
        assert_eq!(listed(true).await.1, 1);
        process_tab_event(&make_event("Page.frameNavigated", main), &state).await;
        assert_eq!(listed(true).await, (vec![], 0));
        let st = state.lock().await;
        assert_eq!(st.ws_connections["ws-1"].close_reason, None);
    }

    /// AUD-OB-17: the headers Chrome only reports in the ExtraInfo events
    /// (Cookie, Set-Cookie) reach the request, whichever event comes first.
    #[tokio::test]
    async fn extra_info_headers_are_merged() {
        let state = Arc::new(Mutex::new(NetworkState::default()));
        let event = |method: &str, params: serde_json::Value| make_event(method, params);
        // Request ExtraInfo before the request, response ExtraInfo before the response
        let extra = json!({"requestId": "r1", "headers": {"Cookie": "s=1", "Host": "a"}});
        process_network_event(&event("Network.requestWillBeSentExtraInfo", extra), &state).await;
        let sent = json!({"requestId": "r1", "request": {"url": "http://a/", "method": "GET", "headers": {"Accept": "*/*"}}});
        process_network_event(&event("Network.requestWillBeSent", sent), &state).await;
        let extra = json!({"requestId": "r1", "headers": {"set-cookie": "s=2\nt=3"}});
        process_network_event(&event("Network.responseReceivedExtraInfo", extra), &state).await;
        let answered = json!({"requestId": "r1", "response": {"status": 200, "headers": {"Content-Type": "text/html", "Set-Cookie": "s=2"}}});
        process_network_event(&event("Network.responseReceived", answered), &state).await;
        let mut st = state.lock().await;
        let req = st.find_request_mut("r1").unwrap();
        assert_eq!(
            req.request_headers,
            Some(json!({"Accept": "*/*", "Cookie": "s=1", "Host": "a"}))
        );
        assert_eq!(
            req.response_headers,
            Some(json!({"Content-Type": "text/html", "set-cookie": "s=2\nt=3"}))
        );
        drop(st);
        // And an ExtraInfo arriving after its request is merged too
        let sent = json!({"requestId": "r2", "request": {"url": "http://a/x", "method": "GET", "headers": {}}});
        process_network_event(&event("Network.requestWillBeSent", sent), &state).await;
        let extra = json!({"requestId": "r2", "headers": {"Cookie": "late=1"}});
        process_network_event(&event("Network.requestWillBeSentExtraInfo", extra), &state).await;
        let mut st = state.lock().await;
        let headers = st.find_request_mut("r2").unwrap().request_headers.clone();
        assert_eq!(headers, Some(json!({"Cookie": "late=1"})));
    }

    /// The events of a request to `/a` that Chrome redirects (302) to
    /// `/b`, which answers 200, each hop with its ExtraInfo; the 200's
    /// `responseReceivedExtraInfo` comes after its `responseReceived`, as
    /// Chrome sends it about one time in three (#357).
    fn redirected(hop_has_extra_info: bool) -> Vec<(&'static str, serde_json::Value)> {
        let hop_request = json!({"requestId": "R", "connectTiming": {"requestTime": 1.0},
            "headers": {"Cookie": "only-a=1", "Host": "a"}});
        let hop_response = json!({"requestId": "R", "statusCode": 302,
            "headers": {"Location": "/b", "X-Hop": "1", "Set-Cookie": "s=hop"},
            "headersText": "HTTP/1.1 302 Found\r\nLocation: /b\r\n\r\n"});
        let mut events = vec![(
            "Network.requestWillBeSent",
            json!({"requestId": "R", "timestamp": 1.0,
                "request": {"url": "http://a/a", "method": "GET", "headers": {"Accept": "*/*"}}}),
        )];
        if hop_has_extra_info {
            events.push(("Network.requestWillBeSentExtraInfo", hop_request));
            events.push(("Network.responseReceivedExtraInfo", hop_response));
        }
        events.extend([
            (
                "Network.requestWillBeSent",
                json!({"requestId": "R", "timestamp": 2.0,
                "request": {"url": "http://a/b", "method": "GET", "headers": {"Accept": "*/*"}},
                "redirectHasExtraInfo": hop_has_extra_info,
                "redirectResponse": {"status": 302, "headers": {"Location": "/b"}}}),
            ),
            (
                "Network.requestWillBeSentExtraInfo",
                json!({"requestId": "R",
                "connectTiming": {"requestTime": 2.0}, "headers": {"Host": "a"}}),
            ),
            (
                "Network.responseReceived",
                json!({"requestId": "R", "hasExtraInfo": true,
                "response": {"status": 200, "headers": {"Content-Type": "text/plain"}}}),
            ),
            (
                "Network.responseReceivedExtraInfo",
                json!({"requestId": "R", "statusCode": 200,
                "headers": {"Content-Type": "text/plain", "Set-Cookie": "s=final"},
                "headersText": "HTTP/1.1 200 OK\r\n\r\n"}),
            ),
        ]);
        events
    }

    /// The headers of request `R` once `events` were processed, each
    /// `copies` times (a second session delivers them again, #141).
    async fn final_headers(
        events: &[(&str, serde_json::Value)],
        copies: usize,
    ) -> (serde_json::Value, serde_json::Value) {
        let state = Arc::new(Mutex::new(NetworkState::default()));
        for (method, params) in events {
            for _ in 0..copies {
                process_network_event(&make_event(method, params.clone()), &state).await;
            }
        }
        let mut st = state.lock().await;
        let request = st.find_request_mut("R").unwrap();
        let headers = |h: &Option<serde_json::Value>| h.clone().unwrap_or_default();
        (
            headers(&request.request_headers),
            headers(&request.response_headers),
        )
    }

    /// #357: a redirect's hops share Chrome's request id, and its ExtraInfo
    /// events name no hop: each hop takes the next ExtraInfo of each kind,
    /// in the order Chrome sent them, as Chrome's DevTools pairs them. The
    /// final response listed the 302 hop's `Location` and `X-Hop` when its
    /// own ExtraInfo came after its `responseReceived`, and its request the
    /// hop's `Cookie`.
    #[tokio::test]
    async fn a_redirects_hops_take_their_own_extra_info() {
        // Given a request redirected once, its final ExtraInfo coming last
        let events = redirected(true);
        // When its events are processed
        let (request, response) = final_headers(&events, 1).await;
        // Then the final response has its own headers, none of the hop's
        assert_eq!(
            response,
            json!({"Content-Type": "text/plain", "Set-Cookie": "s=final"})
        );
        // And the final request has its own, without the hop's Cookie
        assert_eq!(request, json!({"Accept": "*/*", "Host": "a"}));
    }

    /// #357: a hop Chrome says has no ExtraInfo (`redirectHasExtraInfo:
    /// false`: a redirect made inside the browser, such as an HSTS upgrade,
    /// or a cached one) takes none, and the next hop takes the first.
    #[tokio::test]
    async fn a_hop_without_extra_info_takes_none() {
        // Given a redirect whose hop had no ExtraInfo
        let events = redirected(false);
        // When its events are processed
        let (request, response) = final_headers(&events, 1).await;
        // Then the final request and response have the ExtraInfo there is
        assert_eq!(request, json!({"Accept": "*/*", "Host": "a"}));
        assert_eq!(
            response,
            json!({"Content-Type": "text/plain", "Set-Cookie": "s=final"})
        );
    }

    /// #357, #141: every event of a redirect delivered twice (a popup's
    /// auto-attached session and its tab's) pairs the hops as once.
    #[tokio::test]
    async fn copies_of_a_redirects_extra_info_pair_as_once() {
        // Given a redirect each of whose events comes twice
        let events = redirected(true);
        // When they are processed
        let (request, response) = final_headers(&events, 2).await;
        // Then the final request and response have their own headers
        assert_eq!(request, json!({"Accept": "*/*", "Host": "a"}));
        assert_eq!(
            response,
            json!({"Content-Type": "text/plain", "Set-Cookie": "s=final"})
        );
    }

    /// Chrome 158: of the script of a shared worker the tab's session gets
    /// the request and its ExtraInfo, and no `responseReceived` (that goes
    /// to the worker's own target, no tab's): its status is the
    /// ExtraInfo's (it stayed `pending`), its type the request's. A
    /// dedicated worker's, answered on its own session, waits for that.
    #[tokio::test]
    async fn a_shared_worker_script_has_the_status_of_its_extra_info() {
        // Given the events of a shared worker's and of a worker's script
        let state = Arc::new(Mutex::new(NetworkState::default()));
        for (id, destination) in [("shared", "sharedworker"), ("dedicated", "worker")] {
            let sent = json!({"requestId": id, "type": "Script", "request": {"url": "http://a/w.js", "method": "GET", "headers": {}}});
            process_network_event(&make_event("Network.requestWillBeSent", sent), &state).await;
            let extra = json!({"requestId": id, "headers": {"Sec-Fetch-Dest": destination}});
            let event = make_event("Network.requestWillBeSentExtraInfo", extra);
            process_network_event(&event, &state).await;
            // When the ExtraInfo of its answer comes, and nothing else
            let extra = json!({"requestId": id, "statusCode": 200, "headers": {"Content-Type": "text/javascript"}, "headersText": "HTTP/1.1 200 OK\r\nContent-Type: text/javascript\r\n\r\n"});
            let event = make_event("Network.responseReceivedExtraInfo", extra);
            process_network_event(&event, &state).await;
        }
        let mut st = state.lock().await;
        let answer = |request: &NetworkRequest| {
            let text = request.response_status_text.clone();
            (request.response_status, text, request.resource_type.clone())
        };
        // Then the shared worker's script is answered, as a script
        let script = Some("Script".to_string());
        assert_eq!(
            answer(st.find_request_mut("shared").unwrap()),
            (Some(200), Some("OK".to_string()), script.clone())
        );
        // And the worker's has its type, and no status yet
        assert_eq!(
            answer(st.find_request_mut("dedicated").unwrap()),
            (None, None, script)
        );
    }

    /// AUD-OB-14: a request is finished once Chrome says it loaded (or
    /// failed), not when its headers arrive.
    #[tokio::test]
    async fn loading_finished_marks_the_request() {
        let state = Arc::new(Mutex::new(NetworkState::default()));
        let sent = json!({"requestId": "r1", "request": {"url": "http://a/", "method": "GET", "headers": {}}});
        process_network_event(&make_event("Network.requestWillBeSent", sent), &state).await;
        let answered = json!({"requestId": "r1", "response": {"status": 200, "headers": {}}});
        process_network_event(&make_event("Network.responseReceived", answered), &state).await;
        assert!(!state.lock().await.find_request_mut("r1").unwrap().finished);
        let done = json!({"requestId": "r1", "encodedDataLength": 10});
        process_network_event(&make_event("Network.loadingFinished", done), &state).await;
        assert!(state.lock().await.find_request_mut("r1").unwrap().finished);
    }

    /// #299: Chrome sends no `loadingFinished` for a `no-store` response
    /// the page never reads (measured on Chrome 158), so an action that
    /// fetched one waited for the settle watch's limit: a response whose
    /// body all arrived (`dataReceived` reached its `Content-Length`, in
    /// bytes received for an encoded body) no longer keeps the page
    /// loading. One without `Content-Length` (in chunks) still does.
    #[tokio::test]
    async fn a_body_that_all_arrived_ends_the_request_for_the_settle_watch() {
        for (headers, chunks, loading) in [
            (json!({"Content-Length": "4"}), vec![(4, 4)], 0),
            (json!({"Content-Length": "10"}), vec![(4, 4)], 1),
            (json!({"Content-Length": "10"}), vec![(4, 4), (6, 6)], 0),
            (
                json!({"Content-Length": "245", "Content-Encoding": "gzip"}),
                vec![(200018, 245)],
                0,
            ),
            (
                json!({"Content-Length": "245", "Content-Encoding": "gzip"}),
                vec![(200018, 0)],
                1,
            ),
            (json!({"Transfer-Encoding": "chunked"}), vec![(4, 14)], 1),
        ] {
            // Given a request answered with `headers`
            let state = Arc::new(Mutex::new(NetworkState::default()));
            let known = state.lock().await.known_ids();
            let sent = json!({"requestId": "r1", "request": {"url": "http://a/ping", "method": "GET", "headers": {}}});
            process_network_event(&make_event("Network.requestWillBeSent", sent), &state).await;
            let answered =
                json!({"requestId": "r1", "response": {"status": 200, "headers": headers}});
            process_network_event(&make_event("Network.responseReceived", answered), &state).await;
            // When its body's chunks arrive, and nothing else
            for (decoded, encoded) in &chunks {
                let data =
                    json!({"requestId": "r1", "dataLength": decoded, "encodedDataLength": encoded});
                process_network_event(&make_event("Network.dataReceived", data), &state).await;
            }
            // Then it is still loading only while bytes are missing
            let st = state.lock().await;
            assert_eq!(st.new_since(&known), (1, loading), "{headers} {chunks:?}");
        }
    }

    /// #278: a response without `Content-Length` (sent in chunks) has the
    /// size of its body as received once it finished: what Chrome counts
    /// at `loadingFinished`, past the bytes of the response's headers
    /// (measured with 2 500 000 bytes in 65 536-byte chunks: 2 500 501 in
    /// all, 146 for the headers).
    #[tokio::test]
    async fn a_finished_response_has_the_size_of_its_body() {
        let state = Arc::new(Mutex::new(NetworkState::default()));
        let sent = json!({"requestId": "r1", "request": {"url": "http://a/big", "method": "GET", "headers": {}}});
        process_network_event(&make_event("Network.requestWillBeSent", sent), &state).await;
        let answered = json!({"requestId": "r1", "response": {"status": 200, "headers": {"Transfer-Encoding": "chunked"}, "encodedDataLength": 146}});
        process_network_event(&make_event("Network.responseReceived", answered), &state).await;
        assert_eq!(
            state.lock().await.find_request_mut("r1").unwrap().body_size,
            None
        );
        let done = json!({"requestId": "r1", "encodedDataLength": 2500501});
        process_network_event(&make_event("Network.loadingFinished", done), &state).await;
        assert_eq!(
            state.lock().await.find_request_mut("r1").unwrap().body_size,
            Some(2500355)
        );
    }

    /// AUD-OB-07: a failed request says why (it looked like one still
    /// waiting: status and text null).
    #[tokio::test]
    async fn failed_request_records_its_error() {
        let state = Arc::new(Mutex::new(NetworkState::default()));
        let sent = json!({"requestId": "r1", "request": {"url": "http://nope.invalid/", "method": "GET", "headers": {}}});
        process_network_event(&make_event("Network.requestWillBeSent", sent), &state).await;
        let failed = json!({"requestId": "r1", "errorText": "net::ERR_NAME_NOT_RESOLVED", "canceled": false});
        process_network_event(&make_event("Network.loadingFailed", failed), &state).await;
        let blocked = json!({"requestId": "r1", "errorText": "net::ERR_BLOCKED_BY_CLIENT", "blockedReason": "inspector"});
        let mut st = state.lock().await;
        assert_eq!(
            st.find_request_mut("r1").unwrap().error.as_deref(),
            Some("net::ERR_NAME_NOT_RESOLVED")
        );
        drop(st);
        process_network_event(&make_event("Network.loadingFailed", blocked), &state).await;
        let mut st = state.lock().await;
        assert_eq!(
            st.find_request_mut("r1").unwrap().error.as_deref(),
            Some("net::ERR_BLOCKED_BY_CLIENT (blocked: inspector)")
        );
    }

    /// #141: the same `requestWillBeSent` received from two sessions (a
    /// popup's auto-attached one and its tab's) is one request, not a
    /// redirect; a real hop (a later timestamp) still is.
    #[tokio::test]
    async fn the_same_request_from_two_sessions_is_not_a_hop() {
        // Given a request sent, seen twice, then redirected
        let state = Arc::new(Mutex::new(NetworkState::default()));
        let sent = json!({"requestId": "R1", "timestamp": 10.5,
            "request": {"url": "http://a/old", "method": "GET"}});
        let hop = json!({"requestId": "R1", "timestamp": 10.7,
            "request": {"url": "http://a/new", "method": "GET"},
            "redirectResponse": {"status": 302, "headers": {"location": "/new"}}});
        // When each event arrives twice
        for params in [&sent, &sent, &hop, &hop] {
            let event = make_event("Network.requestWillBeSent", params.clone());
            process_network_event(&event, &state).await;
        }
        // Then R1 has one hop, to its final URL
        let mut st = state.lock().await;
        let request = st.find_request_mut("R1").unwrap();
        assert_eq!(request.url, "http://a/new");
        assert_eq!(request.redirects.len(), 1);
    }

    /// FIX-05: A redirect keeps one entry per request id with the redirect chain.
    #[tokio::test]
    async fn redirects_keep_one_entry() {
        // Given requestWillBeSent twice for "R1", the second carrying the redirect
        let state = Arc::new(Mutex::new(NetworkState::default()));
        let first = json!({"requestId": "R1", "request": {"url": "http://a/old", "method": "GET"}});
        let second = json!({"requestId": "R1", "request": {"url": "http://a/new", "method": "GET"},
            "redirectResponse": {"status": 302, "statusText": "Found", "headers": {"location": "/new"}}});
        for params in [first, second] {
            process_network_event(&make_event("Network.requestWillBeSent", params), &state).await;
        }
        // Then R1 is listed once, with the final URL and one redirect
        let st = state.lock().await;
        let all = st.iter_all();
        assert_eq!(all.len(), 1);
        assert_eq!(
            st.navigations[0].order.len(),
            1,
            "id must not be duplicated"
        );
        assert_eq!(all["R1"].url, "http://a/new");
        // ISSUE-78: each hop keeps its status and Location
        let hop = crate::handler::RedirectHop {
            url: "http://a/old".into(),
            status: Some(302),
            location: Some("/new".into()),
        };
        assert_eq!(all["R1"].redirects, vec![hop]);
        assert_eq!(
            all["R1"].response_status, None,
            "the final response is not in yet"
        );
    }

    /// ISSUE-78: a request blocked by CORS says why (`corsErrorStatus`),
    /// not only `net::ERR_FAILED`.
    #[tokio::test]
    async fn cors_failures_name_the_reason() {
        let state = Arc::new(Mutex::new(NetworkState::default()));
        let sent = json!({"requestId": "r1", "request": {"url": "http://b/api", "method": "GET", "headers": {}}});
        process_network_event(&make_event("Network.requestWillBeSent", sent), &state).await;
        let failed = json!({"requestId": "r1", "errorText": "net::ERR_FAILED", "canceled": false,
            "corsErrorStatus": {"corsError": "MissingAllowOriginHeader", "failedParameter": ""}});
        process_network_event(&make_event("Network.loadingFailed", failed), &state).await;
        let mut st = state.lock().await;
        assert_eq!(
            st.find_request_mut("r1").unwrap().error.as_deref(),
            Some("net::ERR_FAILED (blocked by CORS: MissingAllowOriginHeader)")
        );
    }

    /// ISSUE-78: a response the page canceled after it arrived (an
    /// `EventSource` it closed) keeps its status and says it was canceled,
    /// instead of reading as failed; one canceled before any response
    /// still fails.
    #[tokio::test]
    async fn requests_canceled_after_their_response_keep_the_status() {
        let state = Arc::new(Mutex::new(NetworkState::default()));
        for id in ["sse", "early"] {
            let sent = json!({"requestId": id, "request": {"url": "http://a/sse", "method": "GET", "headers": {}}});
            process_network_event(&make_event("Network.requestWillBeSent", sent), &state).await;
        }
        let answered = json!({"requestId": "sse", "response": {"status": 200, "headers": {}}});
        process_network_event(&make_event("Network.responseReceived", answered), &state).await;
        for id in ["sse", "early"] {
            let canceled =
                json!({"requestId": id, "errorText": "net::ERR_ABORTED", "canceled": true});
            process_network_event(&make_event("Network.loadingFailed", canceled), &state).await;
        }
        let mut st = state.lock().await;
        let sse = st.find_request_mut("sse").unwrap().clone();
        assert_eq!(
            (
                sse.error,
                sse.response_status,
                sse.canceled_by_page,
                sse.finished
            ),
            (None, Some(200), true, true)
        );
        let early = st.find_request_mut("early").unwrap().clone();
        assert_eq!(early.error.as_deref(), Some("net::ERR_ABORTED"));
        assert!(!early.canceled_by_page);
    }
}
