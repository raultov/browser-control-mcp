//! The frames a history move takes on Chrome (see `handler::frame_moves`).
//!
//! Chrome tells of each before it answers the move, the tab's own page too
//! (`Page.frameStartedNavigating`, with a `navigationType` of the history),
//! and once when it stops loading, however that ends: its page loaded, it got
//! none, or it went on to another (measured on Chrome 158). It tells so in the
//! session of the frame: the tab's, or that of its own for a frame of another
//! origin.

use crate::handler::cdp_domains::cdp_target::CdpTarget;
use crate::handler::frame_moves::{Does, FrameEvents, FrameMoves, FrameTold};
use cdp_browser_lite::WsResponse;
use serde_json::Value;
use tokio_stream::StreamExt;

/// Those of the tab of `target` from now on, its page one of them.
pub(super) async fn of(target: &CdpTarget) -> FrameMoves<impl FrameEvents> {
    let sessions = target.sessions().await;
    let events = target.on_domain_of_all("Page");
    FrameMoves::told_by(events.filter_map(move |event| told(event.ok()?, &sessions)))
}

/// What `event` tells of a frame. One goes when a history move takes it in one
/// of `sessions`, the tab's: a frame that goes somewhere by itself does not.
/// What becomes of it is told by any session: a frame that goes to another
/// origin, or back from one, gets another.
fn told(event: WsResponse, sessions: &[String]) -> Option<FrameTold> {
    let (method, params) = (event.method?, event.params?);
    let text = |at: &str| params.pointer(at).and_then(Value::as_str);
    let ours = event.session_id.is_some_and(|own| sessions.contains(&own));
    let (frame, does) = match method.as_str() {
        "Page.frameStartedNavigating" => {
            let url = text("/url")?.to_string();
            let goes = match text("/navigationType")? {
                "historyDifferentDocument" => Does::Goes(url),
                "historySameDocument" => Does::Moves(url),
                _ => return None,
            };
            (text("/frameId")?, ours.then_some(goes)?)
        }
        "Page.frameNavigated" => (text("/frame/id")?, Does::Shows),
        "Page.frameStoppedLoading" => (text("/frameId")?, Does::Stops),
        _ => return None,
    };
    let frame = frame.to_string();
    Some(FrameTold { frame, does })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::cdp_domains::tests::make_event;
    use serde_json::json;

    /// #427: a frame goes when a history move takes it, in a session of the
    /// tab: not one of another tab, nor one that goes somewhere by itself. It
    /// shows its page and stops in whichever session it is by then. The page
    /// it leaves may give itself another URL meanwhile: it shows no other.
    #[test]
    fn what_chrome_tells_of_a_frame_is_read() {
        let goes = |how: &str| {
            let params = json!({"frameId": "F2", "url": "http://a/1", "navigationType": how});
            make_event("Page.frameStartedNavigating", params)
        };
        let of = |method: &str, params: Value| make_event(method, params);
        let went = Some(Does::Goes("http://a/1".into()));
        let moved = Some(Does::Moves("http://a/1".into()));
        for (event, session, does) in [
            (goes("historyDifferentDocument"), "S1", went),
            (goes("historySameDocument"), "S2", moved),
            (goes("historyDifferentDocument"), "S9", None),
            (goes("differentDocument"), "S1", None),
            (
                of("Page.frameNavigated", json!({"frame": {"id": "F2"}})),
                "S9",
                Some(Does::Shows),
            ),
            (
                of("Page.navigatedWithinDocument", json!({"frameId": "F2"})),
                "S1",
                None,
            ),
            (
                of("Page.frameStoppedLoading", json!({"frameId": "F2"})),
                "S9",
                Some(Does::Stops),
            ),
            (
                of("Page.frameStartedLoading", json!({"frameId": "F2"})),
                "S1",
                None,
            ),
        ] {
            let method = event.method.clone();
            let session_id = Some(session.to_string());
            let event = WsResponse {
                session_id,
                ..event
            };
            let told = told(event, &["S1".to_string(), "S2".to_string()]);
            let frame = "F2".to_string();
            let expected = does.map(|does| FrameTold { frame, does });
            assert_eq!(told, expected, "{method:?} in {session}");
        }
    }
}
