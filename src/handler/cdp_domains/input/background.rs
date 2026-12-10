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
    /// Hides the page again. Best effort: a tab the action closed has
    /// nothing to hide.
    pub(crate) async fn hide(self) {
        let hide = json!({"enabled": false});
        let _ = self
            .0
            .send_raw_command("Emulation.setFocusEmulationEnabled", hide)
            .await;
    }
}
