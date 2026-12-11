//! A viewport point instead of an element, for `click_element` and `hover`
//! (#284): a spot in a `<canvas>` (a chart, a map, a game), in a large SVG,
//! or one the agent sees in a screenshot that the outline does not list.
//! Shared by both browsers: which target the arguments give, whether the
//! point is in the viewport, and the replies.

use super::click_element::ClickOptions;
use crate::handler::interruption::Interruption;
use rust_mcp_sdk::schema::{CallToolError, CallToolResult};
use serde_json::Value;

/// Where a pointer tool acts: the element a selector names, or a point of
/// the top-level viewport in CSS pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Aim<'a> {
    /// A snapshot ref or a CSS selector.
    Element(&'a str),
    /// `(x, y)` in CSS pixels of the top-level viewport.
    Point((f64, f64)),
}

impl<'a> Aim<'a> {
    /// The one target `selector`, `x` and `y` give: a selector alone, or
    /// both coordinates alone. Anything else is refused before anything
    /// is sent, saying what to give (`action`: clicked, hovered).
    pub(crate) fn of(
        selector: Option<&'a str>,
        (x, y): (Option<i32>, Option<i32>),
        action: &str,
    ) -> Result<Self, CallToolError> {
        let fail = |message: String| Err(CallToolError::from_message(message));
        match (selector, x, y) {
            (Some(selector), None, None) => Ok(Self::Element(selector)),
            (None, Some(x), Some(y)) => Ok(Self::Point((f64::from(x), f64::from(y)))),
            (Some(_), _, _) => fail(format!(
                "Give a selector or x and y, not both; nothing was {action}."
            )),
            (None, None, None) => fail(format!(
                "Give a selector (a snapshot ref or CSS), or x and y (a point of the viewport in CSS pixels); nothing was {action}."
            )),
            (None, _, _) => fail(format!(
                "x and y go together: give both (a point of the viewport in CSS pixels); nothing was {action}."
            )),
        }
    }

    /// The selector, for the tools that look up the frame it is in.
    pub(crate) fn selector(self) -> Option<&'a str> {
        match self {
            Self::Element(selector) => Some(selector),
            Self::Point(_) => None,
        }
    }
}

/// The size of the top-level viewport, in CSS pixels.
pub(crate) const VIEWPORT_SIZE: &str = "({ width: innerWidth, height: innerHeight })";

/// [`VIEWPORT_SIZE`] once the page drew two frames (at most 100 ms: a tab
/// in the background draws none). Chrome routes a point's input by what
/// was drawn: over a frame of another origin that had just loaded, about
/// 1 click in 10 reached the top document instead (measured on Chrome 158,
/// `frame_point_matrix.py`'s `right-after-load`).
pub(crate) const DRAWN_VIEWPORT_SIZE: &str = "new Promise(resolve => { \
    const size = () => resolve({ width: innerWidth, height: innerHeight }); \
    const late = setTimeout(size, 100); \
    requestAnimationFrame(() => requestAnimationFrame(() => { clearTimeout(late); size(); })); })";

/// [`DRAWN_VIEWPORT_SIZE`] of the Chrome page `target`.
pub(crate) async fn drawn_viewport_size(
    target: &crate::handler::cdp_domains::cdp_target::CdpTarget,
) -> Result<Value, rust_mcp_sdk::schema::CallToolError> {
    let params = serde_json::json!({"expression": DRAWN_VIEWPORT_SIZE, "awaitPromise": true, "returnByValue": true});
    let reply = crate::handler::send_or(target, "Runtime.evaluate", params, "CDP Error").await?;
    crate::handler::snippet_outcome(reply.result.unwrap_or_default())
}

/// `point` when it lies in the viewport [`VIEWPORT_SIZE`] answered `size`
/// for (0 to width - 1, 0 to height - 1); else why nothing was `action`.
pub(crate) fn in_viewport(
    point: (f64, f64),
    size: &Value,
    action: &str,
) -> Result<(f64, f64), CallToolError> {
    let (width, height) = (size["width"].as_f64(), size["height"].as_f64());
    let (Some(width), Some(height)) = (width, height) else {
        return Err(CallToolError::from_message(
            "Could not read the viewport's size; nothing was sent.",
        ));
    };
    let (x, y) = point;
    if (0.0..width).contains(&x) && (0.0..height).contains(&y) {
        return Ok(point);
    }
    Err(CallToolError::from_message(format!(
        "The point ({x}, {y}) is outside the viewport (x 0 to {}, y 0 to {}, CSS pixels); nothing was {action}. Scroll first, or give a selector.",
        width - 1.0,
        height - 1.0
    )))
}

/// The note every reply of a point action ends with: what got the input
/// is not known (moving the mouse can change it, and an element in a frame
/// of another origin cannot be named from the top document).
const UNCHECKED: &str =
    "Nothing was checked there: see what it did (snapshot, capture_screenshot).";

/// `click_element`'s reply once the click at `point` was sent; one a
/// dialog or a pause interrupted says so.
pub(crate) fn clicked_reply(
    (x, y): (f64, f64),
    options: &ClickOptions,
    interrupted: Option<&Interruption>,
) -> CallToolResult {
    let how = options.described();
    let done = format!("Clicked{how} at the viewport point ({x}, {y}). {UNCHECKED}");
    let text = interrupted.map_or_else(|| done.clone(), |stopped| stopped.after(&done));
    CallToolResult::text_content(vec![text.into()])
}

/// `hover`'s reply once the mouse is at `point`; what blocked the page as
/// it arrived (a dialog a hover handler opened) is noted, as for a click.
pub(crate) fn hovered_reply((x, y): (f64, f64), blocked: Option<&Interruption>) -> CallToolResult {
    let done = format!("Moved the mouse to the viewport point ({x}, {y}). {UNCHECKED}");
    let text = blocked.map_or_else(|| done.clone(), |stopped| stopped.after(&done));
    CallToolResult::text_content(vec![text.into()])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// #284: a pointer tool takes a selector alone or x and y alone; any
    /// other mix is refused before anything is sent, saying what to give.
    #[test]
    fn a_selector_or_a_point_alone() {
        // Given each mix of arguments
        let aim = |selector: Option<&'static str>, x, y| Aim::of(selector, (x, y), "clicked");
        // When they are read, Then a selector or a point alone is the target
        assert_eq!(aim(Some("#b"), None, None).unwrap(), Aim::Element("#b"));
        assert_eq!(
            aim(None, Some(10), Some(20)).unwrap(),
            Aim::Point((10.0, 20.0))
        );
        // And every other mix is refused, naming what to give
        let refused = |selector, x, y| aim(selector, x, y).unwrap_err().to_string();
        assert!(
            refused(Some("#b"), Some(1), Some(2))
                .starts_with("Give a selector or x and y, not both")
        );
        assert!(
            refused(Some("#b"), Some(1), None).starts_with("Give a selector or x and y, not both")
        );
        assert!(
            refused(None, None, None)
                .starts_with("Give a selector (a snapshot ref or CSS), or x and y")
        );
        assert!(refused(None, Some(1), None).starts_with("x and y go together"));
        assert!(refused(None, None, Some(2)).ends_with("nothing was clicked."));
    }

    /// #284: a point must lie in the viewport, 0 to width - 1 and 0 to
    /// height - 1; one outside is refused before any input.
    #[test]
    fn a_point_lies_in_the_viewport() {
        // Given an 800 x 600 viewport
        let size = json!({"width": 800, "height": 600});
        // When points inside and outside are checked
        let inside = [(0.0, 0.0), (799.0, 599.0), (400.0, 300.0)];
        let outside = [(800.0, 10.0), (10.0, 600.0), (-1.0, 10.0), (10.0, -1.0)];
        // Then those inside are kept, the others refused naming the bounds
        for point in inside {
            assert_eq!(in_viewport(point, &size, "clicked").unwrap(), point);
        }
        for point in outside {
            let error = in_viewport(point, &size, "clicked")
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("outside the viewport (x 0 to 799, y 0 to 599"),
                "{error}"
            );
        }
        // And without a size nothing is sent
        assert!(in_viewport((1.0, 1.0), &json!(null), "hovered").is_err());
    }

    /// #284: the replies say where the input went, not what got it.
    #[test]
    fn the_replies_name_the_point() {
        let text = |reply: CallToolResult| crate::handler::cdp_domains::tests::reply_text(&reply);
        let clicked = text(clicked_reply((10.0, 20.0), &ClickOptions::default(), None));
        assert!(
            clicked
                .starts_with("Clicked at the viewport point (10, 20). Nothing was checked there"),
            "{clicked}"
        );
        let hovered = text(hovered_reply((3.0, 4.0), None));
        assert!(
            hovered.starts_with("Moved the mouse to the viewport point (3, 4)."),
            "{hovered}"
        );
    }
}
