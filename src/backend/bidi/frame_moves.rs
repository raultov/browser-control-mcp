//! The frames a history move takes on Firefox (see `handler::frame_moves`).
//!
//! Firefox answers a move of a frame once the frame shows its page, loaded or
//! not. It looks 1 s for that, and then answers that the history was not
//! updated: the frame gets to its page all the same once its server answers,
//! and stays when that gives none (a 204, a download). A frame is a browsing
//! context of its own, whose events tell where it goes.
//!
//! A move takes the page or a frame of it, not both. Frames go as well when it
//! takes the page: those of one Firefox kept (its back-forward cache) come back
//! with it and tell nothing more, and one moved within itself may add some (its
//! `popstate` handler). Firefox tells of the page first (measured on Firefox
//! 162), so a frame that goes after it is none of the move's.

use super::documents::ABORTED;
use super::page::{command, lists_context, whether_loaded};
use crate::handler::frame_moves::{Does, FrameEvents, FrameMoves, FrameTold};
use crate::handler::page_wait::{POLL, holds_before};
use bidi_browser_lite::{Tab, WsResponse};
use serde_json::{Value, json};
use tokio::time::Instant;
use tokio_stream::StreamExt;

/// Those of every tab from now on, the page of `tab` left out: Firefox does
/// not say whose a frame is ([`keep_own`]).
pub(super) fn from(tab: &Tab) -> FrameMoves<impl FrameEvents + use<>> {
    let page = tab.context_id().to_string();
    let events = tab.client().on_module("");
    let mut page_moves = false;
    FrameMoves::told_by(events.filter_map(move |event| {
        let event = event.ok()?;
        page_moves |= moves(&event, &page);
        told(&event, &page, page_moves)
    }))
}

/// Whether `event` tells that the page of the context `page` moves: to
/// another, or within itself.
fn moves(event: &WsResponse, page: &str) -> bool {
    let of_page = event.params.as_ref().is_some_and(|p| p["context"] == page);
    let tells = [
        "browsingContext.navigationStarted",
        "browsingContext.historyUpdated",
        "browsingContext.fragmentNavigated",
    ];
    of_page
        && tells
            .iter()
            .any(|told| event.method.as_deref() == Some(told))
}

/// What `event` tells of a frame, not of the page of the context `page`,
/// which told by then that it moves or not (`page_moves`).
fn told(event: &WsResponse, page: &str, page_moves: bool) -> Option<FrameTold> {
    let params = event.params.as_ref()?;
    let text = |key: &str| params.get(key).and_then(Value::as_str);
    let frame = text("context").filter(|frame| *frame != page)?.to_string();
    let does = match event.method.as_deref()? {
        "browsingContext.navigationStarted" if page_moves => Does::Leaves,
        "browsingContext.navigationStarted" => Does::Goes(text("url")?.to_string()),
        "browsingContext.navigationCommitted" => Does::Shows,
        "browsingContext.load"
        | "browsingContext.downloadWillBegin"
        | "browsingContext.contextDestroyed" => Does::Stops,
        // Its document (a 204), not one of what its page asks for.
        "network.fetchError" if text("errorText") == Some(ABORTED) => {
            text("navigation").map(|_| Does::Stops)?
        }
        _ => return None,
    };
    Some(FrameTold { frame, does })
}

/// Leaves of `frames` those the move of `tab`, at the URL `before` until then,
/// took; whether one went. None did when it took the fragment of the page's URL
/// away: Firefox does not tell that the page moved.
pub(super) async fn keep_own<E: FrameEvents>(
    tab: &Tab,
    frames: &mut FrameMoves<E>,
    before: Option<&str>,
) -> bool {
    if frames.any() {
        let root = json!({"root": tab.context_id()});
        let tree = command(tab, "browsingContext.getTree", root).await;
        let tree = tree.unwrap_or_default();
        let now = tree.pointer("/contexts/0/url").and_then(Value::as_str);
        let there = before.and_then(|before| before.split_once('#'));
        let page_moved = there.is_some_and(|(page, _)| now == Some(page));
        frames.retain(|frame| !page_moved && lists_context(&tree, frame));
    }
    frames.any()
}

/// Waits, until `deadline`, for the page `frame` shows to say that it has
/// loaded: Firefox tells nothing of one that called `window.stop()`. One that
/// is left for another says nothing, and the other is asked.
pub(super) async fn loads(tab: &Tab, frame: String, deadline: Instant) {
    let ask = json!({
        "expression": crate::util::js::LOADED,
        "target": super::page::own_world(&frame),
        "awaitPromise": true,
        "resultOwnership": "none",
    });
    let says = async || whether_loaded(tab.send_raw_command("script.evaluate", &ask).await);
    while !holds_before(deadline, says).await {
        tokio::time::sleep(POLL).await;
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support as ts;
    use super::super::tools::navigate;
    use super::*;
    use bidi_browser_lite::test_support::MockFirefox;
    use std::time::Duration;

    const PAGE: &str = "http://127.0.0.1:8/page";
    const FRAMED: &str = "http://127.0.0.1:8/framed";

    /// What Firefox tells of the frame `ctx-f` of the tab `ctx-0`.
    fn of_frame(method: &str, more: Value) -> (String, Value) {
        let mut params = json!({"context": "ctx-f", "navigation": "n5", "url": FRAMED});
        for (key, value) in more.as_object().into_iter().flatten() {
            params[key] = value.clone();
        }
        (method.to_string(), params)
    }

    fn event((method, params): &(String, Value)) -> WsResponse {
        WsResponse {
            method: Some(method.clone()),
            params: Some(params.clone()),
            ..Default::default()
        }
    }

    /// #427 (Firefox): what the events of a frame's context say of it: one of
    /// its document given up is the end, one of what its page asks for is not.
    #[test]
    fn what_firefox_tells_of_a_frame_is_read() {
        let browsing = |event: &str| of_frame(&format!("browsingContext.{event}"), json!({}));
        let fails = |more: Value| of_frame("network.fetchError", more);
        for (told_of, does) in [
            (
                browsing("navigationStarted"),
                Some(Does::Goes(FRAMED.into())),
            ),
            (browsing("navigationCommitted"), Some(Does::Shows)),
            (browsing("load"), Some(Does::Stops)),
            (browsing("downloadWillBegin"), Some(Does::Stops)),
            (browsing("contextDestroyed"), Some(Does::Stops)),
            (fails(json!({"errorText": ABORTED})), Some(Does::Stops)),
            (
                fails(json!({"errorText": ABORTED, "navigation": null})),
                None,
            ),
            // Its page for the failure is shown.
            (fails(json!({"errorText": "NS_ERROR_NET_RESET"})), None),
            (browsing("domContentLoaded"), None),
        ] {
            let frame = "ctx-f".to_string();
            let expected = does.map(|does| FrameTold { frame, does });
            let event = event(&told_of);
            assert_eq!(told(&event, "ctx-0", false), expected, "{told_of:?}");
            // And the page of the tab is no frame
            assert_eq!(told(&event, "ctx-f", false), None);
        }
    }

    /// A Firefox that answers a history move with `answer`, whose tab, at the
    /// URL `before` until then, holds the frame `ctx-f`; each says that it has
    /// loaded, the frame the third time it is asked.
    async fn firefox_answering(answer: Value, before: &'static str) -> MockFirefox {
        let mock = MockFirefox::start(false).await.unwrap();
        let bidi = mock.bidi();
        let (moves, moved) = tokio::sync::watch::channel(false);
        bidi.respond_with("browsingContext.traverseHistory", move |_| {
            moves.send_replace(true);
            answer.clone()
        });
        bidi.respond_with("browsingContext.getTree", move |_| {
            let url = if *moved.borrow() { PAGE } else { before };
            let frame = json!({"context": "ctx-f", "url": FRAMED, "children": []});
            json!({"contexts": [{"context": "ctx-0", "url": url, "children": [frame]}]})
        });
        let asked = std::sync::atomic::AtomicUsize::new(0);
        bidi.respond_with("script.evaluate", move |params| {
            let of_frame = params["target"]["context"] == "ctx-f";
            let before = |_| asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let loaded = !of_frame || before(()) >= 2;
            ts::evaluate_success(ts::remote(&json!(loaded)))
        });
        mock
    }

    /// Moves back on `mock`, whose Firefox tells `told` by its answer, and
    /// `later` 300 ms after it; what the tool says, and how long it took.
    async fn back(
        mock: &MockFirefox,
        told: Vec<(String, Value)>,
        later: Vec<(String, Value)>,
    ) -> (String, Duration) {
        let handler = ts::started(mock).await;
        let bidi = mock.bidi();
        let tells = async {
            let moved = bidi.wait_for_command("browsingContext.traverseHistory", ts::WAIT);
            moved.await.unwrap();
            for (method, params) in told {
                bidi.emit(&method, params);
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
            for (method, params) in later {
                bidi.emit(&method, params);
            }
        };
        let start = std::time::Instant::now();
        let call = ts::call("navigate", json!({"history": "back"}));
        let moving = async {
            let reply = navigate(call, &handler).await;
            (reply, start.elapsed())
        };
        let ((reply, waited), ()) = tokio::join!(moving, tells);
        let said = reply.as_ref().map_or_else(ToString::to_string, ts::text);
        ts::stop(&handler).await;
        (said, waited)
    }

    /// #427 (Firefox): a move of a frame whose server takes over 1 s ends once
    /// the frame has loaded its page, as a faster one: Firefox answers then
    /// that the history was not updated, and the call failed, with the frame
    /// at its page a moment later. One whose entry has no page now fails, and
    /// so does one in which no frame of the tab went.
    #[tokio::test]
    async fn a_move_of_a_slow_frame_ends_with_the_frame() {
        let gives_up = json!({"type": "error", "error": "timeout", "message": "History was not updated for index \"1\" after 1000 ms"});
        let done = json!({"type": "success", "result": {}});
        let browsing = |event: &str| of_frame(&format!("browsingContext.{event}"), json!({}));
        let started = || vec![browsing("navigationStarted")];
        let shown = || vec![browsing("navigationCommitted"), browsing("load")];
        let aborted = || {
            vec![of_frame(
                "network.fetchError",
                json!({"errorText": ABORTED}),
            )]
        };
        let elsewhere = || {
            vec![of_frame(
                "browsingContext.navigationStarted",
                json!({"context": "ctx-9"}),
            )]
        };
        let went = format!("Went back to {PAGE}.");
        for (answer, told, later, expected) in [
            (&gives_up, started(), shown(), &*went),
            // Shown, and it says that it has loaded: it stopped itself.
            (&gives_up, started(), shown()[..1].to_vec(), &went),
            (&done, [started(), shown()].concat(), vec![], &went),
            (
                &gives_up,
                started(),
                aborted(),
                "nothing moved (http://127.0.0.1:8/framed)",
            ),
            // The history moved: what a frame does by itself fails nothing.
            (&done, started(), aborted(), &went),
            (&gives_up, elsewhere(), vec![], "History was not updated"),
        ] {
            // Given a Firefox that answers so, and what becomes of its frame
            let mock = firefox_answering(answer.clone(), PAGE).await;
            // When the tab moves back
            let waits = !later.is_empty();
            let (said, waited) = back(&mock, told.clone(), later.clone()).await;
            // Then the reply is of the page, or why nothing moved, by then
            assert!(said.contains(expected), "{told:?}, {later:?}: {said}");
            assert!(!said.contains("notes"), "{said}");
            let at_least = Duration::from_millis(if waits { 300 } else { 0 });
            assert!(
                waited >= at_least && waited < Duration::from_secs(3),
                "{waited:?}"
            );
        }
    }

    /// #427 (Firefox): a frame that goes once the page itself has is not one
    /// the move takes: a page Firefox kept comes back with its frames, and one
    /// moved within itself may add one (its `popstate` handler). Firefox tells
    /// of the page first, but when the move takes a fragment away: the URL
    /// alone says so. The call waited for such a frame, up to 30 s. One that
    /// went before the page gave itself another URL is waited for.
    #[tokio::test]
    async fn a_frame_that_goes_after_the_page_is_not_waited_for() {
        let of_page = |event: &str| {
            let page = json!({"context": "ctx-0", "url": PAGE});
            of_frame(&format!("browsingContext.{event}"), page)
        };
        let of_frame = |event: &str| of_frame(&format!("browsingContext.{event}"), json!({}));
        let goes = || of_frame("navigationStarted");
        let shown = vec![of_frame("navigationCommitted"), of_frame("load")];
        for (before, told, later) in [
            (PAGE, vec![of_page("navigationStarted"), goes()], vec![]),
            (PAGE, vec![of_page("historyUpdated"), goes()], vec![]),
            (PAGE, vec![of_page("fragmentNavigated"), goes()], vec![]),
            ("http://127.0.0.1:8/page#there", vec![goes()], vec![]),
            (PAGE, vec![goes(), of_page("historyUpdated")], shown),
        ] {
            // Given a move that Firefox tells so
            let done = json!({"type": "success", "result": {}});
            let mock = firefox_answering(done, before).await;
            // When the tab moves back
            let (said, waited) = back(&mock, told.clone(), later.clone()).await;
            // Then the frame is waited for if it is the one the move takes
            assert!(said.contains(&format!("Went back to {PAGE}.")), "{said}");
            assert!(!said.contains("notes"), "{told:?}: {said}");
            let least = if later.is_empty() { 0 } else { 300 };
            let least = Duration::from_millis(least);
            assert!(waited >= least, "{told:?}: {waited:?}");
            assert!(waited < Duration::from_secs(3), "{told:?}: {waited:?}");
        }
    }
}
