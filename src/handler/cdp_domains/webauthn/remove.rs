//! `virtual_authenticator` with action 'remove'.

use super::WebauthnState;
use crate::handler::cdp_domains::cdp_target::CdpTarget;
use rust_mcp_sdk::schema::{CallToolError, CallToolResult};
use serde_json::json;

/// Removes the tab's authenticator `id`, added on its DevTools `session`,
/// then disables the WebAuthn domain `add` enabled for it, so the page's
/// requests are the browser's own again. An id that is not the tab's (of
/// another tab, or of a session that has gone since) is refused, nothing
/// sent. When Chrome no longer had it (`send_cdp_command` removed it), the
/// disable still ends it.
pub(super) async fn remove(
    target: &CdpTarget,
    state: &mut WebauthnState,
    session: &str,
    id: &str,
) -> Result<CallToolResult, CallToolError> {
    let held = state.current(session).map(|added| added.id.clone());
    match held.as_deref() {
        Some(own) if own == id => {}
        Some(own) => {
            return Err(CallToolError::from_message(format!(
                "'{id}' is not this tab's virtual authenticator, which is '{own}'"
            )));
        }
        None => {
            return Err(CallToolError::from_message(format!(
                "'{id}' is not this tab's virtual authenticator: the tab has none (one added before the tab's connection to Chrome changed went with it)"
            )));
        }
    }
    let params = json!({"authenticatorId": id});
    let method = "WebAuthn.removeVirtualAuthenticator";
    // Whether each command was taken: a `CallToolError` is not `Send`
    // across an await.
    let removed = crate::handler::send_or(target, method, params, "")
        .await
        .is_ok();
    state.authenticator = None;
    let disable = crate::handler::send_or(target, "WebAuthn.disable", json!({}), "");
    let disabled = disable.await.is_ok();
    let text = match (removed, disabled) {
        (true, true) => format!("Virtual authenticator '{id}' removed."),
        (false, true) => format!(
            "Virtual authenticator '{id}' removed: Chrome no longer had it (send_cdp_command may have removed it), and WebAuthn is disabled again."
        ),
        (_, false) => {
            return Err(CallToolError::from_message(format!(
                "Chrome could not disable WebAuthn after removing '{id}', so the tab's state is uncertain (its page's requests may wait for an authenticator): use a new tab (open_tab)"
            )));
        }
    };
    Ok(CallToolResult::text_content(vec![text.into()]))
}

#[cfg(test)]
mod tests {
    use super::super::{Added, VirtualAuthenticatorTool};
    use crate::handler::cdp_domains::tests::{
        call, mock_handler, reply_text, spawn_recording_mock,
    };
    use serde_json::{Value, json};

    async fn run(handler: &crate::handler::McpHandler, args: Value) -> Result<String, String> {
        VirtualAuthenticatorTool::handle(call("virtual_authenticator", args), handler)
            .await
            .map(|reply| reply_text(&reply))
            .map_err(|e| e.to_string())
    }

    /// #349: 'remove' removes the tab's authenticator, then disables
    /// WebAuthn; an id of another tab, one of a session that has gone
    /// since, or one removed already is refused, nothing sent; each tab
    /// keeps its own.
    #[tokio::test]
    async fn remove_takes_only_the_tabs_own_authenticator() {
        // Given two tabs, each with an authenticator
        let mock = spawn_recording_mock().await;
        let ids = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        mock.respond_with("WebAuthn.addVirtualAuthenticator", move |_| {
            let n = ids.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            json!({"authenticatorId": format!("auth-{n}")})
        });
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let tab = |id| {
            crate::handler::cdp_domains::tests::register_target_on(&session, mock.http_port, id)
        };
        let (first, second) = (tab("T-page-1").await, tab("T-page-2").await);
        for tab in [&first, &second] {
            run(&handler, json!({"tab_id": tab, "action": "add"}))
                .await
                .unwrap();
        }
        // When the second tab's id is removed on the first, Then it is refused
        let remove = |tab: &str, id: &str| json!({"tab_id": tab, "action": "remove", "authenticator_id": id});
        let error = run(&handler, remove(&first, "auth-2")).await.unwrap_err();
        assert!(error.contains("which is 'auth-1'"), "{error}");
        assert!(
            mock.commands_named("WebAuthn.removeVirtualAuthenticator")
                .is_empty()
        );
        // When the first tab's is removed, Then it goes and WebAuthn is disabled
        let reply = run(&handler, remove(&first, "auth-1")).await.unwrap();
        assert_eq!(reply, "Virtual authenticator 'auth-1' removed.");
        let sent = mock.commands_named("WebAuthn.removeVirtualAuthenticator");
        assert_eq!(sent[0].params["authenticatorId"], "auth-1");
        assert_eq!(mock.commands_named("WebAuthn.disable").len(), 1);
        // And removed again, it is refused: the tab has none
        let error = run(&handler, remove(&first, "auth-1")).await.unwrap_err();
        assert!(error.contains("the tab has none"), "{error}");
        // And the second tab still has its own
        let state = session.webauthn_state(Some(second.clone())).unwrap();
        let own = state.lock().await.authenticator.clone().map(|a| a.id);
        assert_eq!(own.as_deref(), Some("auth-2"));
        // When the second tab's session is not the one it was added on
        state.lock().await.authenticator = Some(Added {
            id: "auth-2".into(),
            session: "a session gone".into(),
        });
        // Then its id is refused, and forgotten
        let error = run(&handler, remove(&second, "auth-2")).await.unwrap_err();
        assert!(error.contains("the tab has none"), "{error}");
        assert!(state.lock().await.authenticator.is_none());
        assert_eq!(
            mock.commands_named("WebAuthn.removeVirtualAuthenticator")
                .len(),
            1
        );
    }
}
