//! Which events of a trace are the profiled page's. Chrome traces the whole
//! browser: the long tasks of a worker or of another tab, and the layouts
//! another tab's scripts forced, were reported as the page's (#446, #453).

use crate::handler::cdp_domains::cdp_target::CdpTarget;
use serde_json::{Value, json};
use std::collections::HashSet;

/// The frames of a tab's page: its main frame, and those that share its main
/// thread. A frame of another origin runs in a process of its own, and its
/// tasks do not block the page, whose `longtask` observer does not see them
/// either.
#[derive(Debug, Default, Clone)]
pub(crate) struct PageFrames {
    /// The main frame, which the marks of the page's own load name.
    main: String,
    ids: HashSet<String>,
}

impl PageFrames {
    /// The frames the page has now, or its main one alone when it cannot answer.
    pub(crate) async fn now(target: &CdpTarget) -> Self {
        let reply = target.send_raw_command("Page.getFrameTree", json!({}));
        let Some(tree) = reply.await.ok().and_then(|reply| reply.result) else {
            return Self::main_of(target);
        };
        let mut frames = Self::default();
        frames.take(&tree["frameTree"]);
        frames
    }

    /// The main frame of the tab's page, whose id is the tab's.
    fn main_of(target: &CdpTarget) -> Self {
        let mut frames = Self::default();
        frames.take(&json!({"frame": {"id": target.tab_target_id()}}));
        frames
    }

    /// The frames the page has as `work` starts, which ends when it does,
    /// however long the page takes to answer: a profile that waited for one its
    /// scripts kept busy, or on its way to a server, measured more than it was
    /// asked to. Its main frame alone when it did not answer by then.
    pub(crate) async fn during(target: &CdpTarget, work: impl Future<Output = ()>) -> Self {
        let mut work = std::pin::pin!(work);
        tokio::select! {
            // In this order: `work` may load another page.
            biased;
            frames = Self::now(target) => {
                work.await;
                frames
            }
            () = &mut work => Self::main_of(target),
        }
    }

    /// Takes the frame of a `FrameTree` and those under it; the first one
    /// ever taken is the main frame.
    fn take(&mut self, tree: &Value) {
        if let Some(id) = tree["frame"]["id"].as_str() {
            if self.main.is_empty() {
                self.main = id.to_string();
            }
            self.ids.insert(id.to_string());
        }
        for child in tree["childFrames"].as_array().into_iter().flatten() {
            self.take(child);
        }
    }

    /// Adds the frames the page has `later`.
    pub(crate) fn add(&mut self, later: Self) {
        if self.main.is_empty() {
            self.main = later.main;
        }
        self.ids.extend(later.ids);
    }

    /// Adds the page's frames that loaded during `events`: one may be gone by
    /// the end of the trace.
    pub(crate) fn add_loaded(&mut self, events: &[Value]) {
        let loads = events.iter().filter(|ev| ev["name"] == "CommitLoad");
        let own = loads.filter(|ev| ev["args"]["data"]["page"] == self.main.as_str());
        let ids = own.filter_map(|ev| ev["args"]["data"]["frame"].as_str());
        self.ids.extend(ids.map(str::to_string));
    }

    /// When the page last showed a document in `events` (µs), if it did. Its
    /// marks come after: Chrome 158 has an empty one first, which fires a
    /// `DOMContentLoaded` of its own, and which was the page's when a dialog
    /// held that one (#455).
    pub(crate) fn shown_at(&self, events: &[Value]) -> Option<f64> {
        let loads = events.iter().filter(|ev| ev["name"] == "CommitLoad");
        let own = loads.filter(|ev| ev["args"]["data"]["frame"] == self.main.as_str());
        own.filter_map(|ev| ev["ts"].as_f64())
            .max_by(f64::total_cmp)
    }

    /// The main frame's id, empty when the page did not say.
    pub(crate) fn main(&self) -> &str {
        &self.main
    }

    /// The events of the page: those that name one of its frames, and those
    /// that name none on the thread that runs them (a worker's name none, on
    /// a thread of its own). A popup may share that thread: its frames tell
    /// it apart.
    pub(crate) fn events<'a>(&self, events: &'a [Value]) -> Vec<&'a Value> {
        let own = |ev: &&Value| frame_of(ev).is_some_and(|id| self.ids.contains(id));
        let threads: HashSet<_> = events.iter().filter(own).map(thread_of).collect();
        let named = |ev: &&Value| match frame_of(ev) {
            Some(id) => self.ids.contains(id),
            None => threads.contains(&thread_of(ev)),
        };
        events.iter().filter(named).collect()
    }
}

#[cfg(test)]
impl From<&str> for PageFrames {
    /// A page with the main frame `id` alone.
    fn from(id: &str) -> Self {
        let mut frames = Self::default();
        frames.take(&json!({"frame": {"id": id}}));
        frames
    }
}

/// The process and thread of a trace event.
pub(crate) fn thread_of(ev: &Value) -> (Option<u64>, Option<u64>) {
    (ev["pid"].as_u64(), ev["tid"].as_u64())
}

/// The frame a trace event names: a mark in `args.frame`, a script's call in
/// `args.data.frame`, a layout in `args.beginData.frame`.
fn frame_of(ev: &Value) -> Option<&str> {
    let args = &ev["args"];
    let places = [
        &args["frame"],
        &args["data"]["frame"],
        &args["beginData"]["frame"],
    ];
    let mut named = places.into_iter().filter_map(Value::as_str);
    named.find(|id| !id.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An event `name` of the thread `at`, naming a frame at `place`.
    fn event(name: &str, at: (u64, u64), place: &str, frame: &str) -> Value {
        let args = match place {
            "frame" => json!({"frame": frame}),
            "" => json!({}),
            place => json!({place: {"frame": frame}}),
        };
        json!({"name": name, "pid": at.0, "tid": at.1, "args": args})
    }

    /// #446, #453: the page's events are those of its frames, wherever they
    /// name them, and those without one on the thread that runs them; not a
    /// worker's, another tab's, nor those of a popup on the same thread.
    #[test]
    fn a_pages_events_are_its_frames() {
        // Given the trace of a page `F` with an iframe `I` on the thread 1 of
        // the process 7
        let mut frames = PageFrames::default();
        let tree = json!({"frame": {"id": "F"}, "childFrames": [{"frame": {"id": "I"}}]});
        frames.take(&tree);
        let events = [
            event("firstContentfulPaint", (7, 1), "frame", "F"),
            event("FunctionCall", (7, 1), "data", "I"),
            event("Layout", (7, 1), "beginData", "F"),
            event("RunTask", (7, 1), "", ""),
            event("FunctionCall", (7, 2), "", ""),
            event("FunctionCall", (7, 1), "data", "POPUP"),
            event("FunctionCall", (8, 1), "data", "OTHER"),
            event("RunTask", (8, 1), "", ""),
        ];
        // When its events are picked, Then the first four are
        assert_eq!(
            frames.events(&events),
            events.iter().take(4).collect::<Vec<_>>()
        );
        assert_eq!(frames.main(), "F");
        // And a page that could not say has none
        assert!(PageFrames::default().events(&events).is_empty());
    }

    /// The frames are asked for while the page is profiled, which takes what it
    /// was asked to whether they come or not: a page on its way to a server that
    /// did not answer was profiled for 10 s, and none of it was the page's.
    #[tokio::test]
    async fn a_silent_page_is_profiled_no_longer() {
        use crate::handler::cdp_domains::tests::{mock_handler, on_own_runtime, register_tab_on};
        use cdp_browser_lite::test_support::mock_devtools::{MockDevTools, MockWsBehavior};
        use std::time::{Duration, Instant};
        let tree_after = |ms: u64| {
            move |_: &Value| {
                std::thread::sleep(Duration::from_millis(ms));
                json!({"frameTree": {"frame": {"id": "F"}}})
            }
        };
        for (ms, main) in [(0, "F"), (1500, "T-page-1")] {
            // Given a tab whose page answers at once, or after 1.5 s
            let mock = on_own_runtime(move || async move {
                let mock = MockDevTools::start(MockWsBehavior::StayOpen).await;
                mock.respond_with("Page.getFrameTree", tree_after(ms));
                mock
            });
            let handler = mock_handler(mock.http_port);
            let session = handler.session(None).await.unwrap();
            register_tab_on(&session, mock.http_port).await;
            let target = session.target(None).await.unwrap();
            // When something is done for 300 ms
            let started = Instant::now();
            let work = tokio::time::sleep(Duration::from_millis(300));
            let frames = PageFrames::during(&target, work).await;
            // Then that is how long it takes, and the page's main frame is known
            let took = started.elapsed().as_millis();
            assert!((300..1200).contains(&took), "{took} ms");
            assert_eq!(frames.main(), main);
        }
    }

    /// An iframe that loaded during the trace is the page's though it was
    /// gone by its end, and one the page had before it too.
    #[test]
    fn frames_gone_by_the_end_are_the_pages() {
        // Given a page that had the iframe `OLD` and then shows `F` alone
        let mut frames = PageFrames::from("F");
        frames.ids.insert("OLD".into());
        let load = |frame: &str, page: &str| json!({"name": "CommitLoad", "pid": 7, "tid": 1, "args": {"data": {"frame": frame, "page": page}}});
        // When the trace tells of a load in it, and of one in another page
        let events = [load("NEW", "F"), load("NOT", "G")];
        frames.add(PageFrames::from("F"));
        frames.add_loaded(&events);
        // Then the three are its frames
        let ids: HashSet<String> = ["F", "OLD", "NEW"].map(String::from).into();
        assert_eq!(frames.ids, ids);
        // And a page that only answered at the end is known by that
        let mut late = PageFrames::default();
        late.add(PageFrames::from("F"));
        late.add_loaded(&events);
        assert_eq!(late.main(), "F");
        assert!(late.ids.contains("NEW") && !late.ids.contains("NOT"));
    }
}
