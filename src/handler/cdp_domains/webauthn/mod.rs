//! `virtual_authenticator` (#349): a virtual CTAP2 authenticator on the
//! tab, from Chrome's `WebAuthn` domain, so the page's
//! `navigator.credentials.create()` and `get()` (passkeys, security keys)
//! are answered without a device. The domain is a DevTools session's: the
//! tool enables it for the authenticator it adds and disables it once that
//! is removed, and an authenticator added on a session that has gone since
//! is gone too. One per tab, kept with the tab and forgotten when it
//! closes. WebDriver BiDi has no virtual authenticators (Firefox has them
//! in classic WebDriver only): Firefox lacks the capability.

mod add;
mod remove;

use crate::handler::McpHandler;
use rust_mcp_sdk::{
    macros,
    schema::{CallToolError, CallToolRequestParams, CallToolResult},
};

#[macros::mcp_tool(
    name = "virtual_authenticator",
    description = "Adds a virtual CTAP2 WebAuthn authenticator to the tab, so the page's navigator.credentials.create() and get() (passkeys, security keys) are answered without a device, the user's presence simulated: action 'add' returns its authenticator_id, 'remove' removes it. One per tab; it lasts across the tab's navigations. WebAuthn needs a domain: localhost works, an IP address such as 127.0.0.1 does not. Chrome only (not available on Firefox).",
    destructive_hint = false
)]
#[derive(Debug, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema)]
pub struct VirtualAuthenticatorTool {
    /// Default: 'default'.
    pub instance_id: Option<String>,
    /// Default: the active tab.
    pub tab_id: Option<String>,
    pub action: Action,
    /// 'add': how it is reached. Default: usb.
    pub transport: Option<Transport>,
    /// 'add': it keeps discoverable credentials (passkeys). Default: true.
    pub has_resident_key: Option<bool>,
    /// 'add': it can verify the user (a PIN, a fingerprint). Default: true.
    pub has_user_verification: Option<bool>,
    /// 'add': the verification it does succeeds; false refuses every request it is asked to verify. Default: true.
    pub is_user_verified: Option<bool>,
    /// 'remove': the id 'add' returned.
    pub authenticator_id: Option<String>,
}

/// `action`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema,
)]
pub enum Action {
    /// Add an authenticator to the tab.
    #[serde(rename = "add")]
    Add,
    /// Remove the tab's authenticator.
    #[serde(rename = "remove")]
    Remove,
}

/// `transport`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema,
)]
pub enum Transport {
    /// A security key on USB.
    #[serde(rename = "usb")]
    Usb,
    /// The device's own (platform) authenticator, as Touch ID or Windows Hello.
    #[serde(rename = "internal")]
    Internal,
}

/// The authenticator `virtual_authenticator` added to a tab.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Added {
    /// Chrome's id for it.
    pub(crate) id: String,
    /// The DevTools session it was added on, whose WebAuthn domain holds it
    /// (and the tool enabled): it goes with the session.
    pub(crate) session: String,
}

/// What `virtual_authenticator` keeps of a tab: its authenticator, at most
/// one. Held for a whole call, so calls on a tab run one after another.
#[derive(Debug, Default)]
pub(crate) struct WebauthnState {
    pub(crate) authenticator: Option<Added>,
}

impl WebauthnState {
    /// The authenticator added on `session`: one added on a session that has
    /// gone since went with it, and is forgotten.
    fn current(&mut self, session: &str) -> Option<&Added> {
        if self
            .authenticator
            .as_ref()
            .is_some_and(|a| a.session != session)
        {
            self.authenticator = None;
        }
        self.authenticator.as_ref()
    }
}

impl VirtualAuthenticatorTool {
    /// Arguments that go with the other action are refused before any
    /// browser work.
    fn checked(&self) -> Result<(), String> {
        let add_only = [
            ("transport", self.transport.is_some()),
            ("has_resident_key", self.has_resident_key.is_some()),
            (
                "has_user_verification",
                self.has_user_verification.is_some(),
            ),
            ("is_user_verified", self.is_user_verified.is_some()),
        ];
        let misplaced: Vec<&str> = add_only
            .iter()
            .filter(|(_, given)| *given)
            .map(|(name, _)| *name)
            .collect();
        match self.action {
            Action::Add if self.authenticator_id.is_some() => {
                Err("'authenticator_id' goes with action 'remove'".to_string())
            }
            Action::Remove if self.authenticator_id.is_none() => {
                Err("action 'remove' needs the 'authenticator_id' that 'add' returned".to_string())
            }
            Action::Remove if !misplaced.is_empty() => {
                Err(format!("{} go with action 'add'", misplaced.join(", ")))
            }
            _ => Ok(()),
        }
    }

    pub async fn handle(
        params: CallToolRequestParams,
        handler: &McpHandler,
    ) -> Result<CallToolResult, CallToolError> {
        let args: Self = crate::handler::parse_args(params)?;
        args.checked().map_err(CallToolError::from_message)?;
        let session = handler.session(args.instance_id.clone()).await?;
        let target = session.target(args.tab_id.clone()).await?;
        let state = session.webauthn_state(args.tab_id.clone())?;
        let mut state = state.lock().await;
        let Some(tab_session) = target.page_tab().map(|tab| tab.session_id().to_string()) else {
            return Err(CallToolError::from_message(
                "virtual_authenticator needs a tab: open one with open_tab",
            ));
        };
        match (args.action, args.authenticator_id.as_deref()) {
            (Action::Add, _) => add::add(&target, &mut state, &tab_session, &args).await,
            (Action::Remove, id) => {
                let id = id.unwrap_or_default();
                remove::remove(&target, &mut state, &tab_session, id).await
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tool(args: serde_json::Value) -> VirtualAuthenticatorTool {
        serde_json::from_value(args).unwrap()
    }

    /// #349: the arguments of the other action are refused before anything
    /// is sent.
    #[test]
    fn arguments_go_with_their_action() {
        let ok = [
            json!({"action": "add"}),
            json!({"action": "add", "transport": "internal", "is_user_verified": false}),
            json!({"action": "remove", "authenticator_id": "a1"}),
        ];
        for args in ok {
            assert_eq!(tool(args.clone()).checked(), Ok(()), "{args}");
        }
        let refused = [
            (
                json!({"action": "add", "authenticator_id": "a1"}),
                "goes with action 'remove'",
            ),
            (json!({"action": "remove"}), "needs the 'authenticator_id'"),
            (
                json!({"action": "remove", "authenticator_id": "a1", "transport": "usb"}),
                "transport go with action 'add'",
            ),
        ];
        for (args, wanted) in refused {
            let error = tool(args).checked().unwrap_err();
            assert!(error.contains(wanted), "{error}");
        }
        // And an unknown action or transport is not a schema value
        let unknown = json!({"action": "list"});
        assert!(serde_json::from_value::<VirtualAuthenticatorTool>(unknown).is_err());
    }

    /// #349: an authenticator added on a session that has gone since is
    /// forgotten: Chrome's WebAuthn domain went with the session.
    #[test]
    fn an_authenticator_of_a_session_gone_is_forgotten() {
        let added = Added {
            id: "a1".into(),
            session: "S1".into(),
        };
        let mut state = WebauthnState {
            authenticator: Some(added.clone()),
        };
        assert_eq!(state.current("S1"), Some(&added));
        assert_eq!(state.current("S2"), None);
        assert_eq!(state.authenticator, None);
    }
}
