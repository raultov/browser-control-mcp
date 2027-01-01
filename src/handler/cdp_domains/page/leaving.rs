//! A Chrome tab on its way to another page, whose server has not answered.
//!
//! From when a tab starts a navigation until its server answers, Chrome holds
//! what any session asks of the page the tab still shows. It hands it on once
//! the navigation is over: to the page that comes, or to the one shown when
//! none does (a 204, a download, `window.stop()`). Measured on Chrome 158, also
//! for a session attached meanwhile, and for a popup that opens at such a
//! server. A tool waited 10 s for each command it sent, then failed naming one
//! of them, and a script given up ran later, in another page (#442). What the
//! browser process answers itself is not held: input, which the page shown
//! gets, captures, printing, the history, the cookies, requests.
//!
//! So does a frame of another origin in a process of its own, for what its own
//! session asks: `snapshot` waited 20 s for one. The page around it answers.
//!
//! So nothing that would be held is sent. While the tab is on its way
//! ([`note_leaving`]), a call first asks the page for nothing ([`ASK`]), which
//! is answered once the page can be asked again, and sends the rest then, or
//! never ([`CdpTarget::page_answers`]). The answer is what counts, not the
//! event that ends a navigation: an event lost, or read late, costs one more
//! question. Only what a call leaves for the tab's next pages (how it pauses)
//! or puts back is left with Chrome ([`CdpTarget::put`]).
//!
//! Chrome runs what it held as soon as the page that comes has a document,
//! before any of it is parsed: `snapshot` gave it without an element, and
//! `evaluate_js` ran with no `document.body` (#450, #451). So a page that has
//! just come is waited for a moment more ([`PARSED`]).
//!
//! [`CdpTarget::page_answers`]: crate::handler::cdp_domains::cdp_target::CdpTarget::page_answers
//! [`CdpTarget::put`]: crate::handler::cdp_domains::cdp_target::CdpTarget::put

use crate::handler::cdp_domains::cdp_target::CdpTarget;
use crate::handler::dialogs::DialogState;
use cdp_browser_lite::WsResponse;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio::time::Instant;

/// How long a call waits for the page to come, from when the tab left: as long
/// as the protocol client gives one command.
pub(crate) const WAIT: Duration = Duration::from_secs(10);

/// How long it waits on a tab that left longer ago: for the answer of a page
/// that came by now.
pub(crate) const LEAST: Duration = Duration::from_millis(250);

/// How long a call waits, from when a page came, for it to be parsed: one that
/// takes longer (a script it waits for) is read as far as it got.
pub(crate) const PARSED: Duration = Duration::from_secs(1);

/// How long a question no page answered stands for those after it: a call that
/// sends one command per element, or per response, waited [`LEAST`] for each.
const SILENCE: Duration = Duration::from_secs(1);

/// A question that does nothing, whichever page answers it: whether it is
/// parsed yet, which [`PARSING`] says that it is not.
pub(crate) const ASK: &str = concat!(
    "(() => { ",
    crate::util::js::native!(),
    " return native(document, 'readyState'); })()"
);

/// The state of a document that is still being parsed.
pub(crate) const PARSING: &str = "loading";

/// The domains of whose commands Chrome holds some, or all.
const HELD_DOMAINS: [&str; 10] = [
    "CSS.",
    "DOM.",
    "DOMSnapshot.",
    "Emulation.",
    "HeapProfiler.",
    "Memory.",
    "Network.",
    "Profiler.",
    "Runtime.",
    "WebMCP.",
];

/// The commands of other domains it holds.
const HELD_COMMANDS: [&str; 17] = [
    "Debugger.disable",
    "Debugger.enable",
    "Debugger.evaluateOnCallFrame",
    "Debugger.setAsyncCallStackDepth",
    "Debugger.setBlackboxPatterns",
    "Debugger.setPauseOnExceptions",
    "Debugger.setSkipAllPauses",
    "Debugger.stepInto",
    "Debugger.stepOut",
    "Debugger.stepOver",
    "Page.addScriptToEvaluateOnNewDocument",
    "Page.createIsolatedWorld",
    "Page.getFrameTree",
    "Page.getLayoutMetrics",
    "Page.removeScriptToEvaluateOnNewDocument",
    "Page.setInterceptFileChooserDialog",
    "Performance.enable",
];

/// Whether Chrome holds `method` for a tab on its way to another page, among
/// those the page answers (measured one by one on Chrome 158; one it does not
/// know of is sent).
pub(crate) fn holds(method: &str) -> bool {
    HELD_COMMANDS.contains(&method) || HELD_DOMAINS.iter().any(|d| method.starts_with(d))
}

/// What shows the page that is left.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Shown {
    /// A tab.
    Tab,
    /// A frame of another origin, with a session of its own.
    Frame,
}

impl Shown {
    /// How what is said of one on its way starts.
    const fn on_its_way(self) -> &'static str {
        match self {
            Self::Tab => "The tab is on its way to ",
            Self::Frame => "The frame is on its way to ",
        }
    }

    /// What an agent does about it.
    const fn advice(self) -> &'static str {
        match self {
            Self::Tab => {
                "Call wait_for to wait for the new page, reload to stay on this one, or navigate to go elsewhere."
            }
            Self::Frame => {
                "Call wait_for with a selector inside it to wait for its new page, or reload to load the page around it again."
            }
        }
    }
}

/// Whether `message` says where a tab, or a frame, is on its way to.
pub(crate) fn tells(message: &str) -> bool {
    [Shown::Tab, Shown::Frame]
        .iter()
        .any(|shown| message.contains(shown.on_its_way()))
}

/// Where a tab, or a frame, goes that has not got there.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Leaving {
    /// What goes there.
    shown: Shown,
    /// The URL whose server has not answered.
    url: String,
    /// When the tab started for it.
    since: Instant,
    /// When a question last got no answer.
    silent: Option<Instant>,
}

/// Most characters of the URL a reply gives.
const URL_CHARS: usize = 300;

impl Leaving {
    /// `shown` for `url`, from now on.
    pub(crate) fn to(shown: Shown, url: &str) -> Self {
        Self {
            shown,
            url: url.to_string(),
            since: Instant::now(),
            silent: None,
        }
    }

    /// Whether `other` is of the same navigation.
    pub(crate) fn is(&self, other: &Self) -> bool {
        self.since == other.since && self.url == other.url
    }

    /// How long it has been on its way.
    pub(crate) fn elapsed(&self) -> Duration {
        self.since.elapsed()
    }

    /// Until when a call that asks the page now waits for it: not at all when
    /// another question has just got no answer.
    pub(crate) fn until(&self) -> Instant {
        let (now, first) = (Instant::now(), self.since + WAIT);
        let silent = self.silent.is_some_and(|at| at.elapsed() < SILENCE);
        match now < first {
            true => first,
            false if silent => now,
            false => now + LEAST,
        }
    }

    /// Keeps that a question got no answer.
    pub(crate) fn unanswered(&mut self) {
        self.silent = Some(Instant::now());
    }

    /// Has the next question asked, though one just got no answer.
    pub(crate) fn may_answer(&mut self) {
        self.silent = None;
    }

    /// Where it goes, and since when.
    fn told(&self) -> String {
        let way = self.shown.on_its_way();
        let url = crate::util::text::capped(&self.url, URL_CHARS);
        let waited = self.elapsed().as_secs_f64();
        format!("{way}{url}, which has not answered for {waited:.1} s")
    }

    /// The error of `call`, which was not sent.
    pub(crate) fn unsent(&self, call: &str) -> String {
        format!(
            "{}, and until it does Chrome runs nothing in the page it still shows: {call} was not run. {}",
            self.told(),
            self.shown.advice()
        )
    }

    /// What explains a call that went without the page, or stopped waiting.
    pub(crate) fn note(&self) -> String {
        format!("{}. {}", self.told(), self.shown.advice())
    }

    /// What a call that stopped it on its way says when it then fails.
    pub(crate) fn given_up(&self) -> String {
        let url = crate::util::text::capped(&self.url, URL_CHARS);
        format!("The call stopped the tab on its way to {url}: it stays on the page it shows.")
    }

    /// `error` with [`Self::note`], unless it says so already.
    pub(crate) fn explaining(&self, error: String) -> String {
        match tells(&error) {
            true => error,
            false => format!("{error} {}", self.note()),
        }
    }
}

/// Keeps in `state` whether the tab whose top frame is `top`, or the frame
/// `top`, is on its way to another page, as `event`, one of the `Page` events
/// of its session, tells: it started for one (not for a place within the page
/// it shows), or shows a page, or stopped. Its page still loading does not
/// count as stopped (measured on Chrome 158). And whether the page it shows
/// has just come, and is not parsed yet.
pub(crate) async fn note_leaving(
    event: &WsResponse,
    (shown, top): (Shown, Option<&str>),
    state: &Mutex<DialogState>,
) {
    let (Some(method), Some(params)) = (event.method.as_deref(), event.params.as_ref()) else {
        return;
    };
    // It names no frame, as it tells of the session's top one alone.
    if method == "Page.domContentEventFired" {
        state.lock().await.parsing = None;
        return;
    }
    let frame = params.get("frameId").or(params.pointer("/frame/id"));
    if top.is_none() || frame.and_then(Value::as_str) != top {
        return;
    }
    let text = |key: &str| params[key].as_str().unwrap_or_default();
    let (leaves, parsing) = match method {
        "Page.frameStartedNavigating" => match text("navigationType") {
            "sameDocument" | "historySameDocument" => return,
            _ => (Some(Leaving::to(shown, text("url"))), None),
        },
        "Page.frameNavigated" => (None, Some(Instant::now())),
        "Page.frameStoppedLoading" => (None, None),
        _ => return,
    };
    let mut state = state.lock().await;
    (state.leaves, state.parsing) = (leaves, parsing);
}

/// Keeps in `page` whether the frame of another origin `frame_id` is on its way
/// to another page, as its session `frame` tells ([`note_leaving`]).
pub(crate) fn watch_frame(
    frame: &CdpTarget,
    frame_id: &str,
    page: Arc<Mutex<DialogState>>,
) -> tokio::task::JoinHandle<()> {
    let frame_id: Arc<str> = frame_id.into();
    let note = move |event: WsResponse, page: Arc<Mutex<DialogState>>| {
        let frame_id = frame_id.clone();
        async move { note_leaving(&event, (Shown::Frame, Some(&frame_id)), &page).await }
    };
    crate::handler::cdp_domains::event_pump::spawn_state_listener(frame, "Page", page, note)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::handler::cdp_domains::tests::{make_event, mock_handler, on_own_runtime, received};
    use cdp_browser_lite::test_support::mock_devtools::{MockDevTools, MockWsBehavior};
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    impl Leaving {
        /// A tab for `url`, whose page has just not answered a question: what
        /// is asked of it is refused at once.
        pub(crate) fn silent(url: &str) -> Self {
            let mut leaving = Self::left(url, 6 * WAIT);
            leaving.unanswered();
            leaving
        }

        /// A tab for `url`, since `ago`.
        pub(crate) fn left(url: &str, ago: Duration) -> Self {
            let mut leaving = Self::to(Shown::Tab, url);
            leaving.since -= ago;
            leaving
        }
    }

    /// #442: a tab is on its way from the event that starts a navigation of
    /// its top frame until it shows a page or stops; not for a place within
    /// its document, nor for a frame of the page.
    #[tokio::test]
    async fn a_tab_is_on_its_way_until_it_shows_a_page_or_stops() {
        let state = Mutex::new(DialogState::default());
        let started = |frame: &str, how: &str| {
            let to = json!({"frameId": frame, "url": "http://b.test/", "navigationType": how});
            make_event("Page.frameStartedNavigating", to)
        };
        let leaves = async |event: WsResponse| {
            note_leaving(&event, (Shown::Tab, Some("T")), &state).await;
            state.lock().await.leaves.clone().map(|leaving| leaving.url)
        };
        for how in ["differentDocument", "reload", "historyDifferentDocument"] {
            let url = Some("http://b.test/".to_string());
            assert_eq!(leaves(started("T", how)).await, url, "{how}");
            // Within its page, or in a frame of it: on its way still
            let frame = json!({"frame": {"id": "F1", "parentId": "T"}});
            assert_eq!(leaves(make_event("Page.frameNavigated", frame)).await, url);
            let stopped = make_event("Page.frameStoppedLoading", json!({"frameId": "F1"}));
            assert_eq!(leaves(stopped).await, url);
            assert_eq!(leaves(started("T", "sameDocument")).await, url);
            // Once it shows a page, or stops, no more
            let (over, params) = match how {
                "reload" => ("Page.frameStoppedLoading", json!({"frameId": "T"})),
                _ => ("Page.frameNavigated", json!({"frame": {"id": "T"}})),
            };
            assert_eq!(leaves(make_event(over, params)).await, None, "{over}");
        }
        assert_eq!(leaves(started("F1", "differentDocument")).await, None);
        assert_eq!(leaves(started("T", "sameDocument")).await, None);
    }

    /// #450, #451: a page is being parsed from when the tab shows it until the
    /// event that says it is parsed, or that its load is over.
    #[tokio::test]
    async fn a_page_that_came_is_parsed_for_a_while() {
        let state = Mutex::new(DialogState::default());
        let parsing = async |method: &str, params: Value| {
            note_leaving(&make_event(method, params), (Shown::Tab, Some("T")), &state).await;
            state.lock().await.parsing.is_some()
        };
        for over in ["Page.domContentEventFired", "Page.frameStoppedLoading"] {
            let page = |id: &str| json!({"frame": {"id": id}});
            assert!(!parsing("Page.frameNavigated", page("F1")).await);
            assert!(parsing("Page.frameNavigated", page("T")).await, "{over}");
            // A frame of it that stops, or goes on, is not the page
            assert!(parsing("Page.frameStoppedLoading", json!({"frameId": "F1"})).await);
            assert!(!parsing(over, json!({"frameId": "T"})).await, "{over}");
        }
    }

    /// #442: a call waits 10 s from when the tab left, and a moment on one
    /// that left before, or not at all right after a question got no answer:
    /// its commands do not wait 10 s each.
    #[tokio::test(start_paused = true)]
    async fn a_call_waits_ten_seconds_from_when_the_tab_left() {
        let mut leaving = Leaving::to(Shown::Tab, "http://b.test/slow");
        let left = |leaving: &Leaving| leaving.until() - Instant::now();
        assert_eq!(left(&leaving), WAIT);
        tokio::time::advance(Duration::from_secs(4)).await;
        // A call with a shorter limit of its own got no answer
        leaving.unanswered();
        assert_eq!(left(&leaving), Duration::from_secs(6));
        tokio::time::advance(Duration::from_secs(60)).await;
        assert_eq!(left(&leaving), LEAST);
        leaving.unanswered();
        assert_eq!(left(&leaving), Duration::ZERO);
        tokio::time::advance(SILENCE).await;
        assert_eq!(left(&leaving), LEAST);
    }

    /// #442: what is said names where the tab goes, for how long, what was not
    /// done and what to do, once.
    #[tokio::test(start_paused = true)]
    async fn the_error_says_where_the_tab_goes() {
        let leaving = Leaving::left("http://b.test/slow", Duration::from_secs(64));
        let way = "The tab is on its way to http://b.test/slow, which has not answered for 64.0 s";
        let advice = Shown::Tab.advice();
        let unsent = leaving.unsent("snapshot");
        assert_eq!(
            unsent,
            format!(
                "{way}, and until it does Chrome runs nothing in the page it still shows: snapshot was not run. {advice}"
            )
        );
        assert_eq!(leaving.explaining(unsent.clone()), unsent);
        let explained = leaving.explaining("Timed out after 500 ms.".to_string());
        assert_eq!(
            explained,
            format!("Timed out after 500 ms. {way}. {advice}")
        );
        // A frame has its own way out; what a page says is no such error
        let frame = Leaving::to(Shown::Frame, "http://pay.test/").note();
        let inside = "http://pay.test/, which has not answered for 0.0 s. Call wait_for with a selector inside it";
        assert!(frame.starts_with(&format!("The frame is on its way to {inside}")));
        assert!(tells(&frame) && !tells("Your parcel is on its way to you"));
        // A URL that is a page over again is cut
        let long = format!("http://b.test/?{}", "x".repeat(9000));
        let long = Leaving::to(Shown::Tab, &long);
        assert!(long.note().chars().count() < 2 * URL_CHARS);
    }

    /// #442: what Chrome holds is what the page alone can answer; it takes
    /// input, a capture, a print and the way out of the page itself.
    #[test]
    fn what_the_browser_process_answers_is_not_held() {
        for method in [
            "Runtime.evaluate",
            "Runtime.callFunctionOn",
            "DOM.describeNode",
            "DOM.setFileInputFiles",
            "DOMSnapshot.captureSnapshot",
            "CSS.enable",
            "Emulation.setDeviceMetricsOverride",
            "Network.emulateNetworkConditions",
            "Memory.getDOMCounters",
            "WebMCP.invokeTool",
            "Page.getLayoutMetrics",
            "Page.addScriptToEvaluateOnNewDocument",
            "Debugger.evaluateOnCallFrame",
            "Debugger.setBlackboxPatterns",
            "Debugger.setPauseOnExceptions",
            "Debugger.stepOver",
        ] {
            assert!(holds(method), "{method}");
        }
        for method in [
            "Input.dispatchMouseEvent",
            "Input.dispatchKeyEvent",
            "Page.captureScreenshot",
            "Page.printToPDF",
            "Page.navigate",
            "Page.reload",
            "Page.stopLoading",
            "Performance.getMetrics",
            "Debugger.getScriptSource",
            "Debugger.resume",
            "Debugger.setBreakpointByUrl",
            "WebAuthn.addVirtualAuthenticator",
        ] {
            assert!(!holds(method), "{method}");
        }
    }

    /// A page's answer, once `held` is not set.
    fn once_released(held: &AtomicBool) -> Value {
        while held.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
        json!({"result": {"result": {"type": "number", "value": 0}}})
    }

    /// A tab of a Chrome whose page answers nothing while `held` is set.
    struct Held {
        mock: &'static MockDevTools,
        held: Arc<AtomicBool>,
        target: CdpTarget,
        state: Arc<Mutex<DialogState>>,
    }

    impl Held {
        async fn new() -> Self {
            let held = Arc::new(AtomicBool::new(false));
            let holds = held.clone();
            let mock = on_own_runtime(move || async move {
                let mock = MockDevTools::start(MockWsBehavior::StayOpen).await;
                mock.respond_with("Runtime.evaluate", move |_| once_released(&holds));
                mock
            });
            let handler = mock_handler(mock.http_port);
            let session = handler.session(None).await.unwrap();
            let target = session.target(None).await.unwrap();
            let state = session.dialog_state(None).unwrap();
            mock.clear_commands();
            held.store(true, Ordering::SeqCst);
            Self {
                mock,
                held,
                target,
                state,
            }
        }

        /// The tab is on its way since a minute ago.
        async fn leaves(&self) {
            let minute = Duration::from_secs(60);
            let leaving = Leaving::left("http://b.test/slow", minute);
            self.state.lock().await.leaves = Some(leaving);
        }

        async fn send(&self, method: &str) -> Result<(), String> {
            let sent = self.target.send_raw_command(method, json!({})).await;
            let error = |e| crate::handler::cdp_failure("CDP Error", &e);
            sent.map(|_| ()).map_err(error)
        }

        fn sent(&self) -> Vec<String> {
            self.mock.commands().into_iter().map(|c| c.method).collect()
        }
    }

    /// #442: the page is asked nothing but whether it answers: what Chrome
    /// would hold, to run it in the page that comes, is refused within a moment
    /// and never sent; what the browser process answers itself is.
    #[tokio::test]
    async fn what_chrome_would_hold_is_refused_unsent() {
        // Given a tab whose server does not answer
        let tab = Held::new().await;
        tab.leaves().await;
        // When a tool sends two commands the page answers
        let started = Instant::now();
        let mut refused = Vec::new();
        for method in ["DOM.getDocument", "Emulation.setTouchEmulationEnabled"] {
            refused.push((method, tab.send(method).await.unwrap_err()));
        }
        // Then both fail in a moment, naming the server and what was not done
        let took = started.elapsed();
        assert!(took >= LEAST && took < 4 * LEAST, "{took:?}");
        for (method, error) in refused {
            let way = "The tab is on its way to http://b.test/slow, which has not answered for 60.";
            assert!(error.starts_with(way), "{error}");
            let stopped = format!("the call stopped before {method}, which was not run");
            assert!(error.contains(&stopped), "{error}");
        }
        // And the page, once it answers, was asked the question alone
        tab.held.store(false, Ordering::SeqCst);
        tab.send("Page.getNavigationHistory").await.unwrap();
        assert_eq!(
            tab.sent(),
            ["Runtime.evaluate", "Page.getNavigationHistory"]
        );
        // Which pauses nothing, as it is asked among its scripts (#460)
        assert_eq!(tab.mock.commands()[0].params["silent"], true);
    }

    /// #442: the page's answer ends the wait, though no event told that the
    /// tab got there: the command goes, and the next one asks nothing first.
    #[tokio::test]
    async fn a_page_that_answers_is_asked() {
        let tab = Held::new().await;
        tab.held.store(false, Ordering::SeqCst);
        tab.leaves().await;
        tab.send("DOM.enable").await.unwrap();
        tab.send("CSS.enable").await.unwrap();
        assert_eq!(tab.sent(), ["Runtime.evaluate", "DOM.enable", "CSS.enable"]);
        assert_eq!(tab.state.lock().await.leaves, None);
    }

    /// #450, #451: the page that comes is asked for more once it is parsed;
    /// Chrome runs what it held before that, and `snapshot` read no element.
    /// One that takes longer is read as it is.
    #[tokio::test]
    async fn a_page_that_has_just_come_is_read_once_it_is_parsed() {
        let state = |asked: &AtomicUsize, parsed_after: usize| {
            let parsing = asked.fetch_add(1, Ordering::SeqCst) < parsed_after;
            let state = if parsing { PARSING } else { "interactive" };
            json!({"result": {"result": {"type": "string", "value": state}}})
        };
        for (parsed_after, waits) in [(3, false), (usize::MAX, true)] {
            // Given a tab on its way to a page that answers before it is parsed
            let tab = Held::new().await;
            tab.held.store(false, Ordering::SeqCst);
            let asked = AtomicUsize::new(0);
            let answer = move |_: &Value| state(&asked, parsed_after);
            tab.mock.respond_with("Runtime.evaluate", answer);
            tab.leaves().await;
            // When a tool asks something of it, twice
            let started = Instant::now();
            tab.send("DOM.enable").await.unwrap();
            let took = started.elapsed();
            tab.send("CSS.enable").await.unwrap();
            // Then the first is sent once it is parsed, or after a second
            assert_eq!(took >= PARSED, waits, "{took:?}");
            assert!(took < 2 * PARSED, "{took:?}");
            let sent = tab.sent();
            let (questions, rest) = sent.split_at(sent.len() - 2);
            assert_eq!(rest, ["DOM.enable", "CSS.enable"]);
            assert!(questions.iter().all(|method| method == "Runtime.evaluate"));
            assert!(waits || questions.len() == parsed_after + 1, "{sent:?}");
        }
    }

    /// #450: a page may go on to another as soon as it is parsed: the one that
    /// came while the first answered is waited for too, and one after another
    /// for as long as two take at most.
    #[tokio::test]
    async fn a_page_that_goes_on_to_another_leaves_that_one_to_be_parsed() {
        // The answer to the `asked`-th question, as another of `pages` comes; the
        // first of those is still being parsed.
        let answer = |asked: usize, pages: usize, state: &Mutex<DialogState>| {
            if asked < pages {
                state.try_lock().unwrap().parsing = Some(Instant::now());
            }
            let said = if asked == 1 { PARSING } else { "interactive" };
            json!({"result": {"result": {"type": "string", "value": said}}})
        };
        for (pages, asked) in [(1, 3), (usize::MAX, usize::MAX)] {
            // Given a page that says it is parsed as another comes, which is not
            let tab = Held::new().await;
            let (state, questions) = (tab.state.clone(), AtomicUsize::new(0));
            tab.mock.respond_with("Runtime.evaluate", move |_| {
                answer(questions.fetch_add(1, Ordering::SeqCst), pages, &state)
            });
            tab.state.lock().await.parsing = Some(Instant::now());
            // When a tool asks something of it
            let started = Instant::now();
            tab.send("DOM.enable").await.unwrap();
            // Then it waited for that one, within its time
            let sent = tab.sent();
            assert_eq!(sent.last().unwrap(), "DOM.enable");
            let questions = sent.len() - 1;
            assert!(
                questions == asked || pages > 1 && questions > 3,
                "{questions}"
            );
            assert!(started.elapsed() < 3 * PARSED);
            assert_eq!(tab.state.lock().await.parsing.is_some(), pages > 1);
        }
    }

    /// #442: a call that asks over and over, as `wait_for` does, asks again
    /// once a while passed since a question got no answer: that it asked in
    /// between silences the page no longer.
    #[tokio::test]
    async fn a_page_that_did_not_answer_is_asked_again() {
        let tab = Held::new().await;
        tab.leaves().await;
        assert!(tab.send("DOM.enable").await.is_err());
        // It answers from now on, and no event tells
        tab.held.store(false, Ordering::SeqCst);
        let started = Instant::now();
        while tab.send("DOM.enable").await.is_err() {
            assert!(started.elapsed() < 2 * SILENCE, "it was asked no more");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(started.elapsed() > SILENCE / 2);
    }

    /// #442: so do its events, though nothing answers: Chrome answers no
    /// question left in the session of a frame that is gone. A tab that goes on
    /// to another page is waited for, as long as for one.
    #[tokio::test]
    async fn the_wait_ends_as_the_tab_gets_there() {
        let tab = Held::new().await;
        let first = Leaving::to(Shown::Tab, "http://b.test/first");
        tab.state.lock().await.leaves = Some(first);
        let moves = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let next = Leaving::to(Shown::Tab, "http://b.test/next");
            tab.state.lock().await.leaves = Some(next);
            tokio::time::sleep(Duration::from_millis(100)).await;
            tab.state.lock().await.leaves = None;
        };
        let started = Instant::now();
        let (answers, ()) = tokio::join!(tab.target.page_answers(None), moves);
        assert_eq!(answers, Ok(()));
        let took = started.elapsed();
        assert!(
            took >= Duration::from_millis(200) && took < 4 * LEAST,
            "{took:?}"
        );
        tab.held.store(false, Ordering::SeqCst);
    }

    /// #442: how the page reacts to an action is watched no longer when the page
    /// stops answering, as a click on a link has it do (its reply took 2 s).
    #[tokio::test]
    async fn a_page_that_stops_answering_ends_the_watch() {
        use crate::handler::settle;
        let tab = Held::new().await;
        let page = settle::Page::Chrome(tab.target.clone());
        let started = Instant::now();
        let reaction = settle::settle(&page, &Arc::default(), &Default::default()).await;
        assert_eq!(reaction, None);
        let took = started.elapsed();
        assert!(took < settle::MAX + 2 * LEAST, "{took:?}");
        tab.held.store(false, Ordering::SeqCst);
    }

    /// #442: what a call sets for the tab's next pages too is left with Chrome,
    /// which takes it as the page comes, without waiting for it.
    #[tokio::test]
    async fn a_setting_is_left_with_chrome() {
        let tab = Held::new().await;
        tab.leaves().await;
        let method = "Debugger.setPauseOnExceptions";
        let started = Instant::now();
        tab.target.put(method, json!({"state": "all"})).await;
        assert!(started.elapsed() < LEAST);
        let sent = received(tab.mock, method, 1).await;
        assert_eq!(sent[0].params, json!({"state": "all"}));
        tab.held.store(false, Ordering::SeqCst);
    }
}
