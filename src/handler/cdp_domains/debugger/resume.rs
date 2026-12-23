use crate::handler::McpHandler;
use crate::handler::cdp_domains::cdp_target::CdpTarget;
use crate::handler::debugging;
use rust_mcp_sdk::{
    macros,
    schema::{CallToolError, CallToolRequestParams, CallToolResult},
};

#[macros::mcp_tool(
    name = "resume",
    description = "Resumes a page paused in the debugger (a breakpoint, a step, an exception or its own debugger statement), and says whether it paused again."
)]
#[derive(Debug, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema)]
pub struct ResumeTool {
    /// Default: 'default'.
    pub instance_id: Option<String>,
    /// Default: the active tab.
    pub tab_id: Option<String>,
}

impl ResumeTool {
    pub async fn handle(
        params: CallToolRequestParams,
        handler: &McpHandler,
    ) -> Result<CallToolResult, CallToolError> {
        let ids: crate::handler::TargetArgs = crate::handler::parse_args(params)?;
        let session = handler.session(ids.instance_id.clone()).await?;
        let debugger_state = session.debugger_state(ids.tab_id.clone())?;
        let pause_script = {
            let mut state = debugger_state.lock().await;
            state.stepping = false;
            state.pause_on_load_script.take()
        };
        let target = session.target(ids.tab_id.clone()).await?;
        let (paused, recorded, mut events) =
            super::frames::paused_with_events(&target, &debugger_state).await;
        // Before resuming: a page `debugger;` right after must not stop it.
        super::sync_pauses(&target, &debugger_state).await;
        let params = serde_json::json!({});
        let failure = "Failed to resume execution";
        // As text: the error type is not `Send` across the awaits below.
        let resumed = crate::handler::send_or(&paused, "Debugger.resume", params, failure)
            .await
            .map_err(|e| e.to_string());
        if let Err(e) = resumed {
            return refused(e, pause_script, &target, &debugger_state).await;
        }
        remove_pause_script(&target, pause_script).await;
        let watch = (debugging::RESUME_WAIT, recorded);
        let location = super::wait_for_pause(&mut events, watch, &debugger_state).await;
        Ok(debugging::resumed(location.as_ref()))
    }
}

/// `resume`'s answer before pause_on_load's pause came (ISSUE-84).
const NOT_PAUSED_YET: &str = "Not paused yet: the page reloaded by pause_on_load has not reached its pause (it comes when the new document starts running; call_stack shows it). Nothing was resumed; resume again once it paused.";

/// `resume`'s answer when Chrome refused `Debugger.resume` with `error`.
async fn refused(
    error: String,
    pause_script: Option<String>,
    target: &CdpTarget,
    state: &std::sync::Arc<tokio::sync::Mutex<crate::handler::DebuggerState>>,
) -> Result<CallToolResult, CallToolError> {
    match pause_script {
        // Nothing paused, nothing pending: the same answer as Firefox, and
        // a kept pause Chrome no longer has is forgotten (ISSUE-83).
        None if super::forget_refused_pause(&error, state).await => {
            Ok(debugging::nothing_to_resume())
        }
        None => Err(CallToolError::from_message(error)),
        // Not paused yet (the reload has not reached it): the script stays
        // pending, so the pause still comes and the next resume removes it.
        Some(script) if error.contains(super::NOT_PAUSED_REFUSAL) => {
            state.lock().await.pause_on_load_script = Some(script);
            super::sync_pauses(target, state).await;
            Err(CallToolError::from_message(NOT_PAUSED_YET))
        }
        Some(script) => {
            state.lock().await.pause_on_load_script = Some(script);
            super::sync_pauses(target, state).await;
            Err(CallToolError::from_message(error))
        }
    }
}

/// Removes the `debugger;` script `pause_on_load` installed, if any, once
/// its pause ended (a resume, or a step nothing stopped): later
/// navigations must not pause again.
pub(super) async fn remove_pause_script(target: &CdpTarget, script: Option<String>) {
    if let Some(identifier) = script {
        let params = serde_json::json!({ "identifier": identifier });
        let _ = target
            .send_raw_command("Page.removeScriptToEvaluateOnNewDocument", params)
            .await;
    }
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
    async fn test_resume_params_deserialization() {
        // Valid params should deserialize without error
        let params: Result<CallToolRequestParams, _> = serde_json::from_value(json!({
            "name": "resume",
            "arguments": {}
        }));
        assert!(params.is_ok());
    }

    #[tokio::test]
    async fn test_resume_tool_deserialization() {
        // ResumeTool has no fields, so empty object should work
        let tool: Result<ResumeTool, _> = serde_json::from_value(json!({}));
        assert!(tool.is_ok());
    }

    #[tokio::test]
    async fn test_resume_handle() {
        let port = spawn_mock_chrome_server().await;

        let mut handler = McpHandler::new_test();
        Arc::get_mut(&mut handler.default_session)
            .unwrap()
            .chrome_manager = Arc::new(Mutex::new(MockChromeManager::new(port)));

        let params: CallToolRequestParams = serde_json::from_value(json!({
            "name": "resume",
            "arguments": {}
        }))
        .unwrap();

        let result = ResumeTool::handle(params, &handler).await;
        assert!(result.is_ok(), "Handle should succeed: {:?}", result.err());

        let call_result = result.unwrap();
        assert!(!call_result.content.is_empty());
        let content_str = format!("{:?}", call_result.content);
        assert!(
            content_str.contains("Debugger execution resumed"),
            "Content didn't match: {}",
            content_str
        );
    }

    /// FIX-03: pause_on_load pauses once: resume forgets its script.
    #[tokio::test]
    async fn pause_on_load_script_is_removed() {
        // Given a pause_on_load script recorded for the session page
        let port = spawn_mock_chrome_server().await;
        let mut handler = McpHandler::new_test();
        Arc::get_mut(&mut handler.default_session)
            .unwrap()
            .chrome_manager = Arc::new(Mutex::new(MockChromeManager::new(port)));
        let session = handler.session(None).await.unwrap();
        session.debugger_state.lock().await.pause_on_load_script = Some("1".into());
        // When the agent resumes
        let params: CallToolRequestParams =
            serde_json::from_value(json!({"name": "resume", "arguments": {}})).unwrap();
        ResumeTool::handle(params, &handler).await.unwrap();
        // Then the script is forgotten (its removal was sent), so later navigations do not pause
        assert!(
            session
                .debugger_state
                .lock()
                .await
                .pause_on_load_script
                .is_none()
        );
    }

    /// ISSUE-66 (Chrome): resume on a page that is not paused answers, as
    /// on Firefox, that there was nothing to resume (`paused: false`), not
    /// Chrome's raw refusal.
    #[tokio::test]
    async fn resume_when_not_paused_says_so() {
        use crate::handler::cdp_domains::tests::{
            call, mock_handler, reply_text, spawn_recording_mock,
        };
        // Given a Chrome that refuses to resume (nothing is paused)
        let mock = spawn_recording_mock().await;
        mock.respond_with("Debugger.resume", |_| {
            json!({"error": {"code": -32000, "message": "Can only perform operation while paused."}})
        });
        let handler = mock_handler(mock.http_port);
        // When the agent resumes
        let reply = ResumeTool::handle(call("resume", json!({})), &handler)
            .await
            .unwrap();
        // Then it succeeds saying nothing was paused
        let text = reply_text(&reply);
        assert!(text.starts_with(debugging::NOTHING_TO_RESUME), "{text}");
        assert!(text.contains("\"paused\": false"), "{text}");
    }

    /// AUD-DB-05: a resume Chrome refuses (nothing paused yet) keeps the
    /// pause_on_load script, so the next resume still removes it (it was
    /// forgotten while still injected).
    #[tokio::test]
    async fn refused_resume_keeps_the_pause_on_load_script() {
        use crate::handler::cdp_domains::tests::{call, mock_handler, spawn_recording_mock};
        let mock = spawn_recording_mock().await;
        mock.respond_with("Debugger.resume", |_| {
            json!({"error": {"code": -32000, "message": "Can only perform operation while paused."}})
        });
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        session.debugger_state.lock().await.pause_on_load_script = Some("1".into());
        let error = ResumeTool::handle(call("resume", json!({})), &handler)
            .await
            .unwrap_err()
            .to_string();
        // ISSUE-84: it says the pause has not come yet, not Chrome's error
        assert!(error.starts_with("Not paused yet"), "{error}");
        assert!(!error.contains("Can only perform"), "{error}");
        let script = session
            .debugger_state
            .lock()
            .await
            .pause_on_load_script
            .clone();
        assert_eq!(script.as_deref(), Some("1"));
        assert!(
            mock.commands_named("Page.removeScriptToEvaluateOnNewDocument")
                .is_empty()
        );
    }
}
