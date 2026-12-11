//! Input on a Chrome tab in the background (#298). Chrome holds a mouse
//! move for a page until the page draws a frame, and a hidden page draws
//! none: the move's `Input.dispatchMouseEvent` answered after 5 s
//! (measured on Chrome 158), so a click or a hover on a tab in the
//! background took 5 to 7 s. While an input action runs on a hidden page,
//! `Emulation.setFocusEmulationEnabled` shows the page to itself (Chrome
//! then draws it, and the move answers at once), and hides it again after:
//! the browser keeps showing the tab it showed.

use crate::handler::cdp_domains::cdp_target::CdpTarget;
use serde_json::json;

/// A hidden page shown while an input action runs on it.
pub(crate) struct Shown(CdpTarget);

/// Shows the page of `target` to itself when it is hidden (its tab in the
/// background, or its window minimized); `None` when it was shown, or
/// could not be: there is nothing to hide again then.
pub(crate) async fn shown_if_hidden(target: &CdpTarget) -> Option<Shown> {
    if !crate::handler::cdp_domains::page::capture_screenshot::hidden(target).await {
        return None;
    }
    let show = json!({"enabled": true});
    target
        .send_raw_command("Emulation.setFocusEmulationEnabled", show)
        .await
        .ok()?;
    Some(Shown(target.clone()))
}

impl Shown {
    /// Hides the page again, without waiting for Chrome's answer: a dialog
    /// the action opened blocks the page, which answers the command only
    /// once the dialog closes (#305: the click answered after the 10 s
    /// command timeout). Chrome runs it then. Best effort: a tab the
    /// action closed has nothing to hide.
    pub(crate) fn hide(self) {
        let hide = json!({"enabled": false});
        self.0
            .queue_raw_command("Emulation.setFocusEmulationEnabled", hide);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
        let shown = Shown(target.unwrap());
        // When it is hidden again
        let started = std::time::Instant::now();
        shown.hide();
        // Then the call returns at once, and Chrome got the command
        assert!(started.elapsed() < Duration::from_millis(500));
        let sent =
            mock.wait_for_command("Emulation.setFocusEmulationEnabled", Duration::from_secs(2));
        assert_eq!(sent.await.unwrap().params, json!({"enabled": false}));
    }
}
