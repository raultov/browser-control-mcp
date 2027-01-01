use super::click_element::{checked_point, move_mouse};
use super::gesture;
use super::point::{Aim, in_viewport};
use crate::handler::McpHandler;
use crate::handler::interruption::Interruption;
use rust_mcp_sdk::{
    macros,
    schema::{CallToolError, CallToolRequestParams, CallToolResult},
};

#[macros::mcp_tool(
    name = "hover",
    description = "Moves the mouse over an element so hover menus, tooltips and :hover styles appear.",
    destructive_hint = false
)]
#[derive(Debug, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema)]
pub struct HoverTool {
    /// Default: 'default'.
    pub instance_id: Option<String>,
    /// Default: the active tab.
    pub tab_id: Option<String>,
    /// A snapshot ref (e12) or a CSS selector.
    pub selector: Option<String>,
    /// With y instead of selector: a viewport point in CSS pixels.
    pub x: Option<i32>,
    /// With x.
    pub y: Option<i32>,
    /// As click_element's.
    pub report_changes: Option<bool>,
}

impl HoverTool {
    /// What the mouse goes to: an element, or a viewport point (#284).
    pub(crate) fn aim(&self) -> Result<Aim<'_>, CallToolError> {
        Aim::of(self.selector.as_deref(), (self.x, self.y), "hovered")
    }

    pub async fn handle(
        params: CallToolRequestParams,
        handler: &McpHandler,
    ) -> Result<CallToolResult, CallToolError> {
        let args: Self = crate::handler::parse_args(params)?;
        let aim = args.aim()?;
        let (instance_id, tab_id) = (args.instance_id.clone(), args.tab_id.clone());
        let target =
            crate::handler::resolve_target_at(handler, instance_id, tab_id, aim.selector()).await?;
        match aim {
            Aim::Element(selector) => {
                let reached = checked_point(&target, selector, "hovered").await?;
                let (point, blocked) = reached.hovered(selector)?;
                let blocked = match blocked {
                    Some(blocked) => Some(blocked),
                    None => move_mouse(&target, point).await?,
                };
                Ok(hovered_reply(selector, point, blocked.as_ref()))
            }
            Aim::Point(point) => {
                let size = super::point::drawn_viewport_size(&target).await?;
                let point = in_viewport(point, &size, "hovered")?;
                let blocked = move_mouse(&target, point).await?;
                let blocked = gesture::unless_missed(blocked, "Nothing was hovered")?;
                Ok(super::point::hovered_reply(point, blocked.as_ref()))
            }
        }
    }
}

/// The reply once the mouse is over the element; what blocked the page as
/// it arrived (a dialog a hover handler opened) is noted, as for a click:
/// the hover happened.
pub(crate) fn hovered_reply(
    selector: &str,
    (x, y): (f64, f64),
    blocked: Option<&Interruption>,
) -> CallToolResult {
    let done = format!("Hovering over '{selector}' at ({x}, {y})");
    let text = blocked.map_or_else(|| format!("{done}."), |stopped| stopped.after(&done));
    CallToolResult::text_content(vec![text.into()])
}

#[cfg(test)]
mod tests {
    /// ISSUE-37: hovering a disabled control is fine (tooltips explain why
    /// it is disabled): it is not refused nor waited for.
    #[tokio::test]
    async fn disabled_controls_can_be_hovered() {
        let mock = crate::handler::cdp_domains::tests::spawn_recording_mock().await;
        mock.respond_with("Runtime.evaluate", |_| {
            let value = serde_json::json!({"status": "ok", "x": 3, "y": 4, "disabled": true});
            serde_json::json!({"result": {"result": {"type": "object", "value": value}}})
        });
        let handler = crate::handler::cdp_domains::tests::mock_handler(mock.http_port);
        let params = crate::handler::cdp_domains::tests::call(
            "hover",
            serde_json::json!({"selector": "#d"}),
        );
        let started = std::time::Instant::now();
        super::HoverTool::handle(params, &handler).await.unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
        // (checked once, then once more with the mouse on it: #255)
        assert_eq!(mock.commands_named("Runtime.evaluate").len(), 2);
    }

    use super::*;
    use serde_json::{Value, json};

    /// #284 (Chrome): with x and y the mouse moves to that viewport point,
    /// without the element's checks; one outside the viewport is refused
    /// without a move.
    #[tokio::test]
    async fn a_viewport_point_is_hovered() {
        use crate::handler::cdp_domains::tests::{
            call, mock_handler, reply_text, spawn_recording_mock,
        };
        // Given an 800 x 600 viewport
        let mock = spawn_recording_mock().await;
        let size = json!({"result": {"result": {"type": "object", "value": {"width": 800, "height": 600}}}});
        mock.respond_with("Runtime.evaluate", move |_| size.clone());
        let handler = mock_handler(mock.http_port);
        let hovered = |args: Value| HoverTool::handle(call("hover", args), &handler);
        // When a point in it is hovered
        let reply = hovered(json!({"x": 7, "y": 9})).await.unwrap();
        // Then the mouse moved there, and only there
        let text = reply_text(&reply);
        assert!(
            text.starts_with("Moved the mouse to the viewport point (7, 9)."),
            "{text}"
        );
        let moves = mock.commands_named("Input.dispatchMouseEvent");
        assert_eq!(moves.len(), 1);
        assert_eq!(
            (
                moves[0].params["type"].clone(),
                moves[0].params["x"].clone()
            ),
            (json!("mouseMoved"), json!(7.0))
        );
        // And a point outside the viewport moves nothing
        assert!(hovered(json!({"x": 7, "y": 600})).await.is_err());
        assert_eq!(mock.commands_named("Input.dispatchMouseEvent").len(), 1);
    }

    /// ISSUE-7 (Chrome): the mouse moves to the point the click snippet
    /// checked; a covered element gets no move.
    #[tokio::test]
    async fn hover_moves_to_the_checked_point() {
        let mock = crate::handler::cdp_domains::tests::spawn_recording_mock().await;
        mock.respond_with("Runtime.evaluate", |params| {
            let covered = params["expression"]
                .as_str()
                .unwrap_or_default()
                .contains("#c");
            let value = if covered {
                json!({"status": "covered", "by": "div", "x": 1, "y": 2})
            } else {
                json!({"status": "ok", "x": 30, "y": 40})
            };
            json!({"result": {"result": {"type": "object", "value": value}}})
        });
        let handler = crate::handler::cdp_domains::tests::mock_handler(mock.http_port);
        let call = |selector| {
            crate::handler::cdp_domains::tests::call("hover", json!({"selector": selector}))
        };
        let reply = HoverTool::handle(call("#menu"), &handler).await.unwrap();
        let text = crate::handler::cdp_domains::tests::reply_text(&reply);
        assert_eq!(text, "Hovering over '#menu' at (30, 40).");
        let moved = &mock.commands_named("Input.dispatchMouseEvent")[0].params;
        assert_eq!(
            (moved["type"].clone(), moved["x"].clone()),
            (json!("mouseMoved"), json!(30.0))
        );
        let error = HoverTool::handle(call("#c"), &handler)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("nothing was hovered"), "{error}");
        // The covered element only got the reveal move (ISSUE-26), and failed
        // (#menu got two: the check's with the mouse on it, #255, and the hover)
        assert_eq!(mock.commands_named("Input.dispatchMouseEvent").len(), 3);
    }
}
