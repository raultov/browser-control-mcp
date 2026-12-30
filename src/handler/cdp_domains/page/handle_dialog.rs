use super::navigate::stay_local;
use crate::handler::McpHandler;
use crate::handler::cdp_domains::cdp_target::CdpTarget;
use crate::handler::dialogs::{self, NO_DIALOG};
use crate::handler::settle::Page;
use rust_mcp_sdk::{
    macros,
    schema::{CallToolError, CallToolRequestParams, CallToolResult},
};
use serde_json::json;

#[macros::mcp_tool(
    name = "handle_dialog",
    description = "Accepts or dismisses the JavaScript dialog (alert, confirm, prompt, beforeunload) open on the tab. While one is open, tools that run page code fail naming it."
)]
#[derive(Debug, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema)]
pub struct HandleDialogTool {
    /// Default: 'default'.
    pub instance_id: Option<String>,
    /// Default: the active tab.
    pub tab_id: Option<String>,
    /// true = OK / Leave, false = Cancel / Stay.
    pub accept: bool,
    /// Answer to a prompt when accepting it. Default: its default answer.
    pub prompt_text: Option<String>,
}

impl HandleDialogTool {
    pub async fn handle(
        params: CallToolRequestParams,
        handler: &McpHandler,
    ) -> Result<CallToolResult, CallToolError> {
        let args: HandleDialogTool = crate::handler::parse_args(params)?;
        let session = handler.session(args.instance_id.clone()).await?;
        let target = session.target_ignoring_dialogs(args.tab_id.clone()).await?;
        let state = session.dialog_state(args.tab_id.clone())?;
        // Now: another call may make another tab the active one meanwhile.
        let tab_id = session.tab_id_of(args.tab_id.as_deref());
        // Read first: closing it makes Chrome announce it closed.
        let asked = dialogs::Asked::read(&state).await;
        let dialog = asked.dialog.clone();
        let mut params = json!({"accept": args.accept});
        let answer =
            dialogs::prompt_answer(args.accept, args.prompt_text.as_deref(), dialog.as_ref());
        if let Some(text) = answer {
            params["promptText"] = json!(text);
        }
        // Subscribed first: the navigation can commit before the reply.
        let events = target.on_domain("Page");
        let reply = target
            .send_raw_command("Page.handleJavaScriptDialog", params)
            .await;
        asked.forget(&state).await;
        if let Err(e) = reply {
            return Err(refused(&e));
        }
        let left = match dialogs::leaving(args.accept, dialog.as_ref()) {
            true => {
                let left = left(&target, events, handler.flags.local).await?;
                session.followed(tab_id.as_deref()).begin().await;
                Some(left)
            }
            false => None,
        };
        let next = dialogs::opened_next(&state, Page::Chrome(target).answers()).await;
        let named = (dialog.as_ref(), next.as_ref());
        Ok(match left {
            Some((reached, wait)) => dialogs::handled_leaving(named, reached.as_deref(), wait),
            None => dialogs::handled(args.accept, named),
        })
    }
}

/// Where the page an accepted `beforeunload` let go ended, and the wait
/// for it. Chrome answers before the navigation commits (`events`); a
/// navigation started meanwhile would meet the dialog again (ISSUE-76).
/// With `local` it fails where the call the dialog held (`navigate`,
/// `reload`) would have: that one ended without checking (#360).
async fn left(
    target: &CdpTarget,
    events: impl tokio_stream::Stream<Item = cdp_browser_lite::CdpResult<cdp_browser_lite::WsResponse>>
    + Unpin,
    local: bool,
) -> Result<(Option<String>, std::time::Duration), CallToolError> {
    let wait = dialogs::leave_wait(local);
    let reached = dialogs::left_to(events, main_frame_url, wait).await;
    stay_local(target, local, reached.as_deref().unwrap_or_default()).await?;
    Ok((reached, wait))
}

/// Why Chrome refused `Page.handleJavaScriptDialog`.
fn refused(error: &cdp_browser_lite::CdpError) -> CallToolError {
    match error {
        cdp_browser_lite::CdpError::ProtocolError { message, .. }
            if message.contains("No dialog is showing") =>
        {
            CallToolError::from_message(NO_DIALOG)
        }
        e => CallToolError::from_message(crate::handler::cdp_failure(
            "Failed to close the dialog",
            e,
        )),
    }
}

/// The URL a main-frame `Page.frameNavigated` (no parent) commits to.
fn main_frame_url(
    event: cdp_browser_lite::CdpResult<cdp_browser_lite::WsResponse>,
) -> Option<String> {
    let event = event.ok()?;
    let params = event.params?;
    let main = params["frame"].get("parentId").is_none();
    (event.method.as_deref() == Some("Page.frameNavigated") && main)
        .then(|| params["frame"]["url"].as_str().map(str::to_string))
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::cdp_domains::runtime::evaluate_js::EvaluateJsTool;
    use crate::handler::cdp_domains::tests::{
        call, mock_handler, reply_text, spawn_recording_mock,
    };

    /// ISSUE-80 (Chrome): accepting a `prompt` without `prompt_text` answers
    /// its default, as a user pressing OK does (it answered `""`); a given
    /// text still wins.
    #[tokio::test]
    async fn accepted_prompts_answer_their_default() {
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        session.target(None).await.unwrap();
        let prompt = json!({"type": "prompt", "message": "Name?", "defaultPrompt": "default-name"});
        for (args, answered) in [
            (json!({"accept": true}), "default-name"),
            (json!({"accept": true, "prompt_text": "mine"}), "mine"),
        ] {
            session.dialog_state.lock().await.open =
                Some(dialogs::OpenDialog::from_chrome(&prompt));
            HandleDialogTool::handle(call("handle_dialog", args), &handler)
                .await
                .unwrap();
            let sent = mock.commands_named("Page.handleJavaScriptDialog");
            assert_eq!(sent.last().unwrap().params["promptText"], answered);
        }
    }

    /// ISSUE-76 (Chrome): accepting a `beforeunload` returns once the main
    /// frame committed the navigation it allowed (a navigation right after
    /// met the dialog again), naming the URL; an iframe's commit does not
    /// count.
    #[tokio::test]
    async fn accepted_beforeunload_waits_for_the_main_frame() {
        use crate::handler::cdp_domains::tests::fire_events_after;
        // Given a page asking before it unloads, whose navigation commits
        // (after an iframe's) once the dialog is answered
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        session.target(None).await.unwrap();
        let leave = json!({"type": "beforeunload", "message": ""});
        session.dialog_state.lock().await.open = Some(dialogs::OpenDialog::from_chrome(&leave));
        fire_events_after(
            mock,
            "Page.handleJavaScriptDialog",
            vec![
                (
                    "Page.frameNavigated",
                    json!({"frame": {"id": "C", "parentId": "F", "url": "http://a/ad"}}),
                ),
                (
                    "Page.frameNavigated",
                    json!({"frame": {"id": "F", "url": "http://a/next"}}),
                ),
            ],
        );
        // When it is accepted
        let reply =
            HandleDialogTool::handle(call("handle_dialog", json!({"accept": true})), &handler)
                .await
                .unwrap();
        // Then the reply names the page's new URL
        let text = reply_text(&reply);
        assert!(
            text.ends_with("The tab navigated to http://a/next."),
            "{text}"
        );
    }

    /// #360 (Chrome): with --local, accepting the `beforeunload` that held a
    /// navigation fails when the tab ends on an address that is not local
    /// (a redirect's target), as `navigate` does, and the tab is sent back
    /// to about:blank; one that ends on a local address succeeds.
    #[tokio::test]
    async fn local_mode_refuses_an_accept_that_ends_remote() {
        use crate::handler::cdp_domains::tests::fire_events_after;
        for (landed, remote) in [
            ("http://127.0.0.2:8/r.html", true),
            ("http://127.0.0.1:8/next.html", false),
        ] {
            // Given a --local Chrome whose page asks before it unloads
            let mock = spawn_recording_mock().await;
            mock.respond_with("Page.navigate", |_| json!({"frameId": "F"}));
            let mut handler = mock_handler(mock.http_port);
            handler.flags.local = true;
            let session = handler.session(None).await.unwrap();
            session.target(None).await.unwrap();
            let leave = json!({"type": "beforeunload", "message": ""});
            session.dialog_state.lock().await.open = Some(dialogs::OpenDialog::from_chrome(&leave));
            let committed = json!({"frame": {"id": "F", "url": landed}});
            let committed = vec![("Page.frameNavigated", committed)];
            fire_events_after(mock, "Page.handleJavaScriptDialog", committed);
            // When it is accepted
            let accept = call("handle_dialog", json!({"accept": true}));
            let reply = HandleDialogTool::handle(accept, &handler).await;
            // Then a remote end is the --local error, the tab on about:blank
            let sent = mock.commands_named("Page.navigate");
            let blanked = sent.iter().any(|c| c.params["url"] == "about:blank");
            assert_eq!(blanked, remote, "{landed}");
            match reply {
                Ok(reply) => assert!(!remote, "{}", reply_text(&reply)),
                Err(error) => {
                    let error = error.to_string();
                    assert!(remote && error.contains("--local"), "{error}");
                    assert!(error.ends_with("(http://127.0.0.2:8)"), "{error}");
                }
            }
        }
    }

    /// AUD-EV-05: while a dialog is open, page tools fail at once naming it
    /// (nothing is sent); handle_dialog closes it and they work again.
    #[tokio::test]
    async fn open_dialog_blocks_tools_until_handled() {
        // Given a page that opened a prompt
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        session.target(None).await.unwrap();
        let prompt = json!({"type": "prompt", "message": "Name?", "defaultPrompt": "Ann"});
        mock.emit("Page.javascriptDialogOpening", prompt, None);
        for _ in 0..100 {
            if session.dialog_state.lock().await.open.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        // When evaluate_js runs
        let evaluate = || call("evaluate_js", json!({"expression": "1"}));
        let before = mock.commands_named("Runtime.evaluate").len();
        let error = EvaluateJsTool::handle(evaluate(), &handler)
            .await
            .unwrap_err()
            .to_string();
        // Then it names the dialog and sent nothing
        assert!(
            error.starts_with("A JavaScript prompt dialog is open on this tab (\"Name?\")"),
            "{error}"
        );
        assert_eq!(mock.commands_named("Runtime.evaluate").len(), before);
        // And handle_dialog accepts it with the answer
        let args = json!({"accept": true, "prompt_text": "Bob"});
        let reply = HandleDialogTool::handle(call("handle_dialog", args), &handler)
            .await
            .unwrap();
        let text = reply_text(&reply);
        assert!(text.starts_with("Dialog accepted."), "{text}");
        assert!(text.contains("\"default_prompt\": \"Ann\""), "{text}");
        let sent = &mock.commands_named("Page.handleJavaScriptDialog")[0].params;
        assert_eq!(sent, &json!({"accept": true, "promptText": "Bob"}));
        // And the page tools work again
        EvaluateJsTool::handle(evaluate(), &handler).await.unwrap();
    }

    /// AUD-EV-05: with no dialog open, Chrome's refusal is a clear error.
    #[tokio::test]
    async fn no_open_dialog_is_an_error() {
        let mock = spawn_recording_mock().await;
        mock.respond_with(
            "Page.handleJavaScriptDialog",
            |_| json!({"error": {"code": -32000, "message": "No dialog is showing"}}),
        );
        let handler = mock_handler(mock.http_port);
        let args = json!({"accept": false});
        let error = HandleDialogTool::handle(call("handle_dialog", args), &handler)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), NO_DIALOG);
    }
}
