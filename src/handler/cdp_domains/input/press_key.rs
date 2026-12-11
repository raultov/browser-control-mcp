use super::keys::{Key, Modifier, Shortcut};
use crate::handler::McpHandler;
use crate::handler::cdp_domains::cdp_target::CdpTarget;
use crate::handler::interruption::Interruption;
use rust_mcp_sdk::{
    macros,
    schema::{CallToolError, CallToolRequestParams, CallToolResult},
};
use serde_json::Value;

#[macros::mcp_tool(
    name = "press_key",
    description = "Presses one key, with modifiers (Control+a, Shift+Tab), in the element given or the focused one, as a user would: the browser's default action runs (Enter submits, Tab moves the focus). To type text use fill_input."
)]
#[derive(Debug, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema)]
pub struct PressKeyTool {
    /// Default: 'default'.
    pub instance_id: Option<String>,
    /// Default: the active tab.
    pub tab_id: Option<String>,
    /// One character or Enter, Tab, Escape, Backspace, Delete, ArrowLeft, ArrowUp, ArrowRight, ArrowDown, Home, End, PageUp, PageDown, Insert, Space, F1-F12; optionally after modifiers joined with '+' (Control+a, Shift+Tab, ControlOrMeta+c: Meta on macOS, else Control).
    pub key: String,
    /// Keys held while it is pressed.
    pub modifiers: Option<Vec<Modifier>>,
    /// Element to focus first (a ref or CSS). Default: the focused element.
    pub selector: Option<String>,
}

impl PressKeyTool {
    /// The key asked for and the modifiers held (those of `modifiers`, then
    /// those written before the key), or why the key is unknown.
    pub(crate) fn pressed(&self) -> Result<Shortcut, CallToolError> {
        let modifiers = self.modifiers.as_deref().unwrap_or_default();
        super::keys::combination(&self.key, modifiers).map_err(CallToolError::from_message)
    }

    pub async fn handle(
        params: CallToolRequestParams,
        handler: &McpHandler,
    ) -> Result<CallToolResult, CallToolError> {
        let args: PressKeyTool = crate::handler::parse_args(params)?;
        let (key, held) = args.pressed()?;
        let target = crate::handler::resolve_target_at(
            handler,
            args.instance_id.clone(),
            args.tab_id.clone(),
            args.selector.as_deref(),
        )
        .await?;
        let selector = args.selector.as_deref();
        if let Some(selector) = selector {
            let focus = crate::util::js::focus(selector);
            let found = super::focusing_snippet(&target, &focus).await?;
            focused(&found.map_err(|b| nothing_pressed(&b, selector))?, selector)?;
        }
        let pressing = press(&target, &key, &held);
        let interrupted = super::keys::holding(&target, &held, pressing).await?;
        Ok(pressed_reply(selector, &key, &held, interrupted.as_ref()))
    }
}

/// Presses and releases `key` with `held` down; what interrupted it (a
/// dialog or a pause its handlers caused), if anything. A release the press
/// left unsent goes in the background, so the key is not left held.
pub(crate) async fn press(
    target: &CdpTarget,
    key: &Key,
    held: &[Modifier],
) -> Result<Option<Interruption>, CallToolError> {
    let method = "Input.dispatchKeyEvent";
    let [down, up] = key.cdp_events(held);
    let pressed = target.send_interruptible(method, down).await;
    let released = match pressed {
        Ok(Ok(_)) => target.send_interruptible(method, up).await,
        other => {
            let target = target.clone();
            tokio::spawn(async move { target.send_raw_command(method, up).await });
            other
        }
    };
    match released {
        Ok(Ok(_)) => Ok(None),
        Ok(Err(e)) => Err(CallToolError::from_message(crate::handler::cdp_failure(
            "CDP Error",
            &e,
        ))),
        Err(interruption) => Ok(Some(interruption)),
    }
}

/// The error of a key the page blocked before it was pressed, as
/// `selector` took the focus (a dialog a focus handler opened).
pub(crate) fn nothing_pressed(blocked: &Interruption, selector: &str) -> CallToolError {
    CallToolError::from_message(blocked.after(&format!(
        "No key was pressed: the page blocked as '{selector}' took the focus"
    )))
}

/// Whether the focus snippet (`util::js::focus`) focused `selector`.
pub(crate) fn focused(value: &Value, selector: &str) -> Result<(), CallToolError> {
    match value["status"].as_str() {
        Some("focused") => Ok(()),
        Some("unfocusable") => Err(CallToolError::from_message(format!(
            "Element '{selector}' cannot take the focus; no key was pressed."
        ))),
        Some("focus_blocked") => Err(CallToolError::from_message(format!(
            "Element '{selector}' cannot take the focus: {}; no key was pressed.",
            super::FOCUS_BLOCKED
        ))),
        _ => Err(CallToolError::from_message(format!(
            "Element not found for selector: {selector}{}",
            crate::util::js::ref_hint(selector)
        ))),
    }
}

/// The reply once the key was pressed; a dialog or a pause it caused is
/// noted, as for a click.
pub(crate) fn pressed_reply(
    selector: Option<&str>,
    key: &Key,
    held: &[Modifier],
    interrupted: Option<&Interruption>,
) -> CallToolResult {
    let name = if key.key.trim().is_empty() {
        &key.code
    } else {
        &key.key
    };
    let place = selector.map_or_else(|| "the focused element".to_string(), |s| format!("'{s}'"));
    let done = format!("Pressed {}{name} in {place}", super::keys::chord(held));
    let text = interrupted.map_or_else(|| format!("{done}."), |stopped| stopped.after(&done));
    CallToolResult::text_content(vec![text.into()])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A Chrome mock whose focus snippet answers `focus`.
    async fn page(
        focus: &'static str,
    ) -> &'static cdp_browser_lite::test_support::mock_devtools::MockDevTools {
        let mock = crate::handler::cdp_domains::tests::spawn_recording_mock().await;
        mock.respond_with(
            "Runtime.evaluate",
            move |_| json!({"result": {"result": {"type": "object", "value": {"status": focus}}}}),
        );
        mock
    }

    async fn run(
        mock: &cdp_browser_lite::test_support::mock_devtools::MockDevTools,
        args: Value,
    ) -> Result<CallToolResult, CallToolError> {
        let handler = crate::handler::cdp_domains::tests::mock_handler(mock.http_port);
        let params = crate::handler::cdp_domains::tests::call("press_key", args);
        PressKeyTool::handle(params, &handler).await
    }

    /// ISSUE-7 (Chrome): the element is focused, then the key goes down and
    /// up with the modifier bits; the reply names the chord and the place.
    #[tokio::test]
    async fn key_is_pressed_in_the_focused_element() {
        let mock = page("focused").await;
        let args = json!({"key": "Enter", "modifiers": ["Control"], "selector": "#q"});
        let reply = run(mock, args).await.unwrap();
        let text = crate::handler::cdp_domains::tests::reply_text(&reply);
        assert_eq!(text, "Pressed Control+Enter in '#q'.");
        let events = mock.commands_named("Input.dispatchKeyEvent");
        let keys: Vec<String> = events
            .iter()
            .map(|e| {
                format!(
                    "{} {}",
                    e.params["type"].as_str().unwrap(),
                    e.params["key"].as_str().unwrap()
                )
            })
            .collect();
        // The modifier is pressed as a key around the key, as by a user
        assert_eq!(
            keys,
            [
                "rawKeyDown Control",
                "rawKeyDown Enter",
                "keyUp Enter",
                "keyUp Control"
            ]
        );
        assert_eq!(events[1].params["modifiers"], 2);
        assert_eq!(events[1].params["windowsVirtualKeyCode"], 13);
        assert_eq!(events[3].params["modifiers"], 0);
    }

    /// ISSUE-51 (Chrome): `Control+a` in `key` presses a with Control
    /// held, as `modifiers: ["Control"]` does.
    #[tokio::test]
    async fn key_combinations_hold_their_modifiers() {
        let mock = page("focused").await;
        let reply = run(mock, json!({"key": "Control+a"})).await.unwrap();
        let text = crate::handler::cdp_domains::tests::reply_text(&reply);
        assert_eq!(text, "Pressed Control+a in the focused element.");
        let events = mock.commands_named("Input.dispatchKeyEvent");
        let pressed = &events[1].params;
        assert_eq!(
            (pressed["type"].clone(), pressed["key"].clone()),
            (json!("rawKeyDown"), json!("a"))
        );
        assert_eq!(pressed["modifiers"], 2);
    }

    /// ISSUE-7: an unknown key fails before anything reaches the browser;
    /// an element that cannot take the focus gets no key.
    #[tokio::test]
    async fn unknown_keys_and_unfocusable_targets_fail() {
        let mock = page("unfocusable").await;
        let error = run(mock, json!({"key": "Hyper"}))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.starts_with("Unknown key 'Hyper'"), "{error}");
        let error = run(mock, json!({"key": "a", "selector": "#d"}))
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(
            error,
            "Element '#d' cannot take the focus; no key was pressed."
        );
        assert!(mock.commands_named("Input.dispatchKeyEvent").is_empty());
    }
}
