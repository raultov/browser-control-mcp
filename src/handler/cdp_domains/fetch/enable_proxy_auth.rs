use crate::handler::McpHandler;
use crate::handler::cdp_domains::cdp_target::CdpTarget;
use crate::handler::cdp_domains::event_pump::{Answering, ListenerHandles, error_kind};
use cdp_browser_lite::{CdpResult, NoParams, WsResponse};
use rust_mcp_sdk::{
    macros,
    schema::{CallToolError, CallToolRequestParams, CallToolResult},
};
use serde_json::json;
use std::time::Duration;
use tokio_stream::StreamExt;

#[macros::mcp_tool(
    name = "enable_proxy_auth",
    description = "Answers proxy (407) authentication challenges with the given credentials (default: the server's --proxy-username/--proxy-password), then loads prewarm_url to trigger them. A request whose proxy rejects the credentials twice fails. Stops after 30 s without challenges."
)]
#[derive(Debug, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema)]
pub struct EnableProxyAuthTool {
    /// Default: 'default'.
    pub instance_id: Option<String>,
    /// Default: the active tab. On Chrome an isolated tab needs a call of its own.
    pub tab_id: Option<String>,
    /// Default: --proxy-username.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    /// Default: --proxy-password.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    /// CDP resource type to intercept. Default: 'Document'.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_type: Option<String>,
    /// URL loaded to trigger the challenge. Default: `http://api.ipify.org?format=json`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prewarm_url: Option<String>,
}

/// Credentials handed to the browser for proxy (407) challenges only.
#[derive(Clone)]
pub(crate) struct ProxyCredentials {
    pub(crate) username: String,
    pub(crate) password: String,
}

/// How many times one request gets the credentials. A proxy that answers
/// 407 again rejected them: resending them made the browser retry forever
/// (Firefox re-raised the same request hundreds of times a second), each
/// time with the password. Two tolerates a digest nonce that went stale.
pub(crate) const MAX_AUTH_ATTEMPTS: u32 = 2;

/// Requests whose proxy challenges are counted at once.
const TRACKED_REQUESTS: usize = 256;

/// Proxy challenges answered per request id (see [`MAX_AUTH_ATTEMPTS`]).
#[derive(Default)]
pub(crate) struct AuthAttempts {
    counts: crate::util::bounded::BoundedMap<String, u32, TRACKED_REQUESTS>,
}

impl AuthAttempts {
    /// Counts a proxy challenge for `request`: `true` while it may still
    /// get the credentials.
    pub(crate) fn allow(&mut self, request: &str) -> bool {
        if let Some(count) = self.counts.get_mut(request) {
            *count += 1;
            return *count <= MAX_AUTH_ATTEMPTS;
        }
        self.counts.insert(request.to_string(), 1);
        true
    }
}

pub(crate) const DEFAULT_PREWARM_URL: &str = "http://api.ipify.org?format=json";

impl EnableProxyAuthTool {
    pub async fn handle(
        params: CallToolRequestParams,
        handler: &McpHandler,
    ) -> Result<CallToolResult, CallToolError> {
        let tool: EnableProxyAuthTool = serde_json::from_value(serde_json::Value::Object(
            params.arguments.unwrap_or_default(),
        ))
        .map_err(|e| CallToolError::from_message(format!("Failed to parse arguments: {}", e)))?;
        // Everything that can fail without the browser is checked first, so a
        // refused call never leaves Fetch enabled with nobody answering it.
        let credentials = tool.credentials(handler)?;
        let prewarm_url = tool
            .prewarm_url
            .clone()
            .unwrap_or_else(|| DEFAULT_PREWARM_URL.to_string());
        if handler.flags.local && !crate::handler::is_local_address(&prewarm_url) {
            return Err(CallToolError::from_message(format!(
                "Navigation to '{prewarm_url}' is blocked: the server runs with --local"
            )));
        }
        let session = handler.session(tool.instance_id.clone()).await?;
        let routes = session.route_state(tool.tab_id.clone())?;
        if !routes.lock().await.is_empty() {
            return Err(CallToolError::from_message(
                "The tab has mocked routes, and both need Chrome's Fetch domain: remove them with remove_route first",
            ));
        }
        let target = session.target(tool.tab_id.clone()).await?;
        // The routes' Fetch session (they never run together), the same
        // each time: enabling again replaces the handler there.
        let fetch = super::mock_route::session_fetch(&session, &routes, &target).await;
        let resource_type = tool.resource_type.as_deref().unwrap_or("Document");
        // Chrome asks one session alone for a login: this one, until it ends.
        let logins = session.take_logins().await;
        // Subscribed before Fetch.enable: a request paused in between would
        // otherwise wait for nobody.
        let fetch_events = fetch.on_domain("Fetch");
        enable_fetch(&fetch, resource_type).await?;

        let mut tasks = ListenerHandles::default();
        let answers = answer_challenges(fetch.clone(), fetch_events, credentials);
        tasks.push(tokio::spawn(async move {
            answers.await;
            drop(logins);
        }));
        tasks.push(tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            prewarm(&target, &prewarm_url).await;
        }));
        let handler = super::ProxyAuth { tasks, fetch };
        replace_handler(&session.proxy_auth_tasks, tool.tab_id.clone(), handler).await;

        Ok(CallToolResult::text_content(vec![
            "Proxy authentication is configured and active (30s timeout). Pre-warming initiated."
                .into(),
        ]))
    }

    /// Tool arguments first, then the command line's flags, then the
    /// credentials written in `--proxy-server` (never passed to the browser).
    pub(crate) fn credentials(
        &self,
        handler: &McpHandler,
    ) -> Result<ProxyCredentials, CallToolError> {
        let in_url = handler
            .proxy
            .proxy_server
            .as_deref()
            .and_then(crate::util::url::userinfo);
        let (url_username, url_password) = in_url.unzip();
        let username = self
            .username
            .clone()
            .or_else(|| handler.proxy.proxy_username.clone())
            .or(url_username)
            .ok_or_else(|| {
                CallToolError::from_message(
                    "Proxy credentials missing: username required. Provide 'username' in tool arguments or start browser-control-mcp with --proxy-username.",
                )
            })?;
        let password = self
            .password
            .clone()
            .or_else(|| handler.proxy.proxy_password.clone())
            .or(url_password)
            .ok_or_else(|| {
                CallToolError::from_message(
                    "Proxy credentials missing: password required. Provide 'password' in tool arguments or start browser-control-mcp with --proxy-password.",
                )
            })?;
        Ok(ProxyCredentials { username, password })
    }
}

/// Keeps `handler` for `key`, dropping (aborting) the one before. When that
/// one's `Fetch` ran in another session (the active tab changed, or the
/// tab registered since), it is disabled there first: a session left with
/// `Fetch` on pauses its requests for nobody, and the page hangs.
async fn replace_handler(
    handlers: &super::ProxyAuthTasks,
    key: Option<String>,
    handler: super::ProxyAuth,
) {
    let session = |target: &CdpTarget| target.page_tab().map(|tab| tab.session_id().to_string());
    let fetch = session(&handler.fetch);
    let previous = handlers.lock().await.insert(key, handler);
    if let Some(previous) = previous
        && session(&previous.fetch) != fetch
    {
        let _ = previous
            .fetch
            .send_raw_command("Fetch.disable", NoParams)
            .await;
    }
}

async fn enable_fetch(target: &CdpTarget, resource_type: &str) -> Result<(), CallToolError> {
    let fetch_params = json!({
        "patterns": [{"urlPattern": "*", "resourceType": resource_type, "requestStage": "Request"}],
        "handleAuthRequests": true
    });
    target
        .send_raw_command("Fetch.enable", fetch_params)
        .await
        .map(|_| ())
        .map_err(|e| {
            CallToolError::from_message(format!(
                "Failed to enable Fetch domain: {}",
                error_kind(&e)
            ))
        })
}

/// Continues paused requests and answers auth challenges, each answer on
/// its own so a burst does not leave this task behind its events
/// ([`Answering`]), until 30 s pass without Fetch events, then disables
/// Fetch. Falling behind (lagged events) is survived: the skipped requests
/// are lost, but stopping would leave Fetch enabled with nobody continuing
/// any later request. Whatever ends the loop disables Fetch.
async fn answer_challenges(
    target: CdpTarget,
    mut fetch_events: cdp_browser_lite::EventFilter,
    credentials: ProxyCredentials,
) {
    tracing::debug!("proxy auth handler started");
    let mut attempts = AuthAttempts::default();
    let answering = Answering::new();
    loop {
        match tokio::time::timeout(Duration::from_secs(30), fetch_events.next()).await {
            Ok(Some(Ok(event))) => {
                if let Some(answer) = fetch_answer(&event, &credentials, &mut attempts) {
                    answering.spawn(answer.send(target.clone()));
                }
            }
            Ok(Some(Err(cdp_browser_lite::CdpError::Lagged { skipped }))) => {
                tracing::warn!(skipped, "proxy auth handler fell behind; Fetch events lost");
            }
            Ok(Some(Err(e))) => {
                tracing::warn!(
                    error = error_kind(&e),
                    "proxy auth: Fetch event stream error; disabling Fetch"
                );
                break;
            }
            Ok(None) => break,
            Err(_) => {
                tracing::info!("proxy auth handler idle for 30s; disabling Fetch");
                break;
            }
        }
    }
    let _ = target.send_raw_command("Fetch.disable", NoParams).await;
}

/// The command that answers a Fetch event of the proxy auth handler.
struct FetchAnswer {
    /// `Fetch.continueRequest` or `Fetch.continueWithAuth`.
    method: &'static str,
    params: serde_json::Value,
    /// The request it answers, for the log.
    request: String,
}

impl FetchAnswer {
    /// Sends it on `target`; an auth answer's outcome is logged without
    /// what it carried.
    async fn send(self, target: CdpTarget) {
        let result = target.send_raw_command(self.method, self.params).await;
        if self.method == "Fetch.continueWithAuth" {
            log_auth_result(&self.request, &result);
        }
    }
}

/// What answers `event`: a paused request goes on, a challenge gets the
/// proxy's credentials ([`auth_challenge_response`], which counts the
/// attempts here, in the order the challenges came); other events need no
/// answer.
fn fetch_answer(
    event: &WsResponse,
    credentials: &ProxyCredentials,
    attempts: &mut AuthAttempts,
) -> Option<FetchAnswer> {
    let params = event.params.as_ref()?;
    let request = params.get("requestId")?.as_str()?.to_string();
    let (method, params) = match event.method.as_deref()? {
        "Fetch.requestPaused" => ("Fetch.continueRequest", json!({"requestId": request})),
        "Fetch.authRequired" => {
            let response = auth_challenge_response(params, credentials, attempts);
            let params = json!({"requestId": request, "authChallengeResponse": response});
            ("Fetch.continueWithAuth", params)
        }
        _ => return None,
    };
    Some(FetchAnswer {
        method,
        params,
        request,
    })
}

/// Credentials go only to a proxy's challenge (HTTP 407, `source: "Proxy"`);
/// a site's 401 gets the browser's default handling, never our password.
/// A request challenged more than [`MAX_AUTH_ATTEMPTS`] times is cancelled:
/// the proxy rejected the credentials.
fn auth_challenge_response(
    params: &serde_json::Value,
    credentials: &ProxyCredentials,
    attempts: &mut AuthAttempts,
) -> serde_json::Value {
    let from_proxy = params
        .pointer("/authChallenge/source")
        .and_then(|v| v.as_str())
        == Some("Proxy");
    let request = params
        .get("requestId")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    if from_proxy && !attempts.allow(request) {
        tracing::warn!(
            request,
            "proxy rejected the credentials; challenge cancelled"
        );
        return json!({"response": "CancelAuth"});
    }
    if from_proxy {
        json!({
            "response": "ProvideCredentials",
            "username": credentials.username,
            "password": credentials.password
        })
    } else {
        json!({"response": "Default"})
    }
}

/// Logs the outcome by request id and error kind: the reply (or the error
/// text) may echo the credentials.
fn log_auth_result(request_id: &str, result: &CdpResult<WsResponse>) {
    match result {
        Ok(_) => tracing::debug!(request_id, "proxy auth challenge answered"),
        Err(e) => tracing::warn!(
            request_id,
            error = error_kind(e),
            "proxy auth answer failed"
        ),
    }
}

/// Navigates to the pre-warm URL; the log names its host only.
async fn prewarm(target: &CdpTarget, url: &str) {
    tracing::info!(url = %crate::util::url::redacted(url), "proxy auth pre-warm navigation");
    let _ = target
        .send_raw_command("Page.navigate", json!({"url": url}))
        .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::cdp_domains::tests::spawn_mock_chrome_server;
    use crate::handler::chrome_instance::MockChromeManager;
    use rust_mcp_sdk::schema::CallToolRequestParams;
    use serde_json::json;
    use std::sync::Arc;
    use tokio::sync::Mutex;

    #[tokio::test]
    async fn test_enable_proxy_auth_params_deserialization() {
        let params: Result<CallToolRequestParams, _> = serde_json::from_value(json!({
            "name": "enable_proxy_auth",
            "arguments": {
                "username": "user",
                "password": "pass"
            }
        }));
        assert!(params.is_ok());
    }

    #[tokio::test]
    async fn test_enable_proxy_auth_tool_deserialization_default() {
        let tool: Result<EnableProxyAuthTool, _> = serde_json::from_value(json!({
            "username": "user",
            "password": "pass"
        }));
        assert!(tool.is_ok());
        let tool = tool.unwrap();
        assert_eq!(tool.username, Some("user".to_string()));
        assert_eq!(tool.password, Some("pass".to_string()));
        assert_eq!(tool.resource_type, None);
        assert_eq!(tool.prewarm_url, None);
    }

    #[tokio::test]
    async fn test_enable_proxy_auth_tool_deserialization_with_optionals() {
        let tool: Result<EnableProxyAuthTool, _> = serde_json::from_value(json!({
            "username": "user",
            "password": "pass",
            "resource_type": "Image",
            "prewarm_url": "https://example.com"
        }));
        assert!(tool.is_ok());
        let tool = tool.unwrap();
        assert_eq!(tool.resource_type, Some("Image".to_string()));
        assert_eq!(tool.prewarm_url, Some("https://example.com".to_string()));
    }

    #[tokio::test]
    async fn test_enable_proxy_auth_handle() {
        let port = spawn_mock_chrome_server().await;

        let mut handler = McpHandler::new_test();
        handler.proxy.proxy_server = Some("http://proxy.example.com:8080".into());
        Arc::get_mut(&mut handler.default_session)
            .unwrap()
            .chrome_manager = Arc::new(Mutex::new(MockChromeManager::new(port)));

        let params: CallToolRequestParams = serde_json::from_value(json!({
            "name": "enable_proxy_auth",
            "arguments": {
                "username": "testuser",
                "password": "testpassword"
            }
        }))
        .unwrap();

        let result = EnableProxyAuthTool::handle(params, &handler).await;
        assert!(result.is_ok(), "Handle should succeed: {:?}", result.err());

        let call_result = result.unwrap();
        assert!(!call_result.content.is_empty());
        let content_str = format!("{:?}", call_result.content);
        assert!(
            content_str.contains("Proxy authentication is configured"),
            "Content didn't match: {}",
            content_str
        );
    }

    #[tokio::test]
    async fn test_enable_proxy_auth_handle_with_cli_credentials() {
        let port = spawn_mock_chrome_server().await;

        let mut handler = McpHandler::new_test();
        handler.proxy.proxy_server = Some("http://proxy.example.com:8080".into());
        handler.proxy.proxy_username = Some("cli_user".into());
        handler.proxy.proxy_password = Some("cli_pass".into());
        Arc::get_mut(&mut handler.default_session)
            .unwrap()
            .chrome_manager = Arc::new(Mutex::new(MockChromeManager::new(port)));

        let params: CallToolRequestParams = serde_json::from_value(json!({
            "name": "enable_proxy_auth",
            "arguments": {}
        }))
        .unwrap();

        let result = EnableProxyAuthTool::handle(params, &handler).await;
        assert!(result.is_ok());
    }

    fn dead_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    fn proxy_handler(port: u16) -> McpHandler {
        let mut handler = McpHandler::new_test();
        handler.proxy.proxy_server = Some("http://proxy.example.com:8080".into());
        Arc::get_mut(&mut handler.default_session)
            .unwrap()
            .chrome_manager = Arc::new(Mutex::new(MockChromeManager::new(port)));
        handler
    }

    fn call(arguments: serde_json::Value) -> CallToolRequestParams {
        serde_json::from_value(json!({"name": "enable_proxy_auth", "arguments": arguments}))
            .unwrap()
    }

    /// AUD-LC-08: credentials in --proxy-server are used by
    /// enable_proxy_auth (they no longer go to Chrome's command line).
    #[test]
    fn proxy_url_credentials_are_the_last_fallback() {
        let mut handler = McpHandler::new_test();
        handler.proxy.proxy_server = Some("http://alice:s3cr3t@p:3128".into());
        let tool: EnableProxyAuthTool = serde_json::from_value(json!({})).unwrap();
        let found = tool.credentials(&handler).unwrap();
        assert_eq!(
            (found.username.as_str(), found.password.as_str()),
            ("alice", "s3cr3t")
        );
        handler.proxy.proxy_username = Some("bob".into());
        let tool: EnableProxyAuthTool = serde_json::from_value(json!({"password": "pw"})).unwrap();
        let found = tool.credentials(&handler).unwrap();
        assert_eq!(
            (found.username.as_str(), found.password.as_str()),
            ("bob", "pw")
        );
    }

    fn creds() -> ProxyCredentials {
        ProxyCredentials {
            username: "alice".into(),
            password: "s3cr3t".into(),
        }
    }

    async fn mock_target() -> CdpTarget {
        let port = spawn_mock_chrome_server().await;
        let client = cdp_browser_lite::CdpClient::new(
            &format!("127.0.0.1:{port}"),
            std::time::Duration::from_secs(5),
        )
        .await
        .unwrap();
        CdpTarget::client(client)
    }

    /// AUD-RW-04: when the handler falls behind (lagged events) it keeps
    /// answering; it used to stop with Fetch still enabled, so every later
    /// request of the tab stayed paused for good.
    #[tokio::test]
    async fn lagging_handler_keeps_answering() {
        // Given a page connection whose event ring holds 2 events
        let mock = crate::handler::cdp_domains::tests::spawn_recording_mock().await;
        let ws = format!("ws://127.0.0.1:{}/devtools/page/mock-1", mock.ws_port);
        let client = cdp_browser_lite::CdpClient::connect_with_capacity(
            &ws,
            std::time::Duration::from_secs(5),
            2,
        )
        .await
        .unwrap();
        let target = CdpTarget::client(client);
        let events = target.on_domain("Fetch");
        let handler = tokio::spawn(answer_challenges(target, events, creds()));
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        // When a burst of paused requests overruns it
        for i in 0..20 {
            mock.emit(
                "Fetch.requestPaused",
                json!({"requestId": format!("burst-{i}")}),
                None,
            );
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        // Then a request paused afterwards is still continued
        mock.emit(
            "Fetch.requestPaused",
            json!({"requestId": "after-lag"}),
            None,
        );
        let mut answered = false;
        for _ in 0..100 {
            answered = mock
                .commands_named("Fetch.continueRequest")
                .iter()
                .any(|c| c.params["requestId"] == "after-lag");
            if answered {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        handler.abort();
        assert!(answered, "the handler stopped after lagging");
    }

    /// AUD-RW-05: a request paused as soon as Fetch is enabled is continued
    /// (the handler subscribes before enabling, as on Firefox).
    #[tokio::test]
    async fn request_paused_right_after_enable_is_continued() {
        let mock = crate::handler::cdp_domains::tests::spawn_recording_mock().await;
        crate::handler::cdp_domains::tests::fire_after(
            mock,
            "Fetch.enable",
            "Fetch.requestPaused",
            json!({"requestId": "first"}),
        );
        let handler = proxy_handler(mock.http_port);
        let args = json!({"username": "u", "password": "p", "prewarm_url": "http://127.0.0.1:1/"});
        EnableProxyAuthTool::handle(call(args), &handler)
            .await
            .unwrap();
        let mut continued = false;
        for _ in 0..100 {
            continued = mock
                .commands_named("Fetch.continueRequest")
                .iter()
                .any(|c| c.params["requestId"] == "first");
            if continued {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(continued);
    }

    /// SEC-03: Proxy pre-warm logs only the host.
    #[tokio::test]
    async fn prewarm_log_shows_host_not_query() {
        // Given a captured subscriber and a page target
        let (logs, _guard) = crate::util::log_capture::capture();
        let target = mock_target().await;
        // When the pre-warm navigation runs on a URL carrying a token
        prewarm(&target, "http://api.example.com/?token=abc").await;
        // Then the logs name the host and not the query
        let text = logs.text();
        assert!(text.contains("http://api.example.com"), "{text}");
        assert!(!text.contains("token=abc"), "{text}");
    }

    /// SEC-04: A failed continueWithAuth never logs or returns the password.
    #[test]
    fn failed_continue_with_auth_never_leaks_password() {
        // Given a captured subscriber and an error whose text echoes the params
        let (logs, _guard) = crate::util::log_capture::capture();
        let echo: CdpResult<WsResponse> = Err(cdp_browser_lite::CdpError::ProtocolError {
            code: -32602,
            message: "bad params {\"password\":\"s3cr3t\"}".into(),
        });
        // When the outcome is logged
        log_auth_result("R1", &echo);
        // Then the request id and the error kind are logged, the password is not
        let text = logs.text();
        assert!(
            text.contains("R1") && text.contains("protocol error"),
            "{text}"
        );
        assert!(!text.contains("s3cr3t"), "{text}");
    }

    /// SEC-09: --local also covers the proxy pre-warm URL.
    #[tokio::test]
    async fn local_mode_blocks_prewarm_url() {
        // Given --local and a browser nobody can reach (any command would fail)
        let mut handler = proxy_handler(dead_port());
        handler.flags.local = true;
        // When enable_proxy_auth gets a non-local pre-warm URL
        let args = json!({"username": "u", "password": "p", "prewarm_url": "https://example.com"});
        let result = EnableProxyAuthTool::handle(call(args), &handler).await;
        // Then it fails with the --local error before touching the browser
        let message = format!("{:?}", result.err().unwrap());
        assert!(message.contains("--local"), "{message}");
    }

    /// SEC-10: Missing proxy credentials fail before Fetch is enabled.
    #[tokio::test]
    async fn missing_credentials_fail_before_fetch_enable() {
        // Given --proxy-server set, no credentials anywhere, and an unreachable browser
        let handler = proxy_handler(dead_port());
        // When enable_proxy_auth is called
        let result = EnableProxyAuthTool::handle(call(json!({})), &handler).await;
        // Then it fails on the credentials, i.e. before any command could be sent
        let message = format!("{:?}", result.err().unwrap());
        assert!(message.contains("Proxy credentials missing"), "{message}");
    }

    /// SEC-11: Credentials are only given to a proxy (407).
    #[test]
    fn credentials_only_answer_proxy_challenges() {
        // Given proxy auth with user alice
        let creds = creds();
        // When a site's challenge arrives
        let site = json!({"requestId": "R1", "authChallenge": {"source": "Server", "origin": "https://a"}});
        let mut attempts = AuthAttempts::default();
        let answer = auth_challenge_response(&site, &creds, &mut attempts);
        // Then the browser's default handling is used and no credentials are sent
        assert_eq!(answer, json!({"response": "Default"}));
        // And a proxy's challenge gets the credentials
        let proxy =
            json!({"requestId": "R2", "authChallenge": {"source": "Proxy", "origin": "http://p"}});
        let answer = auth_challenge_response(&proxy, &creds, &mut attempts);
        assert_eq!(answer["response"], "ProvideCredentials");
        assert_eq!(answer["username"], "alice");
    }

    /// AUD-RW-06: a request the proxy keeps challenging gets the credentials
    /// MAX_AUTH_ATTEMPTS times, then the challenge is cancelled (wrong
    /// credentials looped, each attempt sending the password again).
    #[test]
    fn rejected_credentials_are_not_resent_forever() {
        let creds = creds();
        let mut attempts = AuthAttempts::default();
        let proxy = |id: &str| json!({"requestId": id, "authChallenge": {"source": "Proxy"}});
        for _ in 0..MAX_AUTH_ATTEMPTS {
            let answer = auth_challenge_response(&proxy("R1"), &creds, &mut attempts);
            assert_eq!(answer["response"], "ProvideCredentials");
        }
        let answer = auth_challenge_response(&proxy("R1"), &creds, &mut attempts);
        assert_eq!(answer, json!({"response": "CancelAuth"}));
        // And another request still gets them
        let answer = auth_challenge_response(&proxy("R2"), &creds, &mut attempts);
        assert_eq!(answer["response"], "ProvideCredentials");
    }

    /// A handler replaced by one whose `Fetch` runs in another session (the
    /// tab registered since, or the active tab changed) has `Fetch`
    /// disabled in its own: left on, it paused the page's requests for
    /// nobody and the page hung. One in the same session is only replaced.
    #[tokio::test]
    async fn a_handler_replaced_from_another_session_stops_pausing() {
        // Given a handler whose Fetch runs in a session of the tab
        let mock = crate::handler::cdp_domains::tests::spawn_recording_mock().await;
        let address = format!("127.0.0.1:{}", mock.http_port);
        let timeout = std::time::Duration::from_secs(2);
        let browser = cdp_browser_lite::BrowserClient::connect(&address, timeout)
            .await
            .unwrap();
        let first = CdpTarget::tab(browser.attach("T-page-1").await.unwrap());
        let second = CdpTarget::tab(browser.attach("T-page-1").await.unwrap());
        let handlers = super::super::ProxyAuthTasks::default();
        let handler = |fetch: &CdpTarget| super::super::ProxyAuth {
            tasks: ListenerHandles::default(),
            fetch: fetch.clone(),
        };
        replace_handler(&handlers, None, handler(&first)).await;
        // When it is replaced by one in the same session, then by one in another
        replace_handler(&handlers, None, handler(&first)).await;
        assert!(mock.commands_named("Fetch.disable").is_empty());
        replace_handler(&handlers, None, handler(&second)).await;
        // Then Fetch is disabled in the first session only
        let disabled = mock.commands_named("Fetch.disable");
        assert_eq!(disabled.len(), 1);
        let first_session = first.page_tab().unwrap().session_id();
        assert_eq!(disabled[0].session_id.as_deref(), Some(first_session));
    }

    /// SEC-16: Enabling proxy auth twice keeps a single handler.
    #[tokio::test]
    async fn second_enable_replaces_proxy_handler() {
        // Given proxy auth enabled once on the session page
        let handler = proxy_handler(spawn_mock_chrome_server().await);
        let args = json!({"username": "u", "password": "p"});
        EnableProxyAuthTool::handle(call(args.clone()), &handler)
            .await
            .unwrap();
        let tasks = handler.default_session.proxy_auth_tasks.clone();
        let first = tasks.lock().await.get(&None).unwrap().tasks.abort_handles();
        // When it is enabled again on the same target
        EnableProxyAuthTool::handle(call(args), &handler)
            .await
            .unwrap();
        tokio::task::yield_now().await;
        // Then the first handler tasks were aborted and only one entry remains
        assert!(
            first.iter().all(|h| h.is_finished()),
            "first handler still running"
        );
        assert_eq!(tasks.lock().await.len(), 1);
    }
}
