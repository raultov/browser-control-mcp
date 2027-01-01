//! Input on a Chrome tab in the background (#298). Chrome holds a mouse
//! move for a page until the page draws a frame, and a hidden page draws
//! none: the move's `Input.dispatchMouseEvent` answered after 5 s
//! (measured on Chrome 158), so a click or a hover on a tab in the
//! background took 5 to 7 s. While an input action runs on a hidden page,
//! `Emulation.setFocusEmulationEnabled` shows the page to itself (Chrome
//! then draws it, and the move answers at once), and hides it again after:
//! the browser keeps showing the tab it showed.
//!
//! Shown, the page still draws no frame of its own: Blink dispatches a
//! mouse move with the page's next frame, and a hidden page's frames come
//! at its 1 s wake-ups. Measured on Chrome 158, a tab some seconds in the
//! background held each move 0.5 to 1 s (a click 1 s, a hover 1 to 2 s).
//! A screencast of the page, 1 by 1 pixel and never acknowledged, has
//! Chrome draw it: each move then answers in one frame (16 ms).
//!
//! A page that is shown but has not the focus (its window took none yet:
//! a page just loaded in a headless Chrome, or after a dialog closed) gets
//! it with the action's first key or click: its `focus` events, and what
//! their handlers queue, then run between the action's first keys. An
//! editor that puts its caret back with a timer once focused (CodeMirror)
//! got `ch-typedri` for `rich-typed`. Such a page is focused the same way
//! for the action, its `focus` events coming before any input.

use crate::handler::cdp_domains::cdp_target::CdpTarget;
use serde_json::json;

/// A page shown and focused while an input action runs on it.
pub(crate) struct Shown {
    target: CdpTarget,
    /// Whether it was hidden, not only without the focus.
    hidden: bool,
    /// Whether a screencast draws it meanwhile.
    drawn: bool,
}

/// The page's state for an input action: `hidden`, `unfocused` (shown,
/// without the focus) or `focused`. Read without awaiting a promise, so a
/// page paused in the debugger still answers.
pub(crate) const PAGE_STATE: &str = crate::util::js::of_document!(
    "native(document, 'visibilityState') === 'hidden' ? 'hidden' : native(document, 'hasFocus')() ? 'focused' : 'unfocused'"
);

/// `Page.startScreencast`'s params: the smallest frame, which nothing
/// reads (unacknowledged, Chrome sends one, and keeps drawing the page).
fn drawn() -> serde_json::Value {
    json!({"format": "jpeg", "quality": 0, "maxWidth": 1, "maxHeight": 1, "everyNthFrame": 1})
}

/// Shows the page of `target` to itself, focused, when it is hidden (its
/// tab in the background, or its window minimized) or has not the focus;
/// `None` when it was focused, or could not be: there is nothing to undo
/// then. A page that does not answer counts as focused.
pub(crate) async fn shown_if_hidden(target: &CdpTarget) -> Option<Shown> {
    let params = json!({"expression": PAGE_STATE, "returnByValue": true});
    let state = target.evaluate_own(params).await;
    let state = state.ok()?.result?;
    let hidden = match state["result"]["value"].as_str() {
        Some("hidden") => true,
        Some("unfocused") => false,
        _ => return None,
    };
    let show = json!({"enabled": true});
    target
        .send_raw_command("Emulation.setFocusEmulationEnabled", show)
        .await
        .ok()?;
    // Best effort: Chrome refuses it while `record_video` records the tab.
    let drawn = hidden
        && target
            .send_raw_command("Page.startScreencast", drawn())
            .await
            .is_ok();
    Some(Shown {
        target: target.clone(),
        hidden,
        drawn,
    })
}

impl Shown {
    /// Whether the browser did not show the page.
    pub(crate) fn was_hidden(&self) -> bool {
        self.hidden
    }

    /// Hides the page again (or takes its focus back), without waiting for
    /// Chrome's answer: a dialog
    /// the action opened blocks the page, which answers the command only
    /// once the dialog closes (#305: the click answered after the 10 s
    /// command timeout). Chrome runs it then. Best effort: a tab the
    /// action closed has nothing to hide.
    pub(crate) fn hide(self) {
        let page = &self.target;
        if self.drawn {
            page.queue_raw_command("Page.stopScreencast", json!({}));
        }
        let hide = json!({"enabled": false});
        page.queue_raw_command("Emulation.setFocusEmulationEnabled", hide);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::cdp_domains::own_world::snippet_of;
    use std::time::Duration;

    /// #305 (Chrome): a page a dialog blocks answers nothing until the
    /// dialog closes; hiding it again does not wait for its answer (the
    /// click opening an alert on a background tab answered after 10 s),
    /// and the command is sent, for Chrome to run once the dialog closes.
    #[tokio::test]
    async fn hiding_a_blocked_page_does_not_wait() {
        use cdp_browser_lite::test_support::mock_devtools::{MockDevTools, MockWsBehavior};
        // Given a page shown for an action that opened a dialog: it
        // answers the hide only after 3 s
        let start = || MockDevTools::start(MockWsBehavior::StayOpen);
        let mock = crate::handler::cdp_domains::tests::on_own_runtime(start);
        mock.respond_with("Emulation.setFocusEmulationEnabled", |params| {
            if params["enabled"] == false {
                std::thread::sleep(Duration::from_secs(3));
            }
            json!({"result": {}})
        });
        let handler = crate::handler::cdp_domains::tests::mock_handler(mock.http_port);
        let target = handler.session(None).await.unwrap().target(None).await;
        let shown = Shown {
            target: target.unwrap(),
            hidden: false,
            drawn: false,
        };
        // When it is hidden again
        let started = std::time::Instant::now();
        shown.hide();
        // Then the call returns at once, and Chrome got the command
        assert!(started.elapsed() < Duration::from_millis(500));
        let sent =
            mock.wait_for_command("Emulation.setFocusEmulationEnabled", Duration::from_secs(2));
        assert_eq!(sent.await.unwrap().params, json!({"enabled": false}));
    }

    /// A hidden page is drawn while the action runs, by a 1 by 1 screencast
    /// that nothing acknowledges (a mouse move waited for its 1 s wake-up),
    /// and the screencast ends with the action, before the page is hidden.
    #[tokio::test]
    async fn a_hidden_page_is_drawn_while_the_action_runs() {
        use crate::handler::cdp_domains::tests::{mock_handler, spawn_recording_mock};
        // Given a hidden page
        let mock = spawn_recording_mock().await;
        mock.respond_with(
            "Runtime.evaluate",
            |_| json!({"result": {"result": {"type": "string", "value": "hidden"}}}),
        );
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let target = session.target(None).await.unwrap();
        // When it is shown for an action, then hidden again
        shown_if_hidden(&target).await.unwrap().hide();
        let state = &mock.commands_named("Runtime.evaluate")[0].params;
        assert_eq!(snippet_of(state), PAGE_STATE);
        // Then it was shown, drawn, and both undone in the other order
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        let sent = || -> Vec<String> {
            let commands = mock.commands().into_iter();
            let page = commands
                .filter(|c| c.method.contains("Screencast") || c.method.starts_with("Emulation"));
            page.map(|c| format!("{} {}", c.method, c.params)).collect()
        };
        while sent().len() < 4 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            sent(),
            [
                r#"Emulation.setFocusEmulationEnabled {"enabled":true}"#,
                r#"Page.startScreencast {"everyNthFrame":1,"format":"jpeg","maxHeight":1,"maxWidth":1,"quality":0}"#,
                "Page.stopScreencast {}",
                r#"Emulation.setFocusEmulationEnabled {"enabled":false}"#,
            ]
        );
    }
}
