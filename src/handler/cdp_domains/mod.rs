use crate::handler::chrome_instance::tab_registry::TabDomainStates;
use cdp_browser_lite::{NoParams, Tab};
use std::sync::Arc;
use tokio::sync::Mutex;

pub mod custom;
pub mod debugger;
pub mod fetch;
pub mod input;
pub mod network;
pub(crate) mod own_world;
pub mod page;
pub mod runtime;
pub mod storage;
pub mod webauthn;
pub mod webmcp;

#[cfg(test)]
pub(crate) mod tests {
    use cdp_browser_lite::{CdpClient, WsResponse};
    use serde_json::json;
    use std::time::Duration;

    /// Attaches to the mock's page target and registers it as a tab of
    /// `session`; returns the tab id. The mock must outlive the test.
    pub(crate) async fn register_mock_tab(session: &crate::handler::BrowserSession) -> String {
        let port = spawn_mock_chrome_server().await;
        register_tab_on(session, port).await
    }

    /// Attaches to the page target of the mock on `port` and registers it
    /// as a tab of `session`; returns the tab id.
    pub(crate) async fn register_tab_on(
        session: &crate::handler::BrowserSession,
        port: u16,
    ) -> String {
        register_target_on(session, port, "T-page-1").await
    }

    /// [`register_tab_on`] for the mock's target `target` (the mock
    /// attaches to any id): a tab of its own.
    pub(crate) async fn register_target_on(
        session: &crate::handler::BrowserSession,
        port: u16,
        target: &str,
    ) -> String {
        let address = format!("127.0.0.1:{port}");
        let browser = cdp_browser_lite::BrowserClient::connect(&address, Duration::from_secs(5))
            .await
            .expect("BrowserClient connect to mock");
        let tab = browser.attach(target).await.expect("attach to mock");
        let info = crate::handler::chrome_instance::tab_registry::NewTab::new(
            None,
            "https://example.test",
        );
        crate::util::sync::write(&session.tabs)
            .register_tab(tab, info, false)
            .expect("register tab")
    }

    pub(crate) fn make_event(method: &str, params: serde_json::Value) -> WsResponse {
        WsResponse {
            method: Some(method.to_string()),
            params: Some(params),
            ..Default::default()
        }
    }

    pub(crate) async fn spawn_mock_chrome_server() -> u16 {
        spawn_recording_mock().await.http_port
    }

    /// The id of the world of the server's snippets (`own_world`) in every
    /// page of [`spawn_recording_mock`].
    pub(crate) const OWN_WORLD: u64 = 77;

    /// A mock DevTools server that lives for the whole test run, so tests
    /// can read the commands it recorded.
    pub(crate) async fn spawn_recording_mock()
    -> &'static cdp_browser_lite::test_support::mock_devtools::MockDevTools {
        use cdp_browser_lite::test_support::mock_devtools::{MockDevTools, MockWsBehavior};
        let mock = MockDevTools::start(MockWsBehavior::StayOpen).await;
        let world = |_: &_| json!({ "executionContextId": OWN_WORLD });
        mock.respond_with("Page.createIsolatedWorld", world);
        // Leaked so it keeps running during the test
        Box::leak(Box::new(mock))
    }

    /// Starts a mock server (`start`) on a runtime of its own, kept for the
    /// test run, so a responder that sleeps holds only that runtime: on the
    /// test's, the reply it delayed could reach a waiting call at the same
    /// poll as the call's timer, and the call took the reply.
    pub(crate) fn on_own_runtime<T, F>(start: impl FnOnce() -> F + Send + 'static) -> &'static T
    where
        T: Send + Sync + 'static,
        F: std::future::Future<Output = T>,
    {
        let (sent, received) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async move {
                let mock: &'static T = Box::leak(Box::new(start().await));
                sent.send(mock).unwrap();
                std::future::pending::<()>().await;
            });
        });
        received.recv().unwrap()
    }

    /// Loads a document at `url`, of the loader `L1`, on the session of the
    /// next `command` the mock receives, a navigation or a reload.
    pub(crate) fn fire_load_after(
        mock: &'static cdp_browser_lite::test_support::mock_devtools::MockDevTools,
        command: &'static str,
        url: &str,
    ) {
        fire_events_after(mock, command, landed("L1", url));
    }

    /// What Chrome tells of the document of `loader` as it loads at `url`:
    /// that the top frame, `F1`, commits it, then its `load`.
    pub(crate) fn landed(loader: &str, url: &str) -> Vec<(&'static str, serde_json::Value)> {
        let frame = json!({"id": "F1", "loaderId": loader, "url": url});
        let committed = json!({"frame": frame, "type": "Navigation"});
        vec![
            ("Page.frameNavigated", committed),
            ("Page.loadEventFired", json!({"timestamp": 1.0})),
        ]
    }

    /// Chrome's refusal of a command on a tab that commits a document ("Not
    /// attached to an active page"): of the first `refusals` ones.
    pub(crate) fn inactive_page(
        refusals: u64,
    ) -> impl Fn() -> Option<serde_json::Value> + Send + Sync + 'static {
        let asked = std::sync::atomic::AtomicU64::new(0);
        move || {
            let before = asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let error = json!({"code": -32000, "message": "Not attached to an active page"});
            (before < refusals).then(|| json!({"error": error}))
        }
    }

    /// Emits `event` on the session of the next `command` the mock receives.
    pub(crate) fn fire_after(
        mock: &'static cdp_browser_lite::test_support::mock_devtools::MockDevTools,
        command: &'static str,
        event: &'static str,
        params: serde_json::Value,
    ) {
        fire_events_after(mock, command, vec![(event, params)]);
    }

    /// Emits `events`, in order, on the session of the next `command` the
    /// mock receives.
    pub(crate) fn fire_events_after(
        mock: &'static cdp_browser_lite::test_support::mock_devtools::MockDevTools,
        command: &'static str,
        events: Vec<(&'static str, serde_json::Value)>,
    ) {
        let seen = mock.commands_named(command).len();
        tokio::spawn(async move {
            let Some(session) = next_command_session(mock, command, seen).await else {
                return;
            };
            for (event, params) in events {
                mock.emit(event, params, session.as_deref());
            }
        });
    }

    /// The session of the `seen`-th `command` the mock receives (within
    /// 2.5 s).
    async fn next_command_session(
        mock: &cdp_browser_lite::test_support::mock_devtools::MockDevTools,
        command: &str,
        seen: usize,
    ) -> Option<Option<String>> {
        let sent = received(mock, command, seen + 1).await;
        sent.get(seen).map(|sent| sent.session_id.clone())
    }

    /// The commands `method` the mock received, once they are `count` or 2.5 s
    /// passed: one whose reply the server does not wait for comes after the
    /// call that sent it.
    pub(crate) async fn received(
        mock: &cdp_browser_lite::test_support::mock_devtools::MockDevTools,
        method: &str,
        count: usize,
    ) -> Vec<cdp_browser_lite::test_support::mock_devtools::RecordedCommand> {
        for _ in 0..500 {
            if mock.commands_named(method).len() >= count {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        mock.commands_named(method)
    }

    /// Makes the mock's current history entry `url` (the committed URL).
    pub(crate) fn committed_url(
        mock: &cdp_browser_lite::test_support::mock_devtools::MockDevTools,
        url: &'static str,
    ) {
        mock.respond_with("Page.getNavigationHistory", move |_| {
            json!({"currentIndex": 1, "entries": [{"id": 1, "url": "about:blank"}, {"id": 2, "url": url}]})
        });
    }

    /// A tool call named `name` with `arguments`.
    pub(crate) fn call(
        name: &str,
        arguments: serde_json::Value,
    ) -> rust_mcp_sdk::schema::CallToolRequestParams {
        serde_json::from_value(json!({"name": name, "arguments": arguments})).unwrap()
    }

    /// The text of a tool reply's first content block.
    pub(crate) fn reply_text(result: &rust_mcp_sdk::schema::CallToolResult) -> String {
        result.content[0].as_text_content().unwrap().text.clone()
    }

    /// A handler whose default Chrome instance talks to the mock on `port`.
    pub(crate) fn mock_handler(port: u16) -> crate::handler::McpHandler {
        let mut handler = crate::handler::McpHandler::new_test();
        std::sync::Arc::get_mut(&mut handler.default_session)
            .unwrap()
            .chrome_manager = std::sync::Arc::new(tokio::sync::Mutex::new(
            crate::handler::chrome_instance::MockChromeManager::new(port),
        ));
        handler
    }

    #[tokio::test]
    async fn test_mock_chrome_server_connection() {
        let port = spawn_mock_chrome_server().await;
        let addr = format!("127.0.0.1:{}", port);

        let client_res = CdpClient::new(&addr, Duration::from_secs(2)).await;
        assert!(
            client_res.is_ok(),
            "Failed to connect to mock server: {:?}",
            client_res.err()
        );

        let client = client_res.unwrap();
        let res = client.send_raw_command("Runtime.enable", json!({})).await;
        assert!(res.is_ok(), "Failed to send command: {:?}", res.err());
    }

    #[tokio::test]
    async fn test_mock_chrome_server_multiple_commands() {
        let port = spawn_mock_chrome_server().await;
        let addr = format!("127.0.0.1:{}", port);

        let client = CdpClient::new(&addr, Duration::from_secs(2))
            .await
            .expect("Failed to connect");

        for i in 0..5 {
            let res = client
                .send_raw_command("Runtime.evaluate", json!({"expression": format!("{}", i)}))
                .await;
            assert!(res.is_ok(), "Command {} failed: {:?}", i, res.err());
        }
    }

    /// ISSUE-81 (Chrome): a tab intercepts its file choosers, so Chrome
    /// reports them (`Page.fileChooserOpened`) instead of opening its own.
    #[tokio::test]
    async fn tabs_intercept_file_choosers() {
        let mock = spawn_recording_mock().await;
        let addr = format!("127.0.0.1:{}", mock.http_port);
        let browser = cdp_browser_lite::BrowserClient::connect(&addr, Duration::from_secs(2))
            .await
            .unwrap();
        let tab = browser.attach("T-tab-1").await.unwrap();
        super::enable_tab_domains(&tab, &Default::default(), &Default::default()).await;
        let sent = mock.commands_named("Page.setInterceptFileChooserDialog");
        assert_eq!(sent[0].params, serde_json::json!({"enabled": true}));
    }

    /// What a debugger tool set while a new page was being enabled (a popup
    /// slow to answer) holds once it is: Chrome refuses it before
    /// `Debugger.enable`, and the enabling told it to skip every pause.
    #[tokio::test]
    async fn enabling_keeps_what_the_debugger_tools_set() {
        // Given a tab the agent asked to pause on exceptions
        let mock = spawn_recording_mock().await;
        let addr = format!("127.0.0.1:{}", mock.http_port);
        let browser = cdp_browser_lite::BrowserClient::connect(&addr, Duration::from_secs(2))
            .await
            .unwrap();
        let tab = browser.attach("T-tab-1").await.unwrap();
        let debugger =
            std::sync::Arc::<tokio::sync::Mutex<crate::handler::DebuggerState>>::default();
        debugger.lock().await.pause_on_exceptions =
            crate::handler::debugging::PauseOnExceptions::All;
        // When its domains are enabled
        super::enable_tab_domains(&tab, &Default::default(), &debugger).await;
        // Then Chrome is told so, once its debugger is on
        let sent = mock.commands();
        let debugger = sent.iter().filter(|c| c.method.starts_with("Debugger."));
        let sent: Vec<_> = debugger.map(|c| (c.method.as_str(), &c.params)).collect();
        assert_eq!(sent[0].0, "Debugger.enable");
        let own = json!({"patterns": ["^browser-control-mcp://snippet$"]});
        assert_eq!(sent[1], ("Debugger.setBlackboxPatterns", &own));
        let skip = json!({"skip": false});
        assert_eq!(sent[2], ("Debugger.setSkipAllPauses", &skip));
        let all = json!({"state": "all"});
        assert_eq!(sent[3], ("Debugger.setPauseOnExceptions", &all));
    }

    /// What a debugger tool sets while Chrome is being told how a tab that
    /// is slow to answer pauses holds: the settings read before the change
    /// are not told after it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_setting_changed_while_chrome_is_told_holds() {
        use std::sync::atomic::{AtomicBool, Ordering};
        // Given a Chrome that answers the first setting it is told late,
        // once the tool below is done or half a second later
        let mock = spawn_recording_mock().await;
        let (done, tool_done) = std::sync::mpsc::channel();
        let (tool_done, first) = (std::sync::Mutex::new(tool_done), AtomicBool::new(true));
        mock.respond_with("Debugger.setSkipAllPauses", move |_| {
            if first.swap(false, Ordering::SeqCst) {
                let wait = Duration::from_millis(500);
                let _ = tool_done.lock().unwrap().recv_timeout(wait);
            }
            json!({})
        });
        // One connection each, so that the tool's commands are not held up.
        let addr = format!("127.0.0.1:{}", mock.http_port);
        let attach = async || {
            let limit = Duration::from_secs(5);
            let browser = cdp_browser_lite::BrowserClient::connect(&addr, limit).await;
            let tab = browser.unwrap().attach("T-tab-1").await.unwrap();
            super::cdp_target::CdpTarget::tab(tab)
        };
        let (enabled, tools) = (attach().await, attach().await);
        let debugger =
            std::sync::Arc::<tokio::sync::Mutex<crate::handler::DebuggerState>>::default();
        // When the tab is enabled, and a tool sets it to pause meanwhile
        let state = debugger.clone();
        let enabling = tokio::spawn(async move {
            super::debugger::sync_pauses(&enabled, &state).await;
        });
        let told = async {
            while mock.commands_named("Debugger.setSkipAllPauses").is_empty() {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), told)
            .await
            .unwrap();
        debugger.lock().await.pause_on_exceptions =
            crate::handler::debugging::PauseOnExceptions::All;
        super::debugger::sync_pauses(&tools, &debugger).await;
        let _ = done.send(());
        enabling.await.unwrap();
        // Then that is what Chrome is told last
        for (method, expected) in [
            ("Debugger.setSkipAllPauses", json!({"skip": false})),
            ("Debugger.setPauseOnExceptions", json!({"state": "all"})),
        ] {
            let told = mock.commands_named(method);
            assert_eq!(told.last().unwrap().params, expected, "{method}");
        }
    }

    #[tokio::test]
    async fn given_enable_tab_domains_when_webmcp_enable_succeeds_then_availability_is_enabled() {
        use cdp_browser_lite::BrowserClient;
        use std::sync::Arc;
        use tokio::sync::Mutex;

        let port = spawn_mock_chrome_server().await;
        let addr = format!("127.0.0.1:{}", port);
        let browser = BrowserClient::connect(&addr, Duration::from_secs(2))
            .await
            .expect("BrowserClient connect");
        let tab = browser.attach("T-tab-1").await.expect("attach tab");
        let webmcp_state = Arc::new(Mutex::new(super::webmcp::WebmcpState {
            availability: super::webmcp::WebmcpAvailability::Pending,
            ..Default::default()
        }));

        super::enable_tab_domains(&tab, &webmcp_state, &Default::default()).await;

        let st = webmcp_state.lock().await;
        assert_eq!(st.availability, super::webmcp::WebmcpAvailability::Enabled);
    }
}
pub(crate) mod cdp_target;
pub(crate) mod event_pump;
pub(crate) mod frame_scope;
pub(crate) mod frame_watch;
pub mod log;
pub(crate) mod object_group;
pub mod performance;
mod told;
pub mod tracing;

/// Enables the standard CDP domains on a per-tab session. Errors are ignored:
/// a missing domain only degrades that capability, it must not fail the tab.
/// The `WebMCP.enable` result is recorded in `webmcp_state.availability`.
pub(crate) async fn enable_tab_domains(
    tab: &Tab,
    webmcp_state: &Arc<Mutex<webmcp::WebmcpState>>,
    debugger_state: &Arc<Mutex<crate::handler::DebuggerState>>,
) {
    for cmd in [
        // First: Chrome answers no command of a popup that waits for its
        // server, but tells by this one that it does (`page::leaving`).
        "Page.enable",
        "Runtime.enable",
        "Network.enable",
        "Log.enable",
        "Performance.enable",
        "Debugger.enable",
        // The issues of Chrome's Issues panel (ISSUE-60).
        "Audits.enable",
    ] {
        let _ = tab.send_raw_command(cmd, NoParams).await;
    }
    // Chrome then reports a page's file chooser instead of opening its own
    // (ISSUE-81); `upload_file` sets the files.
    let intercept = serde_json::json!({"enabled": true});
    let _ = tab
        .send_raw_command("Page.setInterceptFileChooserDialog", intercept)
        .await;
    // A new tab has no breakpoint: the page's `debugger;` statements are
    // skipped until one is set (`DebuggerState::skips_pauses`), which a tool
    // may have done by now on a popup slow to answer.
    let target = cdp_target::CdpTarget::tab(tab.clone());
    debugger::pass_over_snippets(&target).await;
    debugger::sync_pauses(&target, debugger_state).await;
    let enable_res = tab.send_raw_command("WebMCP.enable", NoParams).await;
    let availability = if enable_res.is_ok() {
        webmcp::WebmcpAvailability::Enabled
    } else {
        webmcp::WebmcpAvailability::Unsupported
    };
    let mut st = webmcp_state.lock().await;
    st.availability = availability;
}

/// Starts every per-tab domain listener on the tab's CDP target.
pub(crate) fn start_tab_listeners(
    tab: &Tab,
    states: TabDomainStates,
) -> event_pump::ListenerHandles {
    let mut handles = event_pump::ListenerHandles::default();
    let target = cdp_target::CdpTarget::tab(tab.clone());
    let TabDomainStates {
        debugger: dbg,
        network: net,
        log,
        tracing: trace,
        webmcp,
        dialog,
        routes,
        emulation,
        init_script,
    } = states;
    handles.push(debugger::start_debugger_listener(&target, dbg.clone()));
    for handle in page::start_dialog_listener(&target, dialog, dbg.clone()) {
        handles.push(handle);
    }
    handles.push(network::start_network_listener(&target, net.clone()));
    let sinks = frame_watch::FrameSinks::new(log.clone(), net.clone(), dbg, routes)
        .with_emulation(emulation)
        .with_init_script(init_script);
    handles.push(frame_watch::start_frame_watcher(tab, sinks));
    handles.push(page::start_page_listener(
        &target,
        net,
        Some(webmcp::WebmcpNavSync {
            state: webmcp.clone(),
            target: target.clone(),
        }),
    ));
    handles.absorb(log::start_log_listener(&target, log));
    handles.push(tracing::start_tracing_listener(&target, trace));
    handles.push(webmcp::start_webmcp_listener(&target, webmcp));
    handles
}
