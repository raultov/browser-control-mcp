use super::gesture;
use super::keys::{Modifier, MouseButton};
use super::point::Aim;
use crate::handler::McpHandler;
use crate::handler::cdp_domains::cdp_target::CdpTarget;
use crate::handler::interruption::Interruption;
use rust_mcp_sdk::{
    macros,
    schema::{CallToolError, CallToolRequestParams, CallToolResult},
};
use serde_json::{Value, json};

#[macros::mcp_tool(
    name = "click_element",
    description = "Clicks an element with real mouse input after scrolling it into view; fails without clicking when it is hidden, covered (naming the overlay) or disabled. A dialog or breakpoint the click opens is noted in the reply, not an error: continue with handle_dialog or resume."
)]
#[derive(Debug, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema)]
pub struct ClickElementTool {
    /// Default: 'default'.
    pub instance_id: Option<String>,
    /// Default: the active tab.
    pub tab_id: Option<String>,
    /// A snapshot ref (e12) or a CSS selector.
    pub selector: Option<String>,
    /// With y instead of selector: a viewport point in CSS pixels (a canvas spot), unchecked.
    pub x: Option<i32>,
    /// With x.
    pub y: Option<i32>,
    /// 'right': context menu. Default: 'left'.
    pub button: Option<MouseButton>,
    /// 1, 2 (double click) or 3. Default: 1.
    pub click_count: Option<u8>,
    /// Keys held during the click.
    pub modifiers: Option<Vec<Modifier>>,
    /// Also list the snapshot lines that changed.
    pub report_changes: Option<bool>,
}

/// How a click is made: button, clicks in a row, held modifiers.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ClickOptions {
    pub(crate) button: MouseButton,
    pub(crate) count: u8,
    pub(crate) modifiers: Vec<Modifier>,
}

impl Default for ClickOptions {
    /// One left click.
    fn default() -> Self {
        Self {
            button: MouseButton::Left,
            count: 1,
            modifiers: Vec::new(),
        }
    }
}

impl ClickOptions {
    /// ` (right button, 2 clicks, Control+)`-like words for a reply; empty
    /// for one plain left click.
    pub(crate) fn described(&self) -> String {
        let mut parts = Vec::new();
        if self.button != MouseButton::Left {
            parts.push(format!("{} button", self.button.cdp()));
        }
        if self.count > 1 {
            parts.push(format!("{} clicks", self.count));
        }
        if !self.modifiers.is_empty() {
            let chord = super::keys::chord(&self.modifiers);
            parts.push(format!("with {}", chord.trim_end_matches('+')));
        }
        if parts.is_empty() {
            return String::new();
        }
        format!(" ({})", parts.join(", "))
    }
}

/// Why `--local` refuses the side buttons (#297).
const SIDE_BUTTON_LOCAL: &str = "The back and forward mouse buttons are refused with --local: on Chrome their click moves the tab in its history, to a page --local does not check. To move in the history, use navigate with history 'back' or 'forward', which checks where it lands.";

impl ClickElementTool {
    /// The click asked for, or why it makes no sense: a side button
    /// clicks once, and not with `local` (`--local`, see
    /// [`SIDE_BUTTON_LOCAL`]). Read before any input.
    pub(crate) fn options(&self, local: bool) -> Result<ClickOptions, CallToolError> {
        let count = self.click_count.unwrap_or(1);
        if !(1..=3).contains(&count) {
            return Err(CallToolError::from_message(format!(
                "click_count must be 1, 2 or 3, got {count}"
            )));
        }
        let button = self.button.unwrap_or_default();
        if button.moves_history() && count > 1 {
            return Err(CallToolError::from_message(format!(
                "click_count must be 1 with the back and forward buttons, got {count}"
            )));
        }
        if button.moves_history() && local {
            return Err(CallToolError::from_message(SIDE_BUTTON_LOCAL));
        }
        Ok(ClickOptions {
            button,
            count,
            modifiers: self.modifiers.clone().unwrap_or_default(),
        })
    }

    /// What the click is aimed at: an element, or a viewport point (#284).
    pub(crate) fn aim(&self) -> Result<Aim<'_>, CallToolError> {
        Aim::of(self.selector.as_deref(), (self.x, self.y), "clicked")
    }

    pub async fn handle(
        params: CallToolRequestParams,
        handler: &McpHandler,
    ) -> Result<CallToolResult, CallToolError> {
        let args: Self = crate::handler::parse_args(params)?;
        let options = args.options(handler.flags.local)?;
        let aim = args.aim()?;
        let (instance_id, tab_id) = (args.instance_id.clone(), args.tab_id.clone());
        let target =
            crate::handler::resolve_target_at(handler, instance_id, tab_id, aim.selector()).await?;
        match aim {
            Aim::Element(selector) => click(&target, selector, &options).await,
            Aim::Point(point) => click_at(&target, point, &options).await,
        }
    }
}

/// Clicks the viewport point `point` on Chrome (#284): once it is checked
/// to be in the viewport (read once the page drew, see
/// [`super::point::once_drawn`]), the mouse moves there, then
/// presses and releases with the modifiers held, as for an element.
async fn click_at(
    target: &CdpTarget,
    point: (f64, f64),
    options: &ClickOptions,
) -> Result<CallToolResult, CallToolError> {
    let size = super::point::drawn_viewport_size(target).await?;
    let point = super::point::in_viewport(point, &size, "clicked")?;
    if let Some(blocked) = move_mouse(target, point).await? {
        return Err(blocked_reaching(
            &blocked,
            "the viewport point",
            point,
            "clicked",
        ));
    }
    let interrupted = pressed_at(target, point, options).await?;
    Ok(super::point::clicked_reply(
        point,
        options,
        interrupted.as_ref(),
    ))
}

/// Moves the mouse to the viewport point `(x, y)` on Chrome; what blocked
/// the page as it arrived (a dialog a hover handler opened), if anything.
pub(crate) async fn move_mouse(
    target: &CdpTarget,
    (x, y): (f64, f64),
) -> Result<Option<Interruption>, CallToolError> {
    let moved = json!({"type": "mouseMoved", "x": x, "y": y, "button": "none"});
    gesture::run_on(target).await;
    let method = "Input.dispatchMouseEvent";
    let moving = crate::handler::send_unless_blocked(target, method, moved);
    Ok(moving.await?.err())
}

/// Clicks the element `selector` names on Chrome (`click_element`, and the
/// checkboxes of `fill_form`).
pub(crate) async fn click(
    target: &CdpTarget,
    selector: &str,
    options: &ClickOptions,
) -> Result<CallToolResult, CallToolError> {
    let (point, interrupted) = clicked(target, selector, options).await?;
    Ok(clicked_reply(
        selector,
        point,
        options,
        interrupted.as_ref(),
    ))
}

/// Clicks the element `selector` names on Chrome: where, and what blocked
/// the page after the click (a dialog its handlers opened), if anything.
pub(crate) async fn clicked(
    target: &CdpTarget,
    selector: &str,
    options: &ClickOptions,
) -> Result<Acted, CallToolError> {
    let reached = checked_point(target, selector, "clicked").await?;
    let point = reached.point(selector, "clicked")?;
    let interrupted = pressed_at(target, point, options).await?;
    Ok((point, interrupted))
}

/// Clicks at `point`, where the mouse is: what blocked the page after the click
/// (a dialog or a pause its handlers caused), if anything. Fails when the page had
/// paused before it.
async fn pressed_at(
    target: &CdpTarget,
    point: (f64, f64),
    options: &ClickOptions,
) -> Result<Option<Interruption>, CallToolError> {
    let clicking = press_and_release(target, point, options);
    let interrupted = super::keys::holding(target, &options.modifiers, clicking).await?;
    gesture::unless_missed(interrupted, "Nothing was clicked")
}

/// Presses and releases the button at `point`, `options.count` times; what
/// blocked the page before it got it all, if anything ([`gesture::sent`]).
pub(crate) async fn press_and_release(
    target: &CdpTarget,
    (x, y): (f64, f64),
    options: &ClickOptions,
) -> Result<Option<Interruption>, CallToolError> {
    let modifiers = super::keys::cdp_modifiers(&options.modifiers);
    let button = options.button.cdp();
    let event = |kind, count| json!({"type": kind, "button": button, "x": x, "y": y, "clickCount": count, "modifiers": modifiers});
    let both = |count| [event("mousePressed", count), event("mouseReleased", count)];
    let events = (1..=options.count).flat_map(both).collect();
    gesture::sent(target, "Input.dispatchMouseEvent", events).await
}

/// The reply once the click was sent; a click a dialog or a pause
/// interrupted says so, with its JSON after the first line.
pub(crate) fn clicked_reply(
    selector: &str,
    (x, y): (f64, f64),
    options: &ClickOptions,
    interrupted: Option<&Interruption>,
) -> CallToolResult {
    let how = options.described();
    let done =
        format!("Successfully clicked{how} on element '{selector}' at coordinates ({x}, {y})");
    let text = interrupted.map_or_else(|| done.clone(), |stopped| stopped.after(&done));
    CallToolResult::text_content(vec![text.into()])
}

/// How long a pointer action waits for its element to appear or to be
/// enabled: pages add elements and enable buttons a moment after the
/// previous action. A hidden, covered or out-of-view element fails at once.
pub(crate) const APPEAR_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// How often the element is checked again meanwhile.
const APPEAR_POLL: std::time::Duration = std::time::Duration::from_millis(100);

/// Whether the element the click check (`util::js::click_point`) answered
/// `value` for may still become what `action` needs: not there yet (named
/// by CSS: a ref's element never comes back), or a disabled control
/// (hovering one is fine).
fn not_ready(value: &Value, selector: &str, action: &str) -> bool {
    match value["status"].as_str() {
        None | Some("missing") => may_appear(selector),
        Some("ok") => is_disabled(value, action),
        _ => false,
    }
}

/// Whether an element `selector` does not find yet may appear later: CSS
/// may match an element added later; a ref (`e12`, `f2e5`) names one that
/// was there and is gone.
fn may_appear(selector: &str) -> bool {
    use crate::util::js::{PIERCE, is_frame_selector, is_ref};
    !is_ref(selector) && !(is_frame_selector(selector) && !selector.contains(PIERCE))
}

/// Whether a checked element is a disabled control `action` must not use.
fn is_disabled(value: &Value, action: &str) -> bool {
    action != "hovered" && value["disabled"] == true
}

/// How a browser checks where a pointer action can land.
pub(crate) trait PointCheck {
    /// The click check (`util::js::click_point`) of the element.
    async fn check(&self) -> Result<Value, CallToolError>;
    /// Moves the mouse to the viewport point `at`; what blocked the page as
    /// it arrived (a dialog a hover handler opened), if anything.
    async fn reveal(&self, at: (f64, f64)) -> Result<Option<Interruption>, CallToolError>;
}

/// The error of an action the page blocked (`blocked`) as the mouse
/// reached `place` (`'#a' at`, `the viewport point`) at `(x, y)`, or before it did,
/// before the action: nothing was `action`.
pub(crate) fn blocked_reaching(
    blocked: &Interruption,
    place: &str,
    (x, y): (f64, f64),
    action: &str,
) -> CallToolError {
    let when = match blocked {
        Interruption::Missed(_) => "before",
        _ => "as",
    };
    CallToolError::from_message(blocked.after(&format!(
        "Nothing was {action}: the page blocked {when} the mouse reached {place} ({x}, {y})"
    )))
}

/// The viewport point an element was acted on at, and what blocked the page as it
/// was, if anything.
pub(crate) type Acted = ((f64, f64), Option<Interruption>);

/// Where the mouse reached an element ([`ready_point`]).
#[derive(Debug)]
pub(crate) enum Reached {
    /// The element is under the mouse at this point, ready for the action.
    At((f64, f64)),
    /// The mouse arriving at this point made the page block (a dialog a
    /// hover handler opened, a pause): it runs nothing more until then.
    Blocked((f64, f64), Interruption),
}

impl Reached {
    /// The point to `action` the element `selector` names at, or, when the
    /// page blocked as the mouse arrived, the error saying nothing was
    /// `action` ([`blocked_reaching`]).
    pub(crate) fn point(self, selector: &str, action: &str) -> Result<(f64, f64), CallToolError> {
        match self {
            Self::At(point) => Ok(point),
            Self::Blocked(at, blocked) => Err(blocked_reaching(
                &blocked,
                &format!("'{selector}' at"),
                at,
                action,
            )),
        }
    }

    /// The point, and what blocked the page as the mouse arrived there: for
    /// `hover` of `selector`, whose action the arrival is. Fails when the page had
    /// paused before it.
    pub(crate) fn hovered(self, selector: &str) -> Result<Acted, CallToolError> {
        match self {
            Self::At(point) => Ok((point, None)),
            Self::Blocked(_, Interruption::Missed(_)) => {
                self.point(selector, "hovered").map(|at| (at, None))
            }
            Self::Blocked(point, blocked) => Ok((point, Some(blocked))),
        }
    }
}

/// The point where `selector`'s element can be `action` (clicked, hovered,
/// dragged), on any browser (`page` checks and moves the mouse). A covered
/// or unreachable element gets the mouse first and is checked again
/// ([`covered_at`]); one
/// not there yet or disabled is checked again for up to [`APPEAR_WAIT`]
/// ([`not_ready`]); then [`click_point`] says whether it can be used, and a
/// failure after a wait says so. The point is then checked with the mouse
/// on it ([`under_mouse`]).
pub(crate) async fn ready_point(
    page: &impl PointCheck,
    selector: &str,
    action: &str,
) -> Result<Reached, CallToolError> {
    let started = tokio::time::Instant::now();
    let mut polled = false;
    loop {
        let mut point = page.check().await?;
        if let Some(at) = covered_at(&point) {
            if let Some(blocked) = page.reveal(at).await? {
                return Ok(Reached::Blocked(at, blocked));
            }
            tokio::time::sleep(HOVER_REVEAL).await;
            point = page.check().await?;
        }
        let waited = started.elapsed();
        if waited < APPEAR_WAIT && not_ready(&point, selector, action) {
            tokio::time::sleep(APPEAR_POLL).await;
            polled = true;
            continue;
        }
        let at = click_point(&point, selector, action).map_err(|error| {
            if !polled {
                return error;
            }
            let secs = waited.as_secs_f64();
            CallToolError::from_message(format!("{error} (waited {secs:.1} s for it)"))
        })?;
        return under_mouse(page, at, selector, action).await;
    }
}

/// How many times the mouse follows an element that moved when the mouse
/// reached it ([`under_mouse`]).
const FOLLOW_MOVES: usize = 3;

/// The point `at` once the mouse is on it: the mouse moves there and the
/// element is checked again, as a hand reaches an element before pressing
/// it. The mouse arriving can move the element (it leaves a `:hover` menu
/// above it, which closes and lifts it): a press without the move hit
/// what the move brought there, another element or none (#255). An
/// element still under the mouse is used at its point; one that moved
/// away is followed, at most [`FOLLOW_MOVES`] times; one covered once the
/// mouse is on it fails as covered. A page that blocks as the mouse
/// arrives (a hover handler's dialog) is not checked again.
async fn under_mouse(
    page: &impl PointCheck,
    mut at: (f64, f64),
    selector: &str,
    action: &str,
) -> Result<Reached, CallToolError> {
    for _ in 0..FOLLOW_MOVES {
        if let Some(blocked) = page.reveal(at).await? {
            return Ok(Reached::Blocked(at, blocked));
        }
        let checked = page.check().await?;
        let now = click_point(&checked, selector, action)?;
        if still_under(&checked, now, at) {
            return Ok(Reached::At(now));
        }
        at = now;
    }
    Err(CallToolError::from_message(format!(
        "Element '{selector}' moved each time the mouse reached it (the page moves it on hover); nothing was {action}."
    )))
}

/// Whether the mouse at `at` is on the element the click check `checked`
/// answered for at `now`: within half its visible `width` and `height` of
/// that point. A small move (a button lifted on hover) keeps it there.
fn still_under(checked: &Value, now: (f64, f64), at: (f64, f64)) -> bool {
    let half = |key: &str| (checked[key].as_f64().unwrap_or(0.0) / 2.0).max(1.0);
    (now.0 - at.0).abs() < half("width") && (now.1 - at.1).abs() < half("height")
}

/// How long the page gets to show what a pointer over a covered element
/// reveals (hover toolbars, menus) before the point is checked again.
pub(crate) const HOVER_REVEAL: std::time::Duration = std::time::Duration::from_millis(100);

/// The point of a `covered` or `unreachable` click check, where the mouse
/// goes before the check runs again: controls shown only on hover (a
/// message's actions, a row's toolbar) are under an element that gives
/// way once hovered, or take no pointer events until then (ISSUE-26's
/// toolbar: `pointer-events: none` until its row is hovered).
pub(crate) fn covered_at(value: &Value) -> Option<(f64, f64)> {
    matches!(value["status"].as_str(), Some("covered" | "unreachable"))
        .then(|| Some((value["x"].as_f64()?, value["y"].as_f64()?)))
        .flatten()
}

/// The point where `selector`'s element can be `action` on Chrome (clicked,
/// hovered, dragged), see [`ready_point`].
pub(crate) async fn checked_point(
    target: &CdpTarget,
    selector: &str,
    action: &str,
) -> Result<Reached, CallToolError> {
    let expression = crate::util::js::click_point(selector);
    ready_point(&(target, expression), selector, action).await
}

/// A Chrome tab and its click check.
impl PointCheck for (&CdpTarget, String) {
    async fn check(&self) -> Result<Value, CallToolError> {
        crate::handler::snippet_value(self.0, &self.1).await
    }

    async fn reveal(&self, at: (f64, f64)) -> Result<Option<Interruption>, CallToolError> {
        move_mouse(self.0, at).await
    }
}

/// The point the click snippet (`util::js::click_point`) checked, or why
/// the element must not be `action` (clicked, hovered).
pub(crate) fn click_point(
    value: &Value,
    selector: &str,
    action: &str,
) -> Result<(f64, f64), CallToolError> {
    let fail = |message: String| Err(CallToolError::from_message(message));
    let point = (value["x"].as_f64(), value["y"].as_f64());
    match (value["status"].as_str(), point) {
        (Some("ok"), _) if is_disabled(value, action) => fail(format!(
            "Element '{selector}' is disabled; nothing was {action}. The page enables it once whatever it waits for is done (often a required field): do that first."
        )),
        (Some("ok"), (Some(x), Some(y))) => Ok((x, y)),
        (None | Some("missing"), _) => fail(format!(
            "Element not found for selector: {selector}{}",
            crate::util::js::ref_hint(selector)
        )),
        (Some("hidden"), _) => fail(format!(
            "Element '{selector}' is not visible (display:none, visibility:hidden or zero size); nothing was {action}. {}",
            label_hint(value)
                .unwrap_or_else(|| "Click a visible element instead, such as its label.".into())
        )),
        (Some("outside"), _) => fail(format!(
            "Element '{selector}' is outside the viewport even after scrolling it into view; nothing was {action}.{}",
            label_hint(value)
                .map(|hint| format!(" {hint}"))
                .unwrap_or_default()
        )),
        (Some("covered"), (Some(x), Some(y))) => fail(format!(
            "Element '{selector}' is covered by '{}' at ({x}, {y}); nothing was {action}. Close or remove the covering element first, or click it if that is the intent.",
            value["by"].as_str().unwrap_or("another element")
        )),
        (Some("unreachable"), (Some(x), Some(y))) => {
            fail(unreachable(value, (selector, action), (x, y)))
        }
        _ => fail("Could not determine coordinates for the element.".to_string()),
    }
}

/// What a hidden or out-of-view control's visible label offers (`label`
/// of the click check): the label takes the click for its control, as
/// for a radio button styled off-screen behind its text.
fn label_hint(value: &Value) -> Option<String> {
    let label = value.get("label").filter(|label| label.is_object())?;
    let text = label["text"].as_str().unwrap_or_default();
    Some(match label["css"].as_str() {
        Some(css) => format!(
            "Its label '{css}' (\"{text}\") is visible and takes the click for it: click that instead."
        ),
        None => format!(
            "Its label (\"{text}\") is visible and takes the click for it: click that instead (find_in_snapshot gives its ref)."
        ),
    })
}

/// Why an element the pointer does not reach at `(x, y)` (its ancestor
/// `by` gets it, from the click check's `off`) was not `action`: being
/// told it was covered by its own ancestor left the agent nothing to close.
fn unreachable(value: &Value, (selector, action): (&str, &str), (x, y): (f64, f64)) -> String {
    let by = value["by"].as_str().unwrap_or("an ancestor");
    let why = match value["off"].as_str() {
        Some("") => "it takes no pointer events (pointer-events: none)".to_string(),
        Some(off) => format!("its ancestor '{off}' takes no pointer events (pointer-events: none)"),
        None => format!(
            "'{by}' draws something over it (a ::before or ::after layer, often while the page loads)"
        ),
    };
    format!(
        "Element '{selector}' does not get the pointer at ({x}, {y}): {why}, so its ancestor '{by}' would; nothing was {action}. Wait until the page lets it be clicked (wait_for), or call its click() with evaluate_js if that is the intent."
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::cdp_domains::input::gesture::tests::{asks_the_count, evaluated};
    use crate::handler::cdp_domains::own_world::snippet_of;
    use rust_mcp_sdk::schema::CallToolRequestParams;
    use serde_json::json;

    #[tokio::test]
    async fn test_click_element_params_deserialization() {
        let params: Result<CallToolRequestParams, _> = serde_json::from_value(json!({
            "name": "click_element",
            "arguments": {
                "selector": "#login-button"
            }
        }));
        assert!(params.is_ok());
    }

    #[tokio::test]
    async fn test_click_element_tool_deserialization() {
        let tool: Result<ClickElementTool, _> = serde_json::from_value(json!({
            "selector": "#login-button"
        }));
        assert!(tool.is_ok());
        assert_eq!(tool.unwrap().selector.as_deref(), Some("#login-button"));
    }

    /// A Chrome mock whose click snippet answers `point` (by value).
    async fn page_answering(
        point: Value,
    ) -> &'static cdp_browser_lite::test_support::mock_devtools::MockDevTools {
        let mock = crate::handler::cdp_domains::tests::spawn_recording_mock().await;
        mock.respond_with(
            "Runtime.evaluate",
            move |_| json!({"result": {"result": {"type": "object", "value": point.clone()}}}),
        );
        mock
    }

    async fn click(
        mock: &cdp_browser_lite::test_support::mock_devtools::MockDevTools,
    ) -> Result<CallToolResult, CallToolError> {
        let handler = crate::handler::cdp_domains::tests::mock_handler(mock.http_port);
        let params =
            crate::handler::cdp_domains::tests::call("click_element", json!({"selector": "#b"}));
        ClickElementTool::handle(params, &handler).await
    }

    /// #284 (Chrome): with x and y the mouse moves to that viewport point,
    /// then presses and releases there with the modifiers held, without
    /// the element's checks; a point outside the viewport, or a mix of
    /// arguments, sends no input.
    #[tokio::test]
    async fn a_viewport_point_is_clicked() {
        use crate::handler::cdp_domains::tests::{call, mock_handler, reply_text};
        // Given an 800 x 600 viewport
        let mock = page_answering(json!({"width": 800, "height": 600})).await;
        let handler = mock_handler(mock.http_port);
        let clicked = |args: Value| ClickElementTool::handle(call("click_element", args), &handler);
        // When a point in it is clicked with Shift held
        let reply = clicked(json!({"x": 120, "y": 45, "modifiers": ["Shift"]})).await;
        // Then the mouse moved there, then pressed and released there
        let text = reply_text(&reply.unwrap());
        assert!(
            text.starts_with("Clicked (with Shift) at the viewport point (120, 45)."),
            "{text}"
        );
        let mouse = mock.commands_named("Input.dispatchMouseEvent");
        let kinds: Vec<_> = mouse.iter().map(|c| c.params["type"].clone()).collect();
        assert_eq!(kinds, ["mouseMoved", "mousePressed", "mouseReleased"]);
        assert!(
            mouse
                .iter()
                .all(|c| (c.params["x"].clone(), c.params["y"].clone())
                    == (json!(120.0), json!(45.0)))
        );
        assert_eq!(mouse[1].params["modifiers"], 8);
        // And the element's checks did not run: only the viewport was read,
        // once the page drew (a frame of another origin that had just
        // loaded lost about 1 click in 10 on Chrome 158)
        let read = evaluated(mock);
        assert_eq!(read.len(), 1);
        let drawn = super::super::point::once_drawn();
        assert_eq!(snippet_of(&read[0]), drawn);
        assert_eq!(read[0]["awaitPromise"], true);
        // And a point outside the viewport, or a mix, sends no input
        for args in [
            json!({"x": 800, "y": 10}),
            json!({"x": 5}),
            json!({"selector": "#b", "x": 1, "y": 1}),
        ] {
            let before = mock.commands_named("Input.dispatchMouseEvent").len();
            assert!(clicked(args.clone()).await.is_err(), "{args}");
            assert_eq!(
                mock.commands_named("Input.dispatchMouseEvent").len(),
                before,
                "{args}"
            );
        }
    }

    /// The click check's reply: the point is free, or covered by the row.
    fn check_reply(free: bool) -> Value {
        let value = if free {
            json!({"status": "ok", "x": 30, "y": 40})
        } else {
            json!({"status": "covered", "by": "div.row", "x": 30, "y": 40})
        };
        json!({"result": {"result": {"type": "object", "value": value}}})
    }

    /// ISSUE-26: a covered element gets the mouse first and is checked
    /// again: a control shown only on hover is then on top and clicked; one
    /// still covered fails without a click.
    #[tokio::test]
    async fn covered_elements_get_the_mouse_first() {
        for revealed in [true, false] {
            // Given an element covered until the mouse is over it (or always)
            let mock = crate::handler::cdp_domains::tests::spawn_recording_mock().await;
            let checks = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let counted = checks.clone();
            let check = move |_: &Value| {
                let n = counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                check_reply(n > 0 && revealed)
            };
            mock.respond_with("Runtime.evaluate", move |params| {
                match asks_the_count(params) {
                    true => json!({}),
                    false => check(params),
                }
            });
            // When it is clicked
            let outcome = click(mock).await;
            // Then the mouse moved to it first, and the click happens only when revealed
            let events: Vec<String> = mock
                .commands_named("Input.dispatchMouseEvent")
                .iter()
                .map(|c| c.params["type"].as_str().unwrap_or_default().to_string())
                .collect();
            assert_eq!(
                events.first().map(String::as_str),
                Some("mouseMoved"),
                "{events:?}"
            );
            // (a revealed one is checked once more with the mouse on it: #255)
            let expected = if revealed { 3 } else { 2 };
            assert_eq!(checks.load(std::sync::atomic::Ordering::SeqCst), expected);
            assert_eq!(
                events.contains(&"mousePressed".to_string()),
                revealed,
                "{events:?}"
            );
            assert_eq!(outcome.is_ok(), revealed);
        }
    }

    /// A Chrome mock whose click check answers `answers[n]` on its n-th
    /// call (the last one from then on); returns how many checks ran.
    async fn page_answering_in_turn(
        answers: Vec<Value>,
    ) -> (
        &'static cdp_browser_lite::test_support::mock_devtools::MockDevTools,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) {
        let mock = crate::handler::cdp_domains::tests::spawn_recording_mock().await;
        let checks = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = checks.clone();
        mock.respond_with("Runtime.evaluate", move |params| {
            if asks_the_count(params) {
                return json!({});
            }
            let n = counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let value = answers[n.min(answers.len() - 1)].clone();
            json!({"result": {"result": {"type": "object", "value": value}}})
        });
        (mock, checks)
    }

    /// The types of the mouse events the mock received.
    fn mouse_events(
        mock: &cdp_browser_lite::test_support::mock_devtools::MockDevTools,
    ) -> Vec<String> {
        mock.commands_named("Input.dispatchMouseEvent")
            .iter()
            .map(|c| c.params["type"].as_str().unwrap_or_default().to_string())
            .collect()
    }

    /// A click check finding the element free at (`x`, `y`), 60×20 px.
    fn free_at(x: u32, y: u32) -> Value {
        json!({"status": "ok", "x": x, "y": y, "width": 60, "height": 20})
    }

    /// The mouse events the mock received, with their points.
    fn mouse_events_at(
        mock: &cdp_browser_lite::test_support::mock_devtools::MockDevTools,
    ) -> Vec<(String, f64, f64)> {
        mock.commands_named("Input.dispatchMouseEvent")
            .iter()
            .map(|c| {
                let at = |key: &str| c.params[key].as_f64().unwrap_or(-1.0);
                let kind = c.params["type"].as_str().unwrap_or_default();
                (kind.to_string(), at("x"), at("y"))
            })
            .collect()
    }

    /// #255: an element the mouse's arrival moves (a `:hover` menu above
    /// it closes once the mouse leaves it) is followed: the mouse goes to
    /// its new point, and the click lands there, not on what the move
    /// brought under the old one.
    #[tokio::test]
    async fn an_element_the_mouse_moves_is_followed() {
        // Given #b at (35, 80), which moves to (35, 40) once the mouse is there
        let (mock, checks) = page_answering_in_turn(vec![free_at(35, 80), free_at(35, 40)]).await;
        // When it is clicked
        let reply = click(mock).await.unwrap();
        // Then the mouse followed it, and pressed at its new point
        let text = crate::handler::cdp_domains::tests::reply_text(&reply);
        assert_eq!(
            text,
            "Successfully clicked on element '#b' at coordinates (35, 40)"
        );
        let moved = |x, y| ("mouseMoved".to_string(), x, y);
        let events = mouse_events_at(mock);
        assert_eq!(events[..2], [moved(35.0, 80.0), moved(35.0, 40.0)]);
        assert_eq!(events[2], ("mousePressed".to_string(), 35.0, 40.0));
        assert_eq!(checks.load(std::sync::atomic::Ordering::SeqCst), 3);
    }

    /// #255: an element moved a little by the mouse (a button lifted on
    /// hover) is still under it: clicked at its new point, after one move.
    #[tokio::test]
    async fn an_element_lifted_on_hover_stays_under_the_mouse() {
        let (mock, checks) = page_answering_in_turn(vec![free_at(35, 80), free_at(35, 78)]).await;
        click(mock).await.unwrap();
        let events = mouse_events_at(mock);
        assert_eq!(events[0], ("mouseMoved".to_string(), 35.0, 80.0));
        assert_eq!(events[1], ("mousePressed".to_string(), 35.0, 78.0));
        assert_eq!(checks.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    /// #255: an element that moves away each time the mouse reaches it
    /// fails without a press; one covered once the mouse is on it fails as
    /// covered.
    #[tokio::test]
    async fn an_element_running_from_the_mouse_is_not_clicked() {
        // Given an element 100 px further each time it is checked
        let answers = (0..6).map(|n| free_at(35, 40 + 100 * n)).collect();
        let (mock, _) = page_answering_in_turn(answers).await;
        // When it is clicked
        let error = click(mock).await.unwrap_err().to_string();
        // Then it fails, and the mouse only moved
        assert_eq!(
            error,
            "Element '#b' moved each time the mouse reached it (the page moves it on hover); nothing was clicked."
        );
        assert!(mouse_events(mock).iter().all(|kind| kind == "mouseMoved"));
        assert_eq!(mouse_events(mock).len(), FOLLOW_MOVES);
        // Given an element a tooltip covers once the mouse is on it
        let tooltip = json!({"status": "covered", "by": "div.tip", "x": 35, "y": 80});
        let (mock, _) = page_answering_in_turn(vec![free_at(35, 80), tooltip]).await;
        let error = click(mock).await.unwrap_err().to_string();
        assert!(
            error.starts_with("Element '#b' is covered by 'div.tip'"),
            "{error}"
        );
        assert_eq!(mouse_events(mock), ["mouseMoved"]);
    }

    /// ISSUE-37: a disabled control is not clicked: the click waits for it
    /// to be enabled, and fails without input when it stays disabled.
    #[tokio::test]
    async fn disabled_controls_are_waited_for_then_refused() {
        // Given a button enabled after two checks
        let disabled = json!({"status": "ok", "x": 5, "y": 6, "disabled": true});
        let enabled = json!({"status": "ok", "x": 5, "y": 6, "disabled": false});
        let (mock, checks) =
            page_answering_in_turn(vec![disabled.clone(), disabled.clone(), enabled]).await;
        // When it is clicked, Then it is clicked once enabled (checked once
        // more with the mouse on it, #255)
        click(mock).await.unwrap();
        assert_eq!(checks.load(std::sync::atomic::Ordering::SeqCst), 4);
        assert!(mouse_events(mock).contains(&"mousePressed".to_string()));
        // Given a button that stays disabled, When it is clicked
        let (mock, _) = page_answering_in_turn(vec![disabled]).await;
        let started = std::time::Instant::now();
        let error = click(mock).await.unwrap_err().to_string();
        // Then it fails after the wait, without a click
        assert!(started.elapsed() >= APPEAR_WAIT, "{:?}", started.elapsed());
        assert!(
            error.starts_with("Element '#b' is disabled; nothing was clicked"),
            "{error}"
        );
        // (how long, as measured: timers are coarser on some systems)
        assert!(error.contains("(waited 2."), "{error}");
        assert!(mouse_events(mock).is_empty());
    }

    /// ISSUE-37: an element added a moment later is clicked once it is
    /// there; a missing ref fails at once (a removed element never comes
    /// back under its ref).
    #[tokio::test]
    async fn missing_elements_are_waited_for() {
        let missing = json!({"status": "missing"});
        let found = json!({"status": "ok", "x": 5, "y": 6});
        let (mock, checks) = page_answering_in_turn(vec![missing.clone(), found]).await;
        click(mock).await.unwrap();
        assert_eq!(checks.load(std::sync::atomic::Ordering::SeqCst), 3);
        let (mock, checks) = page_answering_in_turn(vec![missing]).await;
        let handler = crate::handler::cdp_domains::tests::mock_handler(mock.http_port);
        let params =
            crate::handler::cdp_domains::tests::call("click_element", json!({"selector": "e7"}));
        let error = ClickElementTool::handle(params, &handler)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.starts_with("Element not found for selector: e7"),
            "{error}"
        );
        assert_eq!(checks.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    /// AUD-IN-03: a covered element fails naming what covers it, and no
    /// mouse event is sent (the overlay used to get the click).
    #[tokio::test]
    async fn covered_element_is_not_clicked() {
        // Given "#b" under an overlay
        let covered = json!({"status": "covered", "by": "div#overlay", "x": 81, "y": 240});
        let mock = page_answering(covered).await;
        // When click_element targets it
        let error = click(mock).await.unwrap_err().to_string();
        // Then it fails naming the overlay and nothing was clicked
        assert_eq!(
            error,
            "Element '#b' is covered by 'div#overlay' at (81, 240); nothing was clicked. Close or remove the covering element first, or click it if that is the intent."
        );
        // The mouse only moved there (to reveal a hover control, ISSUE-26)
        let events: Vec<_> = mock
            .commands_named("Input.dispatchMouseEvent")
            .into_iter()
            .map(|c| c.params["type"].clone())
            .collect();
        assert_eq!(events, [json!("mouseMoved")]);
    }

    /// AUD-IN-29: an element whose point reaches an ancestor instead fails
    /// saying why (it takes no pointer events, an ancestor takes none, or
    /// the ancestor draws over it), not as covered by its own ancestor, and
    /// nothing is pressed.
    #[tokio::test]
    async fn an_element_the_pointer_does_not_reach_says_why() {
        for (off, why) in [
            (
                json!(""),
                "it takes no pointer events (pointer-events: none)",
            ),
            (
                json!("div.row"),
                "its ancestor 'div.row' takes no pointer events",
            ),
            (
                Value::Null,
                "'main' draws something over it (a ::before or ::after layer",
            ),
        ] {
            // Given "#b", whose point reaches its ancestor main
            let answer =
                json!({"status": "unreachable", "by": "main", "off": off, "x": 259, "y": 123});
            let mock = page_answering(answer).await;
            // When click_element targets it
            let error = click(mock).await.unwrap_err().to_string();
            // Then it fails saying why and what to do, and nothing is pressed
            let start = "Element '#b' does not get the pointer at (259, 123): ";
            assert!(error.starts_with(start), "{error}");
            assert!(error.contains(why), "{error}");
            assert!(error.contains("click() with evaluate_js"), "{error}");
            assert!(!mouse_events(mock).contains(&"mousePressed".to_string()));
        }
    }

    /// AUD-IN-29, ISSUE-26: an element the pointer does not reach gets the
    /// mouse first, as a covered one does: a control shown only on hover
    /// takes no pointer events until hovered, then is clicked.
    #[tokio::test]
    async fn an_unreachable_element_gets_the_mouse_first() {
        // Given a toolbar button without pointer events until its row is hovered
        let unreachable =
            json!({"status": "unreachable", "by": "div.row", "off": "", "x": 35, "y": 80});
        let answers = vec![unreachable, free_at(35, 80), free_at(35, 80)];
        let (mock, _) = page_answering_in_turn(answers).await;
        // When it is clicked
        click(mock).await.unwrap();
        // Then the mouse went there first, and the click followed
        let events = mouse_events(mock);
        assert_eq!(events.first().map(String::as_str), Some("mouseMoved"));
        assert!(events.contains(&"mousePressed".to_string()), "{events:?}");
    }

    /// AUD-IN-30: a hidden or out-of-view control with a visible label
    /// names the label, which takes the click for it.
    #[tokio::test]
    async fn a_hidden_control_names_its_visible_label() {
        // Given a radio button whose label is visible, hidden or out of view
        let label = json!({"css": "label[for=\"r1\"]", "text": "Precio de menor a mayor"});
        for status in ["hidden", "outside"] {
            let mock = page_answering(json!({"status": status, "label": label})).await;
            // When it is clicked, then the error names its label
            let error = click(mock).await.unwrap_err().to_string();
            let named = "Its label 'label[for=\"r1\"]' (\"Precio de menor a mayor\") is visible";
            assert!(error.contains(named), "{error}");
        }
        // And a label without a selector of its own is named by its text
        let unnamed = json!({"status": "hidden", "label": {"css": null, "text": "Acepto"}});
        let error = click(page_answering(unnamed).await).await.unwrap_err();
        let error = error.to_string();
        assert!(
            error.contains("(\"Acepto\")") && error.contains("find_in_snapshot"),
            "{error}"
        );
    }

    /// AUD-IN-02: a hidden element fails (Chrome used to click at (0, 0)).
    #[tokio::test]
    async fn hidden_element_is_not_clicked() {
        let mock = page_answering(json!({"status": "hidden"})).await;
        let error = click(mock).await.unwrap_err().to_string();
        assert!(error.starts_with("Element '#b' is not visible"), "{error}");
        assert!(mock.commands_named("Input.dispatchMouseEvent").is_empty());
    }

    /// AUD-IN-01: the element is scrolled into view, then clicked at the
    /// point the snippet checked.
    #[tokio::test]
    async fn visible_element_is_clicked_at_the_checked_point() {
        let mock = page_answering(json!({"status": "ok", "x": 16, "y": 497})).await;
        let reply = click(mock).await.unwrap();
        assert_eq!(
            crate::handler::cdp_domains::tests::reply_text(&reply),
            "Successfully clicked on element '#b' at coordinates (16, 497)"
        );
        let expression = mock.commands_named("Runtime.evaluate")[0].params["expression"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(expression.contains("scrollIntoView"), "{expression}");
        assert!(expression.contains("elementFromPoint"), "{expression}");
        // The mouse reaches the point, and the element is checked there
        // again (#255), before the press and release
        let events = mock.commands_named("Input.dispatchMouseEvent");
        assert_eq!(
            mouse_events(mock),
            ["mouseMoved", "mousePressed", "mouseReleased"]
        );
        for event in &events {
            assert_eq!(
                (event.params["x"].clone(), event.params["y"].clone()),
                (json!(16.0), json!(497.0))
            );
        }
        assert_eq!(evaluated(mock).len(), 2);
    }

    /// ISSUE-7 (Chrome): a double right click with Control sends two
    /// press/release pairs counting 1 then 2, with the button and the
    /// modifier bits; the reply says how it clicked.
    #[tokio::test]
    async fn click_options_reach_the_mouse_events() {
        let mock = page_answering(json!({"status": "ok", "x": 16, "y": 497})).await;
        let handler = crate::handler::cdp_domains::tests::mock_handler(mock.http_port);
        let args = json!({"selector": "#b", "button": "right", "click_count": 2, "modifiers": ["Control"]});
        let params = crate::handler::cdp_domains::tests::call("click_element", args);
        let reply = ClickElementTool::handle(params, &handler).await.unwrap();
        let text = crate::handler::cdp_domains::tests::reply_text(&reply);
        assert_eq!(
            text,
            "Successfully clicked (right button, 2 clicks, with Control) on element '#b' at coordinates (16, 497)"
        );
        let pressing: Vec<_> = mock
            .commands_named("Input.dispatchMouseEvent")
            .into_iter()
            .filter(|e| e.params["type"] != "mouseMoved")
            .collect();
        let events: Vec<(String, u64)> = pressing
            .iter()
            .map(|e| {
                (
                    e.params["type"].as_str().unwrap().to_string(),
                    e.params["clickCount"].as_u64().unwrap(),
                )
            })
            .collect();
        let expected = [
            ("mousePressed", 1),
            ("mouseReleased", 1),
            ("mousePressed", 2),
            ("mouseReleased", 2),
        ];
        assert_eq!(events, expected.map(|(k, n)| (k.to_string(), n)));
        let first = &pressing[0].params;
        assert_eq!(
            (first["button"].clone(), first["modifiers"].clone()),
            (json!("right"), json!(2))
        );
        let error =
            serde_json::from_value::<ClickElementTool>(json!({"selector": "#b", "click_count": 4}))
                .unwrap()
                .options(false)
                .unwrap_err()
                .to_string();
        assert_eq!(error, "click_count must be 1, 2 or 3, got 4");
    }

    /// #297 (Chrome): the back and forward mouse buttons (X1, X2) are
    /// Chrome's `back` and `forward` buttons (the page gets button 3 and 4,
    /// measured on Chrome 158), pressed and released once.
    #[tokio::test]
    async fn side_buttons_reach_the_mouse_events() {
        let mock = page_answering(json!({"status": "ok", "x": 16, "y": 497})).await;
        let handler = crate::handler::cdp_domains::tests::mock_handler(mock.http_port);
        let args = json!({"selector": "#b", "button": "back"});
        let params = crate::handler::cdp_domains::tests::call("click_element", args);
        let reply = ClickElementTool::handle(params, &handler).await.unwrap();
        let text = crate::handler::cdp_domains::tests::reply_text(&reply);
        assert_eq!(
            text,
            "Successfully clicked (back button) on element '#b' at coordinates (16, 497)"
        );
        let buttons: Vec<Value> = mock
            .commands_named("Input.dispatchMouseEvent")
            .iter()
            .filter(|c| c.params["type"] != "mouseMoved")
            .map(|c| c.params["button"].clone())
            .collect();
        assert_eq!(buttons, [json!("back"), json!("back")]);
    }

    /// #297: a side button clicks once, and not with --local: on Chrome
    /// its click moves the tab in its history, to a page --local does not
    /// check (navigate with history checks it). Both are refused before
    /// any input.
    #[tokio::test]
    async fn side_buttons_click_once_and_not_with_local() {
        let tool = |args: Value| serde_json::from_value::<ClickElementTool>(args).unwrap();
        let twice = json!({"selector": "#b", "button": "forward", "click_count": 2});
        let error = tool(twice).options(false).unwrap_err().to_string();
        assert_eq!(
            error,
            "click_count must be 1 with the back and forward buttons, got 2"
        );
        let back = json!({"selector": "#b", "button": "back"});
        let error = tool(back.clone()).options(true).unwrap_err().to_string();
        assert!(
            error.contains("--local") && error.contains("navigate with history"),
            "{error}"
        );
        assert!(
            tool(json!({"selector": "#b", "button": "right"}))
                .options(true)
                .is_ok()
        );
        // And nothing reaches the page
        let mock = page_answering(json!({"status": "ok", "x": 16, "y": 497})).await;
        let mut handler = crate::handler::cdp_domains::tests::mock_handler(mock.http_port);
        handler.flags.local = true;
        let params = crate::handler::cdp_domains::tests::call("click_element", back);
        assert!(ClickElementTool::handle(params, &handler).await.is_err());
        assert!(mock.commands_named("Input.dispatchMouseEvent").is_empty());
    }

    /// ISSUE-11: a click a dialog or a pause interrupted is a success (the
    /// click happened) that says so, with its JSON after the first line.
    #[test]
    fn interrupted_click_is_a_noted_success() {
        // Given a click that opened a confirm, and one that paused
        let dialog = Interruption::Dialog(crate::handler::dialogs::OpenDialog::from_chrome(
            &json!({"type": "confirm", "message": "Delete?"}),
        ));
        let paused = Interruption::Paused(None);
        // When their replies are built
        let once = ClickOptions::default();
        let reply = clicked_reply("#del", (4.0, 9.0), &once, Some(&dialog));
        let text = crate::handler::cdp_domains::tests::reply_text(&reply);
        // Then they succeed, noting the dialog or the pause
        assert_ne!(reply.is_error, Some(true));
        assert!(
            text.starts_with("Successfully clicked on element '#del' at coordinates (4, 9). The page opened a JavaScript confirm dialog (\"Delete?\")"),
            "{text}"
        );
        let body: Value = serde_json::from_str(&text[text.find('{').unwrap()..]).unwrap();
        assert_eq!(body, dialog.to_json());
        let reply = clicked_reply("#b", (1.0, 2.0), &once, Some(&paused));
        let text = crate::handler::cdp_domains::tests::reply_text(&reply);
        assert!(
            text.contains("(1, 2). The page paused in the debugger:"),
            "{text}"
        );
    }

    /// A page whose element is at (3, 4), and whose hover handler opens an
    /// alert as the mouse first arrives, or something else just before (`true`).
    struct HoverAlert(std::cell::Cell<usize>, bool);

    impl PointCheck for HoverAlert {
        async fn check(&self) -> Result<Value, CallToolError> {
            Ok(json!({"status": "ok", "x": 3, "y": 4, "width": 10, "height": 10}))
        }

        async fn reveal(&self, _: (f64, f64)) -> Result<Option<Interruption>, CallToolError> {
            self.0.set(self.0.get() + 1);
            let alert = json!({"type": "alert", "message": "menu"});
            let dialog = crate::handler::dialogs::OpenDialog::from_chrome(&alert);
            let opened = Interruption::Dialog(dialog);
            Ok(Some(match self.1 {
                true => Interruption::Missed(Box::new(opened)),
                false => opened,
            }))
        }
    }

    /// #307's family: the mouse reaching an element whose hover handler
    /// opens a dialog stops there, without a check of the blocked page
    /// (on Firefox it waited for the 10 s timeout): a hover is done and
    /// notes it, a click or a drag is not done and fails saying so.
    #[tokio::test]
    async fn a_dialog_as_the_mouse_arrives_ends_the_reach() {
        // Given an element whose hover handler opens an alert
        let page = HoverAlert(std::cell::Cell::new(0), false);
        // When the mouse reaches it
        let reached = ready_point(&page, "#m", "clicked").await.unwrap();
        // Then the page was not checked again, and the reach says why
        assert_eq!(page.0.get(), 1);
        let error = reached.point("#m", "clicked").unwrap_err().to_string();
        assert!(
            error.starts_with("Nothing was clicked: the page blocked as the mouse reached '#m' at (3, 4). The page opened a JavaScript alert dialog (\"menu\")"),
            "{error}"
        );
        let reached = ready_point(&page, "#m", "hovered").await.unwrap();
        let (point, blocked) = reached.hovered("#m").unwrap();
        let reply =
            crate::handler::cdp_domains::input::hover::hovered_reply("#m", point, blocked.as_ref());
        let text = crate::handler::cdp_domains::tests::reply_text(&reply);
        assert!(
            text.starts_with(
                "Hovering over '#m' at (3, 4). The page opened a JavaScript alert dialog"
            ),
            "{text}"
        );
        assert_ne!(reply.is_error, Some(true));
    }

    /// #463: an element that the mouse did not reach, as the page blocked before, was
    /// not hovered either.
    #[tokio::test]
    async fn a_dialog_before_the_mouse_arrives_is_why_nothing_was_done() {
        let page = HoverAlert(std::cell::Cell::new(0), true);
        for action in ["clicked", "hovered"] {
            // When the mouse goes to an element of a page that blocked
            let reached = ready_point(&page, "#m", action).await.unwrap();
            let done = match action {
                "hovered" => reached.hovered("#m").map(|(point, _)| point),
                _ => reached.point("#m", action),
            };
            // Then nothing was done
            let error = done.unwrap_err().to_string();
            let says = format!(
                "Nothing was {action}: the page blocked before the mouse reached '#m' at (3, 4). The page opened a JavaScript alert dialog (\"menu\")"
            );
            assert!(error.starts_with(&says), "{error}");
        }
    }

    /// ISSUE-1: a click interrupted on the press (a breakpoint in a
    /// `mousedown` handler) still sends the release, delivered once the page
    /// runs again, so a later click does not start with the button held.
    #[tokio::test]
    async fn interrupted_press_still_releases_the_button() {
        // Given a press Chrome fails
        let mock = page_answering(json!({"status": "ok", "x": 16, "y": 497})).await;
        mock.respond_with("Input.dispatchMouseEvent", |params| {
            if params["type"] == "mousePressed" {
                json!({"error": {"code": -32000, "message": "interrupted"}})
            } else {
                json!({})
            }
        });
        // When click_element runs
        assert!(click(mock).await.is_err());
        // Then the release follows in the background
        for _ in 0..100 {
            if mock.commands_named("Input.dispatchMouseEvent").len() == 3 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(
            mouse_events(mock),
            ["mouseMoved", "mousePressed", "mouseReleased"]
        );
    }
}
