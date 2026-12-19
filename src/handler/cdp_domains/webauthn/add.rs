//! `virtual_authenticator` with action 'add'.

use super::{Added, Transport, VirtualAuthenticatorTool, WebauthnState};
use crate::handler::cdp_domains::cdp_target::CdpTarget;
use rust_mcp_sdk::schema::{CallToolError, CallToolResult};
use serde_json::{Value, json};

impl VirtualAuthenticatorTool {
    /// What the added authenticator is: the arguments, defaults filled in.
    fn described(&self) -> Value {
        let transport = match self.transport.unwrap_or(Transport::Usb) {
            Transport::Usb => "usb",
            Transport::Internal => "internal",
        };
        json!({
            "protocol": "ctap2",
            "transport": transport,
            "has_resident_key": self.has_resident_key.unwrap_or(true),
            "has_user_verification": self.has_user_verification.unwrap_or(true),
            "is_user_verified": self.is_user_verified.unwrap_or(true),
        })
    }

    /// `WebAuthn.addVirtualAuthenticator`'s parameters: a CTAP2
    /// authenticator whose user's presence is simulated (the page's request
    /// is answered without a touch).
    fn cdp_options(&self) -> Value {
        let it = self.described();
        json!({"options": {
            "protocol": "ctap2",
            "transport": it["transport"],
            "hasResidentKey": it["has_resident_key"],
            "hasUserVerification": it["has_user_verification"],
            "isUserVerified": it["is_user_verified"],
            "automaticPresenceSimulation": true,
        }})
    }
}

/// Adds the tab's authenticator on its DevTools `session`: Chrome's
/// WebAuthn domain enabled for it, then the authenticator added. A tab
/// holds one: a second is refused naming the first. When Chrome refuses
/// it, no id is kept and the domain is disabled again (the tab's requests
/// would wait for an authenticator otherwise); when that fails too, the
/// error says the tab's state is uncertain.
pub(super) async fn add(
    target: &CdpTarget,
    state: &mut WebauthnState,
    session: &str,
    args: &VirtualAuthenticatorTool,
) -> Result<CallToolResult, CallToolError> {
    if let Some(held) = state.current(session) {
        return Err(CallToolError::from_message(format!(
            "The tab has a virtual authenticator already ('{}'), and holds one at most: remove it first",
            held.id
        )));
    }
    let enable = json!({"enableUI": false});
    crate::handler::send_or(
        target,
        "WebAuthn.enable",
        enable,
        "Chrome could not enable WebAuthn",
    )
    .await?;
    let method = "WebAuthn.addVirtualAuthenticator";
    let refused = "Chrome refused the authenticator";
    let id = authenticator_id(
        crate::handler::send_or(target, method, args.cdp_options(), refused).await,
    );
    let id = match id {
        Ok(id) => id,
        Err(refused) => return Err(rolled_back(target, refused).await),
    };
    state.authenticator = Some(Added {
        id: id.clone(),
        session: session.to_string(),
    });
    let mut body = args.described();
    body["authenticator_id"] = json!(id);
    let body = serde_json::to_string_pretty(&body).unwrap_or_default();
    Ok(CallToolResult::text_content(vec![
        format!(
            "Virtual authenticator added: the page's WebAuthn requests are answered by it.\n{body}"
        )
        .into(),
    ]))
}

/// The id of the authenticator `added` added, or why there is none, as
/// text: a `CallToolError` is not `Send` across an await.
fn authenticator_id(
    added: Result<cdp_browser_lite::WsResponse, CallToolError>,
) -> Result<String, String> {
    let reply = added.map_err(|refused| refused.to_string())?;
    let result = reply.result.unwrap_or_default();
    let id = result["authenticatorId"].as_str().map(str::to_string);
    id.ok_or_else(|| "Chrome answered no authenticator id".to_string())
}

/// The error of an add Chrome refused (`refused`), once the domain the call
/// enabled is disabled again.
async fn rolled_back(target: &CdpTarget, refused: String) -> CallToolError {
    let disable = crate::handler::send_or(target, "WebAuthn.disable", json!({}), "");
    let message = match disable.await.is_ok() {
        true => format!("{refused}; nothing was added"),
        false => format!(
            "{refused}; WebAuthn could not be disabled again, so the tab's state is uncertain (its page's requests may wait for an authenticator): use a new tab (open_tab)"
        ),
    };
    CallToolError::from_message(message)
}

#[cfg(test)]
mod tests {
    use super::super::VirtualAuthenticatorTool;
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

    /// #349: 'add' enables WebAuthn, then adds a CTAP2 authenticator whose
    /// presence is simulated, with the options given; its id comes back
    /// and a second one is refused naming it, nothing sent.
    #[tokio::test]
    async fn add_enables_then_adds_one_authenticator() {
        // Given a tab, on a Chrome that answers an id
        let mock = spawn_recording_mock().await;
        mock.respond_with(
            "WebAuthn.addVirtualAuthenticator",
            |_| json!({"authenticatorId": "auth-1"}),
        );
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        crate::handler::cdp_domains::tests::register_tab_on(&session, mock.http_port).await;
        // When an internal authenticator that fails the verification is added
        let args = json!({"action": "add", "transport": "internal", "is_user_verified": false});
        let reply = run(&handler, args).await.unwrap();
        // Then WebAuthn was enabled first, and the options sent
        let methods: Vec<String> = mock
            .commands()
            .into_iter()
            .map(|c| c.method)
            .filter(|m| m.starts_with("WebAuthn."))
            .collect();
        assert_eq!(
            methods,
            ["WebAuthn.enable", "WebAuthn.addVirtualAuthenticator"]
        );
        let sent = &mock.commands_named("WebAuthn.addVirtualAuthenticator")[0].params;
        assert_eq!(
            sent["options"],
            json!({"protocol": "ctap2", "transport": "internal", "hasResidentKey": true,
                "hasUserVerification": true, "isUserVerified": false, "automaticPresenceSimulation": true})
        );
        assert!(
            reply.contains("\"authenticator_id\": \"auth-1\""),
            "{reply}"
        );
        // And a second add is refused naming the first, nothing sent
        let error = run(&handler, json!({"action": "add"})).await.unwrap_err();
        assert!(error.contains("('auth-1')"), "{error}");
        assert_eq!(
            mock.commands_named("WebAuthn.addVirtualAuthenticator")
                .len(),
            1
        );
    }

    /// #349: an add Chrome refuses keeps no id and disables WebAuthn
    /// again; when that fails too, the error says the tab is uncertain.
    #[tokio::test]
    async fn a_refused_add_is_rolled_back() {
        // Given a Chrome that refuses the authenticator
        let mock = spawn_recording_mock().await;
        let refuse = |_: &Value| json!({"error": {"code": -32602, "message": "Invalid options"}});
        mock.respond_with("WebAuthn.addVirtualAuthenticator", refuse);
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        crate::handler::cdp_domains::tests::register_tab_on(&session, mock.http_port).await;
        // When one is added
        let error = run(&handler, json!({"action": "add"})).await.unwrap_err();
        // Then WebAuthn is disabled again and nothing is kept
        assert!(error.ends_with("nothing was added"), "{error}");
        assert_eq!(mock.commands_named("WebAuthn.disable").len(), 1);
        let state = session.webauthn_state(None).unwrap();
        assert!(state.lock().await.authenticator.is_none());
        // And when the disable fails too, the tab is said uncertain
        let fail = |_: &Value| json!({"error": {"code": -32000, "message": "gone"}});
        mock.respond_with("WebAuthn.disable", fail);
        let error = run(&handler, json!({"action": "add"})).await.unwrap_err();
        assert!(error.contains("state is uncertain"), "{error}");
        assert!(error.contains("open_tab"), "{error}");
    }
}
