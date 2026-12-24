//! `mock_route`, `list_routes` and `remove_route`: the shared arguments and
//! replies, and the Chrome implementation (`Fetch` domain: a paused request
//! is fulfilled from the tab's routes, failed as a route asks (#212), or
//! continued; failed when Chrome refuses the route's response, or its file
//! cannot be read). A frame of another origin pauses its
//! requests in its own session, so `Fetch` is enabled there too, and each
//! session has its own answering task (#199).

use crate::handler::McpHandler;
use crate::handler::cdp_domains::cdp_target::CdpTarget;
use crate::handler::cdp_domains::event_pump::{Answering, ListenerHandles, error_kind};
use crate::handler::cdp_domains::input::upload_file::InputFile;
use crate::handler::routes::{
    AbortReason, MAX_BODY, MAX_BODY_FILE, MockBody, MockResponse, ResourceType, RouteAction,
    RouteMatch, RouteState, reason_phrase,
};
use cdp_browser_lite::NoParams;
use rust_mcp_sdk::{
    macros,
    schema::{CallToolError, CallToolRequestParams, CallToolResult},
};
use serde_json::{Value, json};
use std::sync::{Arc, Weak};
use tokio::sync::Mutex;
use tokio_stream::StreamExt;

#[macros::mcp_tool(
    name = "mock_route",
    description = "Answers the tab's requests whose URL matches the 'url_pattern' glob (* any characters, ? one, \\ escapes) with a mocked response instead of the network, or with 'abort' fails them with a network error (fetch() rejects; get_network_logs says failed); the latest matching route wins, until remove_route or the tab closes. A response the browser refuses, or whose body_file cannot be read, fails the request (list_routes shows why). Returns the route id. On Chrome it cannot run while enable_proxy_auth is active; Firefox cannot choose 'error_reason' (only 'failed').",
    destructive_hint = false
)]
#[derive(Debug, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema)]
pub struct MockRouteTool {
    /// Default: 'default'.
    pub instance_id: Option<String>,
    /// Default: the active tab.
    pub tab_id: Option<String>,
    /// URL glob, e.g. '*/api/users*'.
    pub url_pattern: String,
    /// HTTP status, 100 to 599. Default: 200.
    pub status: Option<u16>,
    /// Response body as text, at most 1 MB. Default: empty.
    pub body: Option<String>,
    /// Instead of 'body': absolute path of a file under the upload roots
    /// (any bytes, at most 10 MB), read again for each request.
    pub body_file: Option<String>,
    /// Content-Type header, e.g. 'application/json'.
    pub content_type: Option<String>,
    /// Other response headers, in order.
    pub headers: Option<Vec<Header>>,
    /// Fail the requests with a network error instead of answering them
    /// (no status, body or headers then). Default: false.
    pub abort: Option<bool>,
    /// With 'abort': 'failed' (default), 'connection_refused' or
    /// 'blocked_by_client' (Chrome only).
    pub error_reason: Option<AbortReason>,
    /// Only requests of this kind: 'Image', 'Script', or 'Fetch' / 'XHR' (one kind: fetch() and XMLHttpRequest).
    pub resource_type: Option<ResourceType>,
}

/// One response header of `mock_route`.
#[derive(Debug, Clone, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema)]
pub struct Header {
    /// Header name, e.g. 'Cache-Control'.
    pub name: String,
    /// Header value.
    pub value: String,
}

#[macros::mcp_tool(
    name = "list_routes",
    description = "Lists the tab's mocked routes: {routes: [{route_id, url_pattern, status (or error, for a route that aborts), body_file?, hits, errors?, last_error?}]}, oldest first; hits counts the requests each matched; errors (how many of them failed because the browser refused the route's response, or its body_file could not be read) and last_error appear once that happened.",
    read_only_hint = true
)]
#[derive(Debug, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema)]
pub struct ListRoutesTool {
    /// Default: 'default'.
    pub instance_id: Option<String>,
    /// Default: the active tab.
    pub tab_id: Option<String>,
}

#[macros::mcp_tool(
    name = "remove_route",
    description = "Removes the tab's mocked route 'route_id', or every route when omitted: matching requests reach the network again.",
    destructive_hint = false
)]
#[derive(Debug, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema)]
pub struct RemoveRouteTool {
    /// Default: 'default'.
    pub instance_id: Option<String>,
    /// Default: the active tab.
    pub tab_id: Option<String>,
    /// The id mock_route returned; omit to remove every route.
    pub route_id: Option<String>,
}

impl MockRouteTool {
    /// The checked route (before any browser work): a response, whose
    /// `body_file` is under the upload `roots`, or a failure with `abort`,
    /// which takes no response's arguments.
    pub(crate) fn action(
        &self,
        roots: &[std::path::PathBuf],
    ) -> Result<RouteAction, CallToolError> {
        let fail = |message: String| Err(CallToolError::from_message(message));
        if self.url_pattern.is_empty() {
            return fail("'url_pattern' is empty: use '*' to match every request".into());
        }
        let responds = self.status.is_some()
            || self.body.is_some()
            || self.body_file.is_some()
            || self.content_type.is_some()
            || self.headers.is_some();
        match (self.abort == Some(true), self.error_reason) {
            (true, _) if responds => fail(
                "'abort' fails the requests: it takes no 'status', 'body', 'body_file', 'content_type' or 'headers'"
                    .into(),
            ),
            (true, reason) => Ok(RouteAction::Abort(reason.unwrap_or_default())),
            (false, Some(_)) => fail("'error_reason' needs 'abort': true".into()),
            (false, None) => self.response(roots).map(RouteAction::Respond),
        }
    }

    /// The checked body.
    fn body(&self, roots: &[std::path::PathBuf]) -> Result<MockBody, String> {
        match (self.body.as_deref(), self.body_file.as_deref()) {
            (Some(_), Some(_)) => Err("pass either 'body' or 'body_file', not both".into()),
            (Some(text), None) if text.len() > MAX_BODY => Err(format!(
                "'body' has {} bytes; at most {MAX_BODY} (a larger one goes in a 'body_file')",
                text.len()
            )),
            (text, None) => Ok(text.unwrap_or_default().into()),
            (None, Some(path)) => {
                InputFile::checked(path, roots, MAX_BODY_FILE).map(MockBody::File)
            }
        }
    }

    /// The checked response.
    fn response(&self, roots: &[std::path::PathBuf]) -> Result<MockResponse, CallToolError> {
        let fail = |message: String| Err(CallToolError::from_message(message));
        let status = self.status.unwrap_or(200);
        if !(100..=599).contains(&status) {
            return fail(format!("'status' must be 100 to 599, got {status}"));
        }
        let body = self.body(roots).map_err(CallToolError::from_message)?;
        let content_type = self.content_type.iter().map(|ct| ("Content-Type", ct));
        let others = self.headers.iter().flatten().filter(|header| {
            self.content_type.is_none() || !header.name.eq_ignore_ascii_case("content-type")
        });
        let mut headers = Vec::new();
        for (name, value) in content_type.chain(others.map(|h| (h.name.as_str(), &h.value))) {
            let bad = |s: &str| s.contains(['\r', '\n']);
            if name.is_empty() || bad(name) || bad(value) {
                return fail(format!(
                    "header '{name}' is not valid (empty name, or a line break)"
                ));
            }
            headers.push((name.to_string(), value.clone()));
        }
        Ok(MockResponse {
            status,
            headers,
            body,
        })
    }

    /// What requests the route matches.
    pub(crate) fn matching(&self) -> RouteMatch {
        RouteMatch {
            url_pattern: self.url_pattern.clone(),
            resource_type: self.resource_type,
        }
    }

    /// The reply once route `id` does `action`; `failure` says how the
    /// page sees a request it fails (the browser's words).
    pub(crate) fn reply(&self, id: &str, action: &RouteAction, failure: &str) -> CallToolResult {
        let pattern = match self.resource_type {
            Some(kind) => format!("{}' of type '{}", self.url_pattern, kind.name()),
            None => self.url_pattern.clone(),
        };
        let (first, mut body) = match action {
            RouteAction::Respond(response) => (
                format!(
                    "Route {id} added: requests matching '{pattern}' get {} with {}",
                    response.status,
                    with_body(response)
                ),
                json!({"route_id": id, "url_pattern": self.url_pattern, "status": response.status}),
            ),
            RouteAction::Abort(reason) => (
                format!(
                    "Route {id} added: requests matching '{pattern}' fail with {failure} without reaching the network."
                ),
                json!({"route_id": id, "url_pattern": self.url_pattern, "error": reason.name()}),
            ),
        };
        if let Some(kind) = self.resource_type {
            body["resource_type"] = json!(kind.name());
        }
        if let Some(path) = &self.body_file {
            body["body_file"] = json!(path);
        }
        text(&first, &body)
    }
}

/// What `mock_route`'s reply says of the body of `response`; of a file,
/// also that it has no type when none was given: it is not guessed from
/// the file's name.
fn with_body(response: &MockResponse) -> String {
    match &response.body {
        MockBody::Text(text) => {
            format!("{} bytes, without reaching the network.", text.len())
        }
        MockBody::File(file) => {
            let untyped = match response.has_content_type() {
                true => "",
                false => " It has no Content-Type, as no 'content_type' was given.",
            };
            format!(
                "the file '{}' ({} bytes now), read again for each request, without reaching the network.{untyped}",
                file.path, file.size
            )
        }
    }
}

/// `list_routes`' reply from the tab's routes.
pub(crate) fn listed(routes: &RouteState) -> CallToolResult {
    let listed = routes.to_json();
    let count = listed["routes"].as_array().map_or(0, Vec::len);
    text(&format!("{count} mocked route(s) on the tab."), &listed)
}

/// `remove_route`'s reply.
pub(crate) fn removed(ids: &[String], remaining: &RouteState) -> CallToolResult {
    let left = remaining.patterns().len();
    let first = format!("Removed {} route(s); {left} left on the tab.", ids.len());
    text(&first, &json!({"removed": ids, "remaining": left}))
}

fn text(first: &str, body: &Value) -> CallToolResult {
    let body = serde_json::to_string_pretty(body).unwrap_or_default();
    CallToolResult::text_content(vec![format!("{first}\n{body}").into()])
}

/// Why mocking and proxy authentication do not mix on Chrome.
const PROXY_AUTH_ACTIVE: &str = "enable_proxy_auth is active on this instance, and both need Chrome's Fetch domain: mock routes once its handler stopped (30 s without challenges)";

impl MockRouteTool {
    pub async fn handle(
        params: CallToolRequestParams,
        handler: &McpHandler,
    ) -> Result<CallToolResult, CallToolError> {
        let args: MockRouteTool = crate::handler::parse_args(params)?;
        let action = args.action(&handler.upload_roots)?;
        let session = handler.session(args.instance_id.clone()).await?;
        if session.proxy_auth_running().await {
            return Err(CallToolError::from_message(PROXY_AUTH_ACTIVE));
        }
        let target = session.target(args.tab_id.clone()).await?;
        let state = session.route_state(args.tab_id.clone())?;
        use_own_connection(&session, &state).await;
        let added = add_route(&target, &state, args.matching(), action.clone()).await;
        let id = added.map_err(CallToolError::from_message)?;
        let failure = args.error_reason.unwrap_or_default().net_error();
        Ok(args.reply(&id, &action, failure))
    }
}

impl ListRoutesTool {
    pub async fn handle(
        params: CallToolRequestParams,
        handler: &McpHandler,
    ) -> Result<CallToolResult, CallToolError> {
        let args: ListRoutesTool = crate::handler::parse_args(params)?;
        let session = handler.session(args.instance_id.clone()).await?;
        let state = session.route_state(args.tab_id.clone())?;
        Ok(listed(&*state.lock().await))
    }
}

impl RemoveRouteTool {
    pub async fn handle(
        params: CallToolRequestParams,
        handler: &McpHandler,
    ) -> Result<CallToolResult, CallToolError> {
        let args: RemoveRouteTool = crate::handler::parse_args(params)?;
        let session = handler.session(args.instance_id.clone()).await?;
        let target = session.target(args.tab_id.clone()).await?;
        let state = session.route_state(args.tab_id.clone())?;
        let mut routes = state.lock().await;
        let ids = routes
            .remove(args.route_id.as_deref())
            .map_err(CallToolError::from_message)?;
        let updated = intercept(&target, &state, &mut routes).await;
        updated.map_err(CallToolError::from_message)?;
        Ok(removed(&ids, &routes))
    }
}

/// Adds a route to the tab's table and has Chrome pause the requests of
/// every route (see [`intercept`]). Errors are text: the tool error type
/// is not `Send`.
async fn add_route(
    target: &CdpTarget,
    state: &Arc<Mutex<RouteState>>,
    matching: RouteMatch,
    action: RouteAction,
) -> Result<String, String> {
    let mut routes = state.lock().await;
    let id = routes.add(matching, action)?;
    if let Err(e) = intercept(target, state, &mut routes).await {
        let _ = routes.remove(Some(&id));
        intercept(target, state, &mut routes).await?;
        return Err(e);
    }
    Ok(id)
}

/// A frame of another origin the tab's routes also answer (Chrome): its
/// session, the session its `Fetch` runs in once a route is added (see
/// [`fetch_session`]), and the task answering what it pauses.
pub(crate) struct FrameRoutes {
    target: CdpTarget,
    fetch: Option<CdpTarget>,
    listener: ListenerHandles,
}

/// `target`'s session over `client`, the routes' browser connection of
/// their own: a new session of the same target, whose events are only its
/// own there. On the shared connection every listener of every tab reads
/// every event of the browser, and the task answering paused requests fell
/// behind a burst, leaving requests pending for ever. `target` itself
/// without a connection, for a target that is not a session of its own
/// (the page connection of a test double), or when the attach fails.
async fn fetch_session(
    client: Option<&cdp_browser_lite::BrowserClient>,
    target: &CdpTarget,
) -> CdpTarget {
    let (Some(client), Some(tab)) = (client, target.page_tab()) else {
        return target.clone();
    };
    match client.attach(tab.target_id()).await {
        Ok(own) => CdpTarget::tab(own),
        Err(e) => {
            tracing::warn!(
                error = error_kind(&e),
                "mocked routes: no session of their own, the tab's is used"
            );
            target.clone()
        }
    }
}

/// Has the tab's `Fetch` run over the instance's browser connection of its
/// own (see [`fetch_session`]), when the session makes one.
async fn use_own_connection(session: &crate::handler::BrowserSession, routes: &Mutex<RouteState>) {
    if let Some(own) = session.fetch_client().await {
        routes.lock().await.connect(own);
    }
}

/// [`tab_fetch`] over the instance's connection of its own, for a tool.
pub(crate) async fn session_fetch(
    session: &crate::handler::BrowserSession,
    routes: &Mutex<RouteState>,
    target: &CdpTarget,
) -> CdpTarget {
    use_own_connection(session, routes).await;
    tab_fetch(&mut *routes.lock().await, target).await
}

/// The session the tab's `Fetch` runs in (see [`fetch_session`]), attached
/// once: its routes and proxy authentication, which never run together.
pub(crate) async fn tab_fetch(routes: &mut RouteState, target: &CdpTarget) -> CdpTarget {
    if let Some(on) = &routes.fetch_tab {
        return on.clone();
    }
    let on = fetch_session(routes.fetch_client.as_ref(), target).await;
    routes.fetch_tab = Some(on.clone());
    on
}

/// Has the frame of another origin `target_id` (its session `frame`), or
/// the tab's service worker, answer the tab's routes too, from now on and
/// for the routes added later: called by the frame watcher before the
/// frame runs, so its first requests are paused (#199: the tab's `Fetch`
/// does not see them), and once the service worker runs (#213).
pub(crate) async fn watch_frame(state: &Arc<Mutex<RouteState>>, target_id: &str, frame: CdpTarget) {
    let mut routes = state.lock().await;
    let mut watched = FrameRoutes {
        target: frame,
        fetch: None,
        listener: ListenerHandles::default(),
    };
    if !routes.is_empty() {
        let patterns = fetch_patterns(&routes);
        let on = fetch_session(routes.fetch_client.as_ref(), &watched.target).await;
        let _ = pause_in(&on, &mut watched.listener, state, patterns).await;
        watched.fetch = Some(on);
    }
    routes.frames.insert(target_id.to_string(), watched);
}

/// Has Chrome pause the requests the tab's routes match, in the tab and
/// in its watched frames of another origin, or stops pausing (and
/// answering) once no route is left. The tab's refusal is the call's
/// error; a frame's is not (it may be going away).
async fn intercept(
    target: &CdpTarget,
    state: &Arc<Mutex<RouteState>>,
    routes: &mut RouteState,
) -> Result<(), String> {
    if routes.is_empty() {
        let on = routes.fetch_tab.clone().unwrap_or_else(|| target.clone());
        let _ = on.send_raw_command("Fetch.disable", NoParams).await;
        routes.listener = Default::default();
        for frame in routes.frames.values_mut() {
            if let Some(on) = &frame.fetch {
                let _ = on.send_raw_command("Fetch.disable", NoParams).await;
            }
            frame.listener = Default::default();
        }
        return Ok(());
    }
    let patterns = fetch_patterns(routes);
    let on = tab_fetch(routes, target).await;
    pause_in(&on, &mut routes.listener, state, patterns.clone())
        .await
        .map_err(|e| format!("Chrome refused Fetch.enable: {}", error_kind(&e)))?;
    let client = routes.fetch_client.clone();
    for frame in routes.frames.values_mut() {
        let on = match &frame.fetch {
            Some(on) => on.clone(),
            None => fetch_session(client.as_ref(), &frame.target).await,
        };
        let _ = pause_in(&on, &mut frame.listener, state, patterns.clone()).await;
        frame.fetch = Some(on);
    }
    Ok(())
}

/// `Fetch.enable`'s params for the routes' patterns, at the request stage.
fn fetch_patterns(routes: &RouteState) -> Value {
    let patterns: Vec<Value> = routes
        .patterns()
        .iter()
        .map(|p| json!({"urlPattern": p, "requestStage": "Request"}))
        .collect();
    json!({ "patterns": patterns })
}

/// Has the session `target` pause the requests `params` names, with a
/// task answering them in `listener` unless one runs (a task that ended by
/// itself is replaced: Chrome would otherwise pause requests nobody
/// answers). The task is started first: a request paused in between
/// would otherwise wait for nobody.
async fn pause_in(
    target: &CdpTarget,
    listener: &mut ListenerHandles,
    state: &Arc<Mutex<RouteState>>,
    params: Value,
) -> Result<(), cdp_browser_lite::CdpError> {
    if !listener.is_running() {
        let events = target.on_domain("Fetch");
        let answering = answer_requests(target.clone(), events, Arc::downgrade(state));
        *listener = ListenerHandles::default();
        listener.push(tokio::spawn(answering));
    }
    target
        .send_raw_command("Fetch.enable", params)
        .await
        .map(drop)
}

/// Answers the requests Chrome pauses (see [`answer`]), each on its own,
/// so a burst does not leave this task behind its events ([`Answering`]).
/// Holds the routes weakly: they own this task.
async fn answer_requests(
    target: CdpTarget,
    mut events: cdp_browser_lite::EventFilter,
    routes: Weak<Mutex<RouteState>>,
) {
    let answering = Answering::new();
    while let Some(event) = events.next().await {
        let event = match event {
            Ok(event) => event,
            Err(cdp_browser_lite::CdpError::Lagged { skipped }) => {
                tracing::warn!(skipped, "mocked routes fell behind; paused requests lost");
                continue;
            }
            Err(e) => {
                tracing::warn!(error = error_kind(&e), "mocked routes: Fetch events ended");
                break;
            }
        };
        let Some(paused) = paused_request(&event) else {
            continue;
        };
        let Some(routes) = routes.upgrade() else {
            // The routes went (the connection is being reset): let it
            // through, as with no route, rather than leave it paused.
            let params = json!({"requestId": paused.request});
            let _ = target
                .send_raw_command("Fetch.continueRequest", params)
                .await;
            break;
        };
        let target = target.clone();
        answering.spawn(async move { answer(&target, &routes, &paused).await });
    }
}

/// Answers a request Chrome `paused`: fulfilled from the latest matching
/// route, failed as it asks (#212), or continued. A response Chrome
/// refuses fails the request instead of leaving it paused (#194), as one
/// whose file cannot be read does (#382), and the route keeps the error for
/// `list_routes` (never for the log).
async fn answer(target: &CdpTarget, routes: &Mutex<RouteState>, paused: &Paused) {
    let request = paused.request.as_str();
    let kind = paused.resource_type.as_deref();
    let answer = routes.lock().await.answer(&paused.url, kind);
    let (route, response) = match answer {
        None => {
            let params = json!({"requestId": request});
            return settle(target, "Fetch.continueRequest", params).await;
        }
        Some((_, RouteAction::Abort(reason))) => {
            let failed = json!({"requestId": request, "errorReason": reason.cdp()});
            return settle(target, "Fetch.failRequest", failed).await;
        }
        Some((route, RouteAction::Respond(response))) => (route, response),
    };
    let Err(said) = fulfilled(target, request, &response).await else {
        return;
    };
    routes.lock().await.note_error(&route, &said);
    let failed = json!({"requestId": request, "errorReason": "Failed"});
    let _ = target.send_raw_command("Fetch.failRequest", failed).await;
}

/// Has Chrome answer the paused `request` with `response`; or why it did
/// not: its file cannot be read, or Chrome refused it.
async fn fulfilled(
    target: &CdpTarget,
    request: &str,
    response: &MockResponse,
) -> Result<(), String> {
    let _turn = response.body.turn().await;
    let body = response.body.base64().await.inspect_err(|_| {
        tracing::warn!("a mocked response's file cannot be read");
    })?;
    let params = fulfill(request, response, &body);
    let answered = target.send_raw_command("Fetch.fulfillRequest", params);
    answered.await.map(drop).map_err(|error| {
        tracing::warn!(
            error = error_kind(&error),
            "Chrome refused a mocked response"
        );
        match error {
            cdp_browser_lite::CdpError::ProtocolError { message, .. } => message,
            other => error_kind(&other).to_string(),
        }
    })
}

/// Lets a paused request go on or fails it (`method`); a refusal is only
/// logged: Chrome then no longer holds the request.
async fn settle(target: &CdpTarget, method: &str, params: Value) {
    if let Err(e) = target.send_raw_command(method, params).await {
        tracing::warn!(
            error = error_kind(&e),
            method,
            "mocked routes: a paused request"
        );
    }
}

/// The request a `Fetch.requestPaused` event says Chrome paused.
fn paused_request(event: &cdp_browser_lite::WsResponse) -> Option<Paused> {
    if event.method.as_deref() != Some("Fetch.requestPaused") {
        return None;
    }
    let params = event.params.as_ref()?;
    let field = |pointer: &str| params.pointer(pointer).and_then(Value::as_str);
    Some(Paused {
        request: field("/requestId")?.to_string(),
        url: field("/request/url")?.to_string(),
        resource_type: field("/resourceType").map(str::to_string),
    })
}

/// A request Chrome paused (`Fetch.requestPaused`).
struct Paused {
    request: String,
    url: String,
    /// Its `resourceType` (`Image`, `Fetch`...).
    resource_type: Option<String>,
}

/// `Fetch.fulfillRequest`'s params for `response`, whose `body` is given in
/// base64, with the status's reason phrase, which Chrome needs.
fn fulfill(request: &str, response: &MockResponse, body: &str) -> Value {
    let headers: Vec<Value> = response
        .headers
        .iter()
        .map(|(name, value)| json!({"name": name, "value": value}))
        .collect();
    json!({"requestId": request, "responseCode": response.status,
           "responsePhrase": reason_phrase(response.status),
           "responseHeaders": headers, "body": body})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::cdp_domains::tests::{
        call, mock_handler, reply_text, spawn_recording_mock,
    };

    /// #313: `resource_type` narrows a route to one of the kinds both
    /// browsers tell as they hold a request; another kind is refused
    /// naming them; the reply names the route's kind, and Chrome's paused
    /// request carries its own.
    #[test]
    fn a_route_takes_a_kind_of_request() {
        let tool = |args: Value| serde_json::from_value::<MockRouteTool>(args);
        // Given a route for XHRs that fails them
        let typed = tool(json!({"url_pattern": "*", "resource_type": "XHR", "abort": true}));
        let typed = typed.unwrap();
        assert_eq!(typed.matching().resource_type, Some(ResourceType::Xhr));
        // When its reply is built, Then it names the kind
        let action = typed.action(&[]).unwrap();
        let text = reply_text(&typed.reply("route-1", &action, "net::ERR_FAILED"));
        assert!(
            text.starts_with(
                "Route route-1 added: requests matching '*' of type 'XHR' fail with net::ERR_FAILED"
            ),
            "{text}"
        );
        assert!(text.contains("\"resource_type\": \"XHR\""), "{text}");
        // And a kind that is not offered is refused, naming those that are
        let refused = tool(json!({"url_pattern": "*", "resource_type": "Stylesheet"}));
        let error = refused.unwrap_err().to_string();
        for kind in ["Image", "Script", "Fetch", "XHR"] {
            assert!(error.contains(kind), "{error}");
        }
        // And a paused request's kind is read from the event
        let event = cdp_browser_lite::WsResponse {
            method: Some("Fetch.requestPaused".into()),
            params: Some(
                json!({"requestId": "R1", "resourceType": "Image", "request": {"url": "http://a/p.png"}}),
            ),
            ..Default::default()
        };
        let paused = paused_request(&event).unwrap();
        assert_eq!(paused.resource_type.as_deref(), Some("Image"));
    }

    /// NET-04: the arguments are checked before any browser work, and
    /// content_type is the one Content-Type header.
    #[test]
    fn arguments_are_checked() {
        let tool = |args: Value| -> MockRouteTool { serde_json::from_value(args).unwrap() };
        let fails = |args: Value| tool(args).action(&[]).unwrap_err().to_string();
        assert!(fails(json!({"url_pattern": ""})).contains("'*'"));
        assert!(fails(json!({"url_pattern": "*", "status": 99})).contains("100 to 599"));
        let huge = "x".repeat(MAX_BODY + 1);
        assert!(fails(json!({"url_pattern": "*", "body": huge})).contains("at most"));
        let broken =
            json!({"url_pattern": "*", "headers": [{"name": "X-A", "value": "1\r\nX-B: 2"}]});
        assert!(fails(broken).contains("line break"));
        let response = tool(
            json!({"url_pattern": "*", "content_type": "application/json",
            "headers": [{"name": "content-type", "value": "text/html"}, {"name": "X-Mock", "value": "1"}]}),
        )
        .action(&[])
        .unwrap();
        assert_eq!(
            response,
            RouteAction::Respond(MockResponse {
                status: 200,
                headers: vec![
                    ("Content-Type".into(), "application/json".into()),
                    ("X-Mock".into(), "1".into())
                ],
                body: "".into(),
            })
        );
        // #212: 'abort' fails the requests, with no response's arguments
        let abort = |args: Value| tool(args).action(&[]);
        assert_eq!(
            abort(json!({"url_pattern": "*", "abort": true})).unwrap(),
            RouteAction::Abort(AbortReason::Failed)
        );
        assert_eq!(
            abort(json!({"url_pattern": "*", "abort": true, "error_reason": "connection_refused"}))
                .unwrap(),
            RouteAction::Abort(AbortReason::ConnectionRefused)
        );
        assert!(
            fails(json!({"url_pattern": "*", "abort": true, "status": 500}))
                .contains("takes no 'status'")
        );
        assert!(
            fails(json!({"url_pattern": "*", "error_reason": "failed"}))
                .contains("needs 'abort': true")
        );
        assert!(
            fails(json!({"url_pattern": "*", "abort": false, "error_reason": "failed"}))
                .contains("needs 'abort': true")
        );
    }

    /// #382: `body_file` is checked before any browser work, as the other
    /// files are: under the upload roots, not with `body` nor `abort`; the
    /// reply says what file answers, and that no type was given for it (it
    /// is not guessed from the file's name).
    #[test]
    fn a_body_file_is_checked_and_named() {
        // Given a page under an upload root, and a file outside it
        let root = tempfile::tempdir().unwrap();
        let page = root.path().join("page.html");
        std::fs::write(&page, "<p>x").unwrap();
        let page = page.to_string_lossy().to_string();
        let roots = [root.path().to_path_buf()];
        let route = |args: Value| {
            let mut all = json!({"url_pattern": "*"});
            all.as_object_mut()
                .unwrap()
                .extend(args.as_object().unwrap().clone());
            let tool: MockRouteTool = serde_json::from_value(all).unwrap();
            let action = tool.action(&roots).map_err(|e| e.to_string())?;
            Ok::<_, String>(reply_text(&tool.reply("route-1", &action, "")))
        };
        // When a route answers with it, Then the reply says so
        let typed = route(json!({"body_file": page, "content_type": "text/html"})).unwrap();
        assert_eq!(
            typed.lines().next().unwrap(),
            format!(
                "Route route-1 added: requests matching '*' get 200 with the file '{page}' (4 bytes now), read again for each request, without reaching the network."
            )
        );
        assert!(typed.contains("\"body_file\": "), "{typed}");
        // And that it has no type, unless a header gives one
        let untyped = "It has no Content-Type, as no 'content_type' was given.";
        assert!(route(json!({"body_file": page})).unwrap().contains(untyped));
        let headers = json!([{"name": "content-type", "value": "text/html"}]);
        let by_header = route(json!({"body_file": page, "headers": headers})).unwrap();
        assert!(!by_header.contains(untyped), "{by_header}");
        // And what cannot be is refused
        let outside = format!("{}/Cargo.toml", env!("CARGO_MANIFEST_DIR"));
        for (args, says) in [
            (json!({"body_file": page, "body": "x"}), "not both"),
            (json!({"body_file": page, "abort": true}), "'body_file'"),
            (json!({"body_file": outside}), "is outside the upload roots"),
            (json!({"body_file": "page.html"}), "not an absolute path"),
            (
                json!({"body_file": format!("{page}.gone")}),
                "does not exist",
            ),
        ] {
            let refused = route(args).unwrap_err();
            assert!(refused.contains(says), "{refused}");
        }
    }

    /// #382 (Chrome): a paused request gets the file's bytes as they are
    /// then, any bytes; one that cannot be read any more fails the request,
    /// and list_routes says why.
    #[tokio::test]
    async fn chrome_answers_with_the_file_as_it_is_at_each_request() {
        let _alone = crate::handler::routes::TURNS_TESTED.lock().await;
        // Given a route that answers with a binary file
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("font.woff2");
        std::fs::write(&file, [0u8, 0xff, 0x80]).unwrap();
        let mock = spawn_recording_mock().await;
        let mut handler = mock_handler(mock.http_port);
        handler.upload_roots = vec![root.path().to_path_buf()];
        let args = json!({"url_pattern": "*", "body_file": file});
        MockRouteTool::handle(call("mock_route", args), &handler)
            .await
            .unwrap();
        let pause = |id: &str| {
            let paused =
                json!({"requestId": id, "request": {"url": "http://a/f", "method": "GET"}});
            mock.emit("Fetch.requestPaused", paused, None);
        };
        // When it is requested, edited and requested again, then deleted
        pause("R1");
        until_sent(mock, "Fetch.fulfillRequest").await;
        std::fs::write(&file, "new").unwrap();
        pause("R2");
        for _ in 0..100 {
            if mock.commands_named("Fetch.fulfillRequest").len() == 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        std::fs::remove_file(&file).unwrap();
        pause("R3");
        until_sent(mock, "Fetch.failRequest").await;
        // Then each got what the file held
        let bodies: Vec<Value> = mock
            .commands_named("Fetch.fulfillRequest")
            .iter()
            .map(|c| c.params["body"].clone())
            .collect();
        assert_eq!(bodies, ["AP+A", "bmV3"]);
        // And the last failed, saying why
        let failed = &mock.commands_named("Fetch.failRequest")[0].params;
        assert_eq!(*failed, json!({"requestId": "R3", "errorReason": "Failed"}));
        let listed = ListRoutesTool::handle(call("list_routes", json!({})), &handler).await;
        let text = reply_text(&listed.unwrap());
        let listed: Value = serde_json::from_str(text.split_once('\n').unwrap().1).unwrap();
        let route = &listed["routes"][0];
        assert_eq!(route["body_file"], json!(file));
        assert_eq!((&route["hits"], &route["errors"]), (&json!(3), &json!(1)));
        assert_eq!(route["last_error"], "the file does not exist");
    }

    /// #382 (Chrome): a route answers with a few files at a time, as each
    /// is in memory until Chrome has it; a text waits for no file.
    #[tokio::test]
    async fn chrome_gets_a_few_files_at_a_time() {
        use crate::handler::routes::{FILE_ANSWERS, MAX_FILE_ANSWERS, TURNS_TESTED};
        use std::sync::atomic::{AtomicBool, Ordering};
        let _alone = TURNS_TESTED.lock().await;
        // Given a route with a file and one with a text
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("big.bin");
        std::fs::write(&file, "x").unwrap();
        let mock = spawn_recording_mock().await;
        let held = std::sync::Arc::new(AtomicBool::new(false));
        let noted = held.clone();
        mock.respond_with("Fetch.fulfillRequest", move |params| {
            let free = FILE_ANSWERS.available_permits() == MAX_FILE_ANSWERS as usize;
            if params["requestId"] == "R1" {
                noted.store(!free, Ordering::SeqCst);
            }
            json!({})
        });
        let mut handler = mock_handler(mock.http_port);
        handler.upload_roots = vec![root.path().to_path_buf()];
        for args in [
            json!({"url_pattern": "*/file", "body_file": file}),
            json!({"url_pattern": "*/text", "body": "x"}),
        ] {
            let added = MockRouteTool::handle(call("mock_route", args), &handler).await;
            added.unwrap();
        }
        // When both are requested while other files have every turn
        let others = FILE_ANSWERS.acquire_many(MAX_FILE_ANSWERS).await.unwrap();
        for (id, url) in [("R1", "http://a/file"), ("R2", "http://a/text")] {
            let paused = json!({"requestId": id, "request": {"url": url, "method": "GET"}});
            mock.emit("Fetch.requestPaused", paused, None);
        }
        until_sent(mock, "Fetch.fulfillRequest").await;
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        // Then the text is answered, and the file once there is one free
        let answered = || -> Vec<Value> {
            let answers = mock.commands_named("Fetch.fulfillRequest").into_iter();
            answers.map(|c| c.params["requestId"].clone()).collect()
        };
        assert_eq!(answered(), ["R2"]);
        drop(others);
        for _ in 0..100 {
            if answered().len() == 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(answered(), ["R2", "R1"]);
        // And it kept its turn until Chrome answered
        assert!(held.load(Ordering::SeqCst));
    }

    /// NET-05 (Chrome): a route makes Chrome pause the requests it
    /// matches; a paused request is fulfilled from the route (body in
    /// base64), any other one continued; removing the last route disables
    /// Fetch.
    #[tokio::test]
    async fn chrome_fulfills_paused_requests_from_routes() {
        // Given a tab with a route for */api/*
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let args = json!({"url_pattern": "*/api/*", "status": 201, "body": "{\"ok\":1}",
            "content_type": "application/json"});
        let reply = MockRouteTool::handle(call("mock_route", args), &handler)
            .await
            .unwrap();
        assert!(reply_text(&reply).contains("Route route-1 added"));
        let enabled = &mock.commands_named("Fetch.enable")[0].params;
        assert_eq!(
            enabled["patterns"],
            json!([{"urlPattern": "*/api/*", "requestStage": "Request"}])
        );
        // When Chrome pauses a matching request, and another one
        let paused = |id: &str, url: &str| json!({"requestId": id, "request": {"url": url, "method": "GET"}, "resourceType": "Fetch"});
        mock.emit("Fetch.requestPaused", paused("R1", "http://a/api/x"), None);
        mock.emit("Fetch.requestPaused", paused("R2", "http://a/page"), None);
        for _ in 0..100 {
            if !mock.commands_named("Fetch.continueRequest").is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        // Then the first is fulfilled from the route, the second continued
        let fulfilled = &mock.commands_named("Fetch.fulfillRequest")[0].params;
        assert_eq!(
            *fulfilled,
            json!({"requestId": "R1", "responseCode": 201, "responsePhrase": "Created",
                "body": "eyJvayI6MX0=",
                "responseHeaders": [{"name": "Content-Type", "value": "application/json"}]})
        );
        let continued = &mock.commands_named("Fetch.continueRequest")[0].params;
        assert_eq!(*continued, json!({"requestId": "R2"}));
        // #212: When a route that aborts pauses a request
        let args =
            json!({"url_pattern": "*/gone/*", "abort": true, "error_reason": "connection_refused"});
        let reply = MockRouteTool::handle(call("mock_route", args), &handler)
            .await
            .unwrap();
        assert!(
            reply_text(&reply).contains("fail with net::ERR_CONNECTION_REFUSED"),
            "{}",
            reply_text(&reply)
        );
        mock.emit("Fetch.requestPaused", paused("R3", "http://a/gone/x"), None);
        until_sent(mock, "Fetch.failRequest").await;
        // Then Chrome fails it with the reason asked
        let failed = &mock.commands_named("Fetch.failRequest")[0].params;
        assert_eq!(
            *failed,
            json!({"requestId": "R3", "errorReason": "ConnectionRefused"})
        );
        let _ = RemoveRouteTool::handle(
            call("remove_route", json!({"route_id": "route-2"})),
            &handler,
        )
        .await;
        // And the route counted its hit
        let reply = ListRoutesTool::handle(call("list_routes", json!({})), &handler)
            .await
            .unwrap();
        assert!(
            reply_text(&reply).contains("\"hits\": 1"),
            "{}",
            reply_text(&reply)
        );
        // When the last route is removed, Fetch is disabled
        let reply = RemoveRouteTool::handle(call("remove_route", json!({})), &handler)
            .await
            .unwrap();
        assert!(reply_text(&reply).contains("Removed 1 route(s); 0 left"));
        assert_eq!(mock.commands_named("Fetch.disable").len(), 1);
    }

    /// #194 (Chrome): a mocked response Chrome refuses fails the request
    /// instead of leaving it paused, and list_routes shows Chrome's error
    /// on the route.
    #[tokio::test]
    async fn chrome_fails_a_request_whose_mocked_response_it_refuses() {
        // Given a route whose response Chrome refuses
        let mock = spawn_recording_mock().await;
        mock.respond_with(
            "Fetch.fulfillRequest",
            |_| json!({"error": {"code": -32602, "message": "Invalid http status code or phrase"}}),
        );
        let handler = mock_handler(mock.http_port);
        let args = json!({"url_pattern": "*/api/*", "status": 299, "body": "x"});
        MockRouteTool::handle(call("mock_route", args), &handler)
            .await
            .unwrap();
        // When Chrome pauses a request it matches
        let paused = json!({"requestId": "R1", "request": {"url": "http://a/api/x", "method": "GET"},
            "resourceType": "Fetch"});
        mock.emit("Fetch.requestPaused", paused, None);
        until_sent(mock, "Fetch.failRequest").await;
        // Then the request fails, and the route says why
        let failed = mock.commands_named("Fetch.failRequest");
        assert_eq!(
            failed[0].params,
            json!({"requestId": "R1", "errorReason": "Failed"})
        );
        let reply = ListRoutesTool::handle(call("list_routes", json!({})), &handler)
            .await
            .unwrap();
        let text = reply_text(&reply);
        let listed: Value = serde_json::from_str(text.split_once('\n').unwrap().1).unwrap();
        let route = &listed["routes"][0];
        assert_eq!(route["errors"], 1, "{text}");
        assert_eq!(route["last_error"], "Invalid http status code or phrase");
    }

    /// A route added once the answering task ended by itself (the tab's
    /// Fetch events stopped) starts a new one: the requests Chrome then
    /// pauses are answered, not left paused because a finished task was
    /// still listed.
    #[tokio::test]
    async fn chrome_restarts_an_answering_task_that_ended() {
        // Given a tab whose answering task has ended
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        session.target(None).await.unwrap();
        let state = session.route_state(None).unwrap();
        state.lock().await.listener.push(tokio::spawn(async {}));
        while state.lock().await.listener.is_running() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        // When a route is added and Chrome pauses a request it matches
        let args = json!({"url_pattern": "*/api/*", "body": "m"});
        MockRouteTool::handle(call("mock_route", args), &handler)
            .await
            .unwrap();
        let paused = json!({"requestId": "R1", "request": {"url": "http://a/api/x", "method": "GET"},
            "resourceType": "Fetch"});
        mock.emit("Fetch.requestPaused", paused, None);
        until_sent(mock, "Fetch.fulfillRequest").await;
        // Then a new task answers it
        assert_eq!(mock.commands_named("Fetch.fulfillRequest").len(), 1);
    }

    /// #199: a route added while a frame of another origin is watched
    /// pauses its requests too, in its own session; removing the last
    /// route stops pausing there as on the tab.
    #[tokio::test]
    async fn routes_reach_the_watched_frames_of_another_origin() {
        // Given a tab with a watched frame of another origin
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        session.target(None).await.unwrap();
        let state = session.route_state(None).unwrap();
        let address = format!("127.0.0.1:{}", mock.http_port);
        let timeout = std::time::Duration::from_secs(2);
        let browser = cdp_browser_lite::BrowserClient::connect(&address, timeout)
            .await
            .unwrap();
        let frame = browser.attach("T-page-1").await.unwrap();
        let frame_session = frame.session_id().to_string();
        watch_frame(&state, "T-frame", CdpTarget::tab(frame)).await;
        assert!(mock.commands_named("Fetch.enable").is_empty());
        // When a route is added, then removed
        let args = json!({"url_pattern": "*/api/*", "body": "m"});
        MockRouteTool::handle(call("mock_route", args), &handler)
            .await
            .unwrap();
        RemoveRouteTool::handle(call("remove_route", json!({})), &handler)
            .await
            .unwrap();
        // Then the frame's session paused, then stopped pausing
        let in_frame = |method: &str| {
            mock.commands_named(method)
                .into_iter()
                .filter(|c| c.session_id.as_deref() == Some(frame_session.as_str()))
                .count()
        };
        assert_eq!(
            (in_frame("Fetch.enable"), in_frame("Fetch.disable")),
            (1, 1)
        );
        assert_eq!(mock.commands_named("Fetch.enable").len(), 2);
    }

    /// A request Chrome paused after the tab's routes went (its connection
    /// is being reset) is let through, not left paused: the task stops
    /// once it answered it.
    #[tokio::test]
    async fn chrome_lets_paused_requests_through_once_the_routes_are_gone() {
        // Given the answering task of routes that are gone
        let mock = spawn_recording_mock().await;
        let address = format!("127.0.0.1:{}", mock.http_port);
        let timeout = std::time::Duration::from_secs(2);
        let browser = cdp_browser_lite::BrowserClient::connect(&address, timeout)
            .await
            .unwrap();
        let tab = browser.attach("T-page-1").await.unwrap();
        let target = CdpTarget::tab(tab.clone());
        let gone = Arc::downgrade(&Arc::new(Mutex::new(RouteState::default())));
        let task = tokio::spawn(answer_requests(
            target.clone(),
            target.on_domain("Fetch"),
            gone,
        ));
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        // When Chrome pauses a request
        let paused = json!({"requestId": "R1", "request": {"url": "http://a/x", "method": "GET"},
            "resourceType": "Fetch"});
        mock.emit("Fetch.requestPaused", paused, Some(tab.session_id()));
        until_sent(mock, "Fetch.continueRequest").await;
        // Then it goes on, and the task ends
        let continued = mock.commands_named("Fetch.continueRequest");
        assert_eq!(continued[0].params, json!({"requestId": "R1"}));
        let ended = tokio::time::timeout(std::time::Duration::from_secs(1), task).await;
        assert!(ended.is_ok());
    }

    /// The tab's routes pause and answer its requests in a session of their
    /// own over a browser connection of their own, where the events are
    /// only that session's: on the shared connection every listener reads
    /// every event of the browser, and a burst left requests pending. A
    /// frame of another origin gets one too, and removing the last route
    /// stops pausing in both.
    #[tokio::test]
    async fn routes_answer_in_sessions_of_their_own() {
        // Given a tab and a frame on the browser connection, and the
        // routes' own connection
        let mock = spawn_recording_mock().await;
        let address = format!("127.0.0.1:{}", mock.http_port);
        let timeout = std::time::Duration::from_secs(2);
        let browser = cdp_browser_lite::BrowserClient::connect(&address, timeout)
            .await
            .unwrap();
        let tab = CdpTarget::tab(browser.attach("T-page-1").await.unwrap());
        let frame = CdpTarget::tab(browser.attach("T-frame").await.unwrap());
        let own = cdp_browser_lite::BrowserClient::connect(&address, timeout)
            .await
            .unwrap();
        let state = Arc::new(Mutex::new(RouteState::default()));
        state.lock().await.connect(own);
        watch_frame(&state, "T-frame", frame.clone()).await;
        // When a route is added
        let respond = RouteAction::Respond(MockResponse {
            status: 200,
            headers: Vec::new(),
            body: "m".into(),
        });
        add_route(&tab, &state, "*/api/*".into(), respond)
            .await
            .unwrap();
        // Then Fetch is enabled in two new sessions, of the tab's and the
        // frame's targets, and in none of the sessions they came with
        let attached: Vec<String> = mock
            .commands_named("Target.attachToTarget")
            .iter()
            .map(|c| {
                c.params["targetId"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string()
            })
            .collect();
        assert_eq!(attached[2..], ["T-page-1", "T-frame"]);
        let enabled: Vec<Option<String>> = mock
            .commands_named("Fetch.enable")
            .into_iter()
            .map(|c| c.session_id)
            .collect();
        let came_with =
            [tab.page_tab(), frame.page_tab()].map(|t| t.unwrap().session_id().to_string());
        assert_eq!(enabled.len(), 2);
        assert!(
            enabled
                .iter()
                .all(|s| !came_with.iter().any(|c| Some(c) == s.as_ref()))
        );
        // And a request paused in the tab's own session is answered there
        let paused = json!({"requestId": "R1", "request": {"url": "http://a/api/x", "method": "GET"},
            "resourceType": "Fetch"});
        mock.emit("Fetch.requestPaused", paused, enabled[0].as_deref());
        until_sent(mock, "Fetch.fulfillRequest").await;
        let fulfilled = &mock.commands_named("Fetch.fulfillRequest")[0];
        assert_eq!(fulfilled.session_id, enabled[0]);
        // And the tab's session is attached once: proxy authentication,
        // asked for again, takes the same one
        let again = tab_fetch(&mut *state.lock().await, &tab).await;
        assert_eq!(
            Some(again.page_tab().unwrap().session_id()),
            enabled[0].as_deref()
        );
        assert_eq!(mock.commands_named("Target.attachToTarget").len(), 4);
        // And removing the route stops pausing in both own sessions
        let mut routes = state.lock().await;
        routes.remove(None).unwrap();
        intercept(&tab, &state, &mut routes).await.unwrap();
        let disabled: Vec<Option<String>> = mock
            .commands_named("Fetch.disable")
            .into_iter()
            .map(|c| c.session_id)
            .collect();
        assert_eq!(disabled, enabled);
    }

    /// Waits (at most 1 s) until the mock received a `method` command.
    async fn until_sent(
        mock: &cdp_browser_lite::test_support::mock_devtools::MockDevTools,
        method: &str,
    ) {
        for _ in 0..100 {
            if !mock.commands_named(method).is_empty() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    /// NET-06 (Chrome): routes refuse to start while proxy authentication
    /// owns the Fetch domain.
    #[tokio::test]
    async fn chrome_routes_refuse_while_proxy_auth_runs() {
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let mut tasks = crate::handler::cdp_domains::event_pump::ListenerHandles::default();
        tasks.push(tokio::spawn(std::future::pending::<()>()));
        let fetch = session.target(None).await.unwrap();
        let proxy = crate::handler::cdp_domains::fetch::ProxyAuth { tasks, fetch };
        session.proxy_auth_tasks.lock().await.insert(None, proxy);
        let args = json!({"url_pattern": "*"});
        let error = MockRouteTool::handle(call("mock_route", args), &handler)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("enable_proxy_auth"), "{error}");
        assert!(mock.commands_named("Fetch.enable").is_empty());
    }
}
