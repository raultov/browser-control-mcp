use crate::handler::McpHandler;
use crate::handler::cdp_domains::cdp_target::{Attached, CdpTarget};
use cdp_browser_lite::{CdpResult, WsResponse};
use rust_mcp_sdk::{
    macros,
    schema::{CallToolError, CallToolRequestParams, CallToolResult},
};
use serde_json::json;

#[macros::mcp_tool(
    name = "reload",
    description = "Reloads the tab and waits for the load, as navigate does."
)]
#[derive(Debug, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema)]
pub struct ReloadTool {
    /// Default: 'default'.
    pub instance_id: Option<String>,
    /// Default: the active tab.
    pub tab_id: Option<String>,
    /// As navigate's.
    pub init_script: Option<String>,
}

impl ReloadTool {
    pub async fn handle(
        params: CallToolRequestParams,
        handler: &McpHandler,
    ) -> Result<CallToolResult, CallToolError> {
        let args: ReloadTool = crate::handler::parse_args(params)?;
        let session = handler.session(args.instance_id.clone()).await?;
        let target = session.target_to_load(args.tab_id.clone()).await?;
        let script = args.init_script.as_deref();
        super::init_script::set(&session, args.tab_id.as_ref(), &target, script).await?;
        // Subscribed first: `load` can fire before the reply is read.
        let mut page_events = target.on_domain("Page");
        let reload = async {
            let reply = send_reload(&target)
                .await
                .map_err(|e| crate::handler::cdp_failure("Failed to reload page", &e))?;
            let loaded = super::navigate::wait_for_load(&mut page_events).await;
            Ok::<_, String>((reply, loaded))
        };
        // A page paused in the debugger (or showing a dialog) while it
        // loads never fires `load`: the call ends saying so, as on Firefox.
        // Listened for before the command is sent: the pause can come
        // right after its reply.
        let (resp, loaded) = match target.race_interruptions("reload", reload).await {
            Ok(reloaded) => reloaded.map_err(CallToolError::from_message)?,
            Err(stopped) => {
                let local = handler.flags.local;
                let interrupted = super::navigate::interrupted(&target, local, &stopped, "reload");
                return Err(interrupted.await);
            }
        };
        let browser = resp.result.unwrap_or_else(|| json!({}));
        let network = session.network_state(args.tab_id.clone())?;
        let outcome = super::navigate::finish(&target, "", browser, loaded).await;
        let outcome = super::navigate::with_status(outcome, &target, &network).await?;
        // The page's server may now redirect elsewhere.
        super::navigate::stay_local(&target, handler.flags.local, &outcome.url).await?;
        let state = session.init_script_state(args.tab_id.clone())?;
        let outcome = outcome.noting(state.lock().await.note(script));
        let tab_id = session.tab_id_of(args.tab_id.as_deref());
        Ok(outcome.reply("Page reloaded.", tab_id.as_deref()))
    }
}

/// `Page.reload` of the tab of `target`, whose page may have crashed. Such
/// a page is reloaded from a session of its own (#420): Chrome hands the
/// command over to the renderer it starts, which has the session it came
/// from skip every debugger pause until the tab's next document, and the
/// one the reload brings back is not that one. From the tab's session its
/// breakpoints and exceptions no longer paused it, whatever it was sent
/// (measured on Chrome 158).
async fn send_reload(target: &CdpTarget) -> CdpResult<WsResponse> {
    let own = match target.page_tab() {
        Some(tab) if target.is_crashed().await => Some(Attached::to(tab.target_id(), tab).await?),
        _ => None,
    };
    let from = match &own {
        Some(own) => CdpTarget::tab(own.session().clone()),
        None => target.clone(),
    };
    let reply = from.send_raw_command("Page.reload", json!({})).await;
    if !reply.as_ref().is_err_and(|e| is_transient(&e.to_string())) {
        return reply;
    }
    // Right after a navigation Chrome may still be committing the new
    // document: retry once after a short pause.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    from.send_raw_command("Page.reload", json!({})).await
}

/// Whether a `Page.reload` error is the transient one Chrome returns while
/// it is still committing a navigation, worth one retry.
fn is_transient(error: &str) -> bool {
    error.contains("Not attached to an active page")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::cdp_domains::tests::{
        call, committed_url, fire_load_after, mock_handler, register_tab_on, reply_text,
        spawn_recording_mock,
    };
    use rust_mcp_sdk::schema::CallToolRequestParams;
    use serde_json::json;

    #[tokio::test]
    async fn test_reload_params_deserialization() {
        let params: Result<CallToolRequestParams, _> = serde_json::from_value(json!({
            "name": "reload",
            "arguments": {}
        }));
        assert!(params.is_ok());
    }

    #[tokio::test]
    async fn test_reload_tool_deserialization() {
        let tool: Result<ReloadTool, _> = serde_json::from_value(json!({}));
        assert!(tool.is_ok());
    }

    /// NAV-05: reload answers the same shape as navigate, after `load`.
    #[tokio::test]
    async fn reload_reports_url_after_load() {
        // Given a Chrome showing /page
        let mock = spawn_recording_mock().await;
        committed_url(mock, "http://127.0.0.1:8/page");
        fire_load_after(mock, "Page.reload");
        let handler = mock_handler(mock.http_port);
        // When reload runs
        let reply = ReloadTool::handle(call("reload", json!({})), &handler)
            .await
            .unwrap();
        // Then it waited for load and reports the URL in the shared shape
        let text = reply_text(&reply);
        assert!(text.starts_with("Page reloaded."), "{text}");
        let body: serde_json::Value =
            serde_json::from_str(&text[text.find('{').unwrap()..]).unwrap();
        assert_eq!(body["url"], "http://127.0.0.1:8/page");
        assert!(body.get("tab_id").is_some() && body.get("browser").is_some());
        assert!(body.get("notes").is_none(), "load fired: {body}");
    }

    /// NAV-07 (#105): with --local, a reload that ends (after a redirect the
    /// server now answers) on an address that is not local fails naming
    /// --local, and the tab is sent back to about:blank.
    #[tokio::test]
    async fn local_mode_refuses_a_reload_that_ends_remote() {
        // Given a --local Chrome whose reload lands on a remote page
        let mock = spawn_recording_mock().await;
        committed_url(mock, "http://127.0.0.2:8/m.html");
        fire_load_after(mock, "Page.reload");
        let mut handler = mock_handler(mock.http_port);
        handler.flags.local = true;
        // When reload runs
        let error = ReloadTool::handle(call("reload", json!({})), &handler)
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

    /// #117: with --local, a reload that lands on a remote page opening a
    /// dialog while loading fails as --local, not quoting the dialog; the
    /// dialog is dismissed and the tab sent back to about:blank.
    #[tokio::test]
    async fn local_mode_refuses_a_reload_that_ends_on_a_remote_dialog() {
        // Given a --local Chrome whose reload lands on a remote page that alerts
        let mock = spawn_recording_mock().await;
        committed_url(mock, "http://127.0.0.2:8/alert.html");
        mock.respond_with("Page.handleJavaScriptDialog", |_| json!({}));
        let alert = json!({"url": "http://127.0.0.2:8/alert.html", "message": "PageText", "type": "alert", "hasBrowserHandler": false, "defaultPrompt": ""});
        let opening = "Page.javascriptDialogOpening";
        crate::handler::cdp_domains::tests::fire_after(mock, "Page.reload", opening, alert);
        let mut handler = mock_handler(mock.http_port);
        handler.flags.local = true;
        // When reload runs
        let error = ReloadTool::handle(call("reload", json!({})), &handler)
            .await
            .unwrap_err()
            .to_string();
        // Then it fails naming --local, not the dialog, and the tab is blank
        assert!(
            error.contains("--local") && !error.contains("PageText"),
            "{error}"
        );
        assert_eq!(mock.commands_named("Page.handleJavaScriptDialog").len(), 1);
        let sent = mock.commands_named("Page.navigate");
        assert_eq!(sent[0].params["url"], "about:blank");
    }

    /// #124: with --local, a reload that lands on a remote page pausing in
    /// the debugger while loading fails as --local, not naming the pause;
    /// the pause is ended and the tab sent back to about:blank.
    #[tokio::test]
    async fn local_mode_refuses_a_reload_that_pauses_on_a_remote_page() {
        // Given a --local Chrome whose reload lands on a remote page that pauses
        let mock = spawn_recording_mock().await;
        committed_url(mock, "http://127.0.0.2:8/pause.html");
        crate::handler::cdp_domains::page::navigate::tests::pause_after(mock, "Page.reload");
        let mut handler = mock_handler(mock.http_port);
        handler.flags.local = true;
        // When reload runs
        let error = ReloadTool::handle(call("reload", json!({})), &handler)
            .await
            .unwrap_err()
            .to_string();
        // Then it fails naming --local, not the pause, and the tab is blank
        assert!(
            error.contains("--local") && !error.contains("paused in the debugger"),
            "{error}"
        );
        let resumes = mock.commands_named("Debugger.resume");
        assert!(
            resumes
                .iter()
                .any(|c| c.params["terminateOnResume"] == true)
        );
        let sent = mock.commands_named("Page.navigate");
        assert_eq!(sent[0].params["url"], "about:blank");
    }

    /// A pause announced right after Chrome answers `Page.reload`, before
    /// reload listens for interruptions (the order a slow machine showed),
    /// also ends the wait: reload listens before it sends the command, as
    /// navigate does. The tab's debugger state is held meanwhile, as the
    /// listening starts by reading it.
    #[tokio::test]
    async fn a_pause_right_after_the_reload_reply_ends_the_wait() {
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let state = handler
            .session(None)
            .await
            .unwrap()
            .debugger_state(None)
            .unwrap();
        let location = json!({"scriptId": "7", "lineNumber": 2, "columnNumber": 4});
        let frame =
            json!({"callFrameId": "c1", "url": "http://127.0.0.1:8/app.js", "location": location});
        let paused = json!({"reason": "other", "callFrames": [frame]});
        // (answered, then the state held while the pause is announced)
        mock.respond_with("Page.reload", move |_| {
            let held = state.clone().try_lock_owned();
            mock.emit("Debugger.paused", paused.clone(), None);
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                drop(held);
            });
            json!({})
        });
        let started = std::time::Instant::now();
        let error = ReloadTool::handle(call("reload", json!({})), &handler)
            .await
            .unwrap_err()
            .to_string();
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        assert!(error.contains("while running reload"), "{error}");
    }

    /// ISSUE-45: a page that pauses in the debugger while it reloads makes
    /// reload fail at once naming where.
    #[tokio::test]
    async fn a_pause_while_reloading_ends_the_wait() {
        let mock = spawn_recording_mock().await;
        crate::handler::cdp_domains::page::navigate::tests::pause_after(mock, "Page.reload");
        let handler = mock_handler(mock.http_port);
        let started = std::time::Instant::now();
        let error = ReloadTool::handle(call("reload", json!({})), &handler)
            .await
            .unwrap_err()
            .to_string();
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        assert!(error.contains("while running reload"), "{error}");
    }

    /// #295: a reload onto a page that now asks for HTTP authentication
    /// fails naming its challenge, as navigate does: Chrome reloads it
    /// without an error, and the call answered "Page reloaded." with
    /// status 401. A 401 without a challenge stays a page with its status.
    #[tokio::test]
    async fn a_reload_asking_for_authentication_fails_saying_so() {
        use crate::handler::cdp_domains::tests::fire_events_after;
        for challenged in [true, false] {
            // Given a page whose reload is answered 401, with a Basic
            // challenge or none
            let mock = spawn_recording_mock().await;
            let url = "http://127.0.0.1:8/flip";
            committed_url(mock, url);
            mock.respond_with("Page.getFrameTree", move |_| {
                json!({"frameTree": {"frame": {"id": "F1", "loaderId": "L2", "url": url}}})
            });
            let headers = match challenged {
                true => json!({"WWW-Authenticate": "Basic realm=\"flip\""}),
                false => json!({}),
            };
            let request = json!({"requestId": "L2", "loaderId": "L2", "type": "Document", "request": {"url": url, "method": "GET", "headers": {}}});
            let response = json!({"requestId": "L2", "loaderId": "L2", "type": "Document", "response": {"url": url, "status": 401, "statusText": "Unauthorized", "headers": headers}});
            let events = vec![
                ("Network.requestWillBeSent", request),
                ("Network.responseReceived", response),
                ("Page.loadEventFired", json!({"timestamp": 1.0})),
            ];
            fire_events_after(mock, "Page.reload", events);
            let handler = mock_handler(mock.http_port);
            // When reload runs
            let reloaded = ReloadTool::handle(call("reload", json!({})), &handler).await;
            // Then it fails naming the challenge, or answers the 401
            match challenged {
                true => {
                    let expected =
                        crate::handler::navigation::auth_required(Some("Basic realm=\"flip\""));
                    let error = reloaded.unwrap_err().to_string();
                    assert_eq!(error, format!("Navigation failed: {expected} ({url})"));
                }
                false => {
                    let text = reply_text(&reloaded.unwrap());
                    assert!(text.contains("\"status\": 401"), "{text}");
                }
            }
        }
    }

    /// Reloads a tab whose page crashed, or not: whether the tab's session
    /// asked Chrome for it, and whether the one that did was detached then.
    async fn reloaded(crashed: bool) -> (bool, bool) {
        let mock = spawn_recording_mock().await;
        committed_url(mock, "http://127.0.0.1:8/page");
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let id = register_tab_on(&session, mock.http_port).await;
        let tab = crate::util::sync::read(&session.tabs).tabs[&id].tab.clone();
        let loaded = tab.session_id().to_string();
        mock.respond_with("Page.reload", move |_| {
            let load = json!({"timestamp": 1.0});
            mock.emit("Page.loadEventFired", load, Some(&loaded));
            json!({})
        });
        let state = session.dialog_state(Some(id.clone())).unwrap();
        state.lock().await.crashed = crashed;
        let reply = ReloadTool::handle(call("reload", json!({"tab_id": id})), &handler).await;
        assert!(reply_text(&reply.unwrap()).starts_with("Page reloaded."));
        let sent = mock.commands_named("Page.reload");
        assert_eq!(sent.len(), 1);
        let from = sent[0].session_id.clone().unwrap();
        let detached = || {
            let ended = mock.commands_named("Target.detachFromTarget");
            ended.iter().any(|c| c.params["sessionId"] == *from)
        };
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        while crashed && !detached() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        (from == tab.session_id(), detached())
    }

    /// #420: a page that crashed is reloaded from a session of its own,
    /// which ends with the call. The tab's, once it reloaded one, skipped
    /// every pause until the tab's next document: breakpoints and
    /// exceptions no longer paused the page it brought back.
    #[tokio::test]
    async fn a_crashed_page_is_reloaded_from_a_session_of_its_own() {
        // Given a tab whose page runs, When it is reloaded,
        // Then its own session asks for it
        assert_eq!(reloaded(false).await, (true, false));
        // Given one whose page crashed, When it is reloaded,
        // Then another session does, and is over
        assert_eq!(reloaded(true).await, (false, true));
    }

    /// PAG-RL1: reload right after navigate retries the transient
    /// "Not attached to an active page" error, and only that one.
    #[test]
    fn reload_retries_only_the_not_attached_error() {
        // Given the error Chrome returns mid-navigation and an unrelated one
        let transient = r#"Protocol { code: -32000, message: "Not attached to an active page" }"#;
        let other = r#"Protocol { code: -32601, message: "'Page.reload' wasn't found" }"#;
        // When / Then only the first is retried
        assert!(is_transient(transient));
        assert!(!is_transient(other));
    }
}
