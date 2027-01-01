//! Waiting for the page to react to an input action (`click_element`,
//! `hover`, `fill_input`, `fill_form`, `press_key`), on every browser: the
//! events are dispatched in a few milliseconds, but the page answers them
//! later (a fetch, then a DOM update), so a read right after the action saw
//! the old state. The page is settled once its DOM stayed unchanged for
//! [`QUIET`] and the requests the action started finished, at most [`MAX`];
//! an action nothing reacts to costs about [`QUIET`] and adds nothing to the
//! reply.
//!
//! The server keeps the time, not the page: a `MutationObserver` counts the
//! DOM's changes ([`WATCH`]) and the server reads it every [`READ_EVERY`]
//! ([`READ`]). A hidden page's timers wait 1 s (a tab in the background:
//! Firefox 162 always, Chrome 158 unless shown to itself), and a watch that
//! waited with the page's own timer made every input action on a tab in the
//! background take 1 s on Firefox.

use crate::handler::NetworkState;
use crate::handler::cdp_domains::cdp_target::CdpTarget;
use serde_json::json;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio::time::Instant;

/// How long the DOM must stay unchanged to count as settled.
pub(crate) const QUIET: Duration = Duration::from_millis(50);

/// Longest wait for the page to settle.
pub(crate) const MAX: Duration = Duration::from_millis(1000);

/// How often the requests an action started are checked.
const POLL: Duration = Duration::from_millis(20);

/// How often the page's DOM watch is read.
const READ_EVERY: Duration = Duration::from_millis(10);

/// How long after [`MAX`] the page may answer the last read: none is waited
/// for longer, as Chrome holds them all while the tab waits for a server, which
/// a click on a link starts (#442: its call took 2 s).
const LAST_READ: Duration = Duration::from_millis(100);

/// How many times the page may not answer the watch (its document was
/// being replaced) before it is given up.
const MAX_MISSES: u32 = 3;

/// Starts counting the page's DOM changes (style changes, often
/// animations, left out), in place of an earlier watch; the observer
/// stops by itself after 5 s, when no read comes any more.
pub(crate) const WATCH: &str = "(() => { const key = Symbol.for('browser-control-mcp.settle'); \
    if (window[key]) window[key].observer.disconnect(); \
    const state = { mutations: 0, last: performance.now() }; \
    state.observer = new MutationObserver(records => { for (const r of records) if (r.attributeName !== 'style') { state.mutations++; state.last = performance.now(); } }); \
    state.observer.observe(document, { subtree: true, childList: true, attributes: true, characterData: true }); \
    setTimeout(() => state.observer.disconnect(), 5000); \
    window[key] = state; return true; })()";

/// What [`WATCH`] counted: `{mutations, quiet_ms}` (the changes so far, and
/// the time since the last one or since the watch began), or `null` on a
/// document it is not watching (the page navigated).
pub(crate) const READ: &str = "(() => { const state = window[Symbol.for('browser-control-mcp.settle')]; \
    return state ? { mutations: state.mutations, quiet_ms: performance.now() - state.last } : null; })()";

/// The page an action ran on, to watch it settle.
pub(crate) enum Page {
    /// A Chrome tab (CDP).
    Chrome(CdpTarget),
    /// A Firefox tab (WebDriver BiDi).
    Firefox(bidi_browser_lite::Tab),
}

/// What [`READ`] answered.
#[derive(Debug, Default, PartialEq, serde::Deserialize)]
struct Counted {
    mutations: u64,
    quiet_ms: f64,
}

/// How the page reacted to an action.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Reaction {
    /// DOM mutations seen (style changes, often animations, left out).
    pub(crate) mutations: u64,
    /// Requests the action started.
    pub(crate) requests: usize,
    /// Time spent watching.
    pub(crate) waited_ms: u64,
    /// Whether the page was quiet before [`MAX`].
    pub(crate) settled: bool,
}

impl Reaction {
    /// The sentence a reply adds, or `None` when nothing reacted.
    pub(crate) fn note(&self) -> Option<String> {
        let mut what = Vec::new();
        if self.mutations > 0 {
            what.push("the DOM changed".to_string());
        }
        if self.requests > 0 {
            what.push(format!("{} request(s)", self.requests));
        }
        if what.is_empty() {
            return None;
        }
        let (what, ms) = (what.join(", "), self.waited_ms);
        Some(if self.settled {
            format!("The page reacted ({what}) and settled after {ms} ms.")
        } else {
            format!(
                "The page was still changing after {ms} ms ({what}): use wait_for for the state you expect."
            )
        })
    }
}

impl Page {
    /// The value of `expression` in the page; `None` when it did not answer
    /// (it navigated away, or a dialog blocks it).
    async fn value(&self, expression: &str) -> Option<serde_json::Value> {
        match self {
            Self::Chrome(target) => {
                let params = json!({"expression": expression, "returnByValue": true});
                let reply = target.evaluate_own(params).await;
                // Errors are dropped at once: the tool error type is not `Send`.
                let result = reply.ok()?.result.unwrap_or_default();
                crate::handler::snippet_outcome(result).ok()
            }
            Self::Firefox(tab) => crate::backend::bidi::page::evaluate(tab, expression)
                .await
                .ok(),
        }
    }

    /// Waits until the page is in no handler of its own, or refuses to run a
    /// script. Chrome runs none meanwhile. Firefox 162 runs one as a handler
    /// opens its next dialog, 10 to 70 ms before it announces the dialog, but
    /// a promise of the page's settles only once the handler ended.
    pub(crate) async fn answers(&self) {
        let _ = match self {
            Self::Chrome(_) => self.value("0").await,
            Self::Firefox(_) => self.value("(async () => { await null; })()").await,
        };
    }

    /// [`Self::value`], if it answers by [`LAST_READ`] after `deadline`.
    async fn value_by(&self, deadline: Instant, expression: &str) -> Option<serde_json::Value> {
        let value = Box::pin(self.value(expression));
        let value = tokio::time::timeout_at(deadline + LAST_READ, value);
        value.await.ok()?
    }

    /// Starts counting the DOM's changes ([`WATCH`]); whether it answered.
    async fn watch(&self, deadline: Instant) -> bool {
        self.value_by(deadline, WATCH).await == Some(json!(true))
    }

    /// What the watch counted ([`READ`]); `None` when the page did not
    /// answer, or holds no watch (a new document).
    async fn read(&self, deadline: Instant) -> Option<Counted> {
        serde_json::from_value(self.value_by(deadline, READ).await?).ok()
    }
}

/// Reads the watch until the DOM stayed unchanged for [`QUIET`] since
/// `since` (the round began), or `deadline` passed: whether it did. Keeps
/// the changes counted in `mutations`; `None` when the page stopped
/// answering. Each read waits what is left of [`QUIET`], at least
/// [`READ_EVERY`]: a page nothing changes is read twice.
async fn dom_quiet(
    page: &Page,
    since: Instant,
    deadline: Instant,
    mutations: &mut u64,
) -> Option<bool> {
    loop {
        let counted = page.read(deadline).await?;
        *mutations = counted.mutations;
        let page_quiet = Duration::from_secs_f64(counted.quiet_ms.max(0.0) / 1000.0);
        let quiet = page_quiet.min(since.elapsed());
        let now = Instant::now();
        if quiet >= QUIET || now >= deadline {
            return Some(quiet >= QUIET);
        }
        let wait = QUIET.saturating_sub(quiet).max(READ_EVERY);
        tokio::time::sleep(wait.min(deadline - now)).await;
    }
}

/// Watches `page` settle after an action, given the requests its log held
/// before (`known`); `None` when it could not be watched.
pub(crate) async fn settle(
    page: &Page,
    network: &Arc<Mutex<NetworkState>>,
    known: &HashSet<String>,
) -> Option<Reaction> {
    let start = Instant::now();
    let deadline = start + MAX;
    let mut reaction = Reaction::default();
    let mut misses = 0;
    // The changes counted on the documents the page left, and on this one.
    let (mut earlier, mut counted) = (0, 0);
    let mut watching = false;
    let mut round = start;
    // The DOM settles, then the requests the action started finish (and
    // their answers change the DOM again): rounds until a quiet one.
    loop {
        if !watching {
            round = Instant::now();
            watching = page.watch(deadline).await;
        }
        let quiet = match watching {
            true => dom_quiet(page, round, deadline, &mut counted).await,
            false => None,
        };
        let Some(quiet) = quiet else {
            // A navigation replaced the document: watch the new one.
            (watching, earlier, counted) = (false, earlier + counted, 0);
            misses += 1;
            if misses > MAX_MISSES || Instant::now() >= deadline {
                return None;
            }
            tokio::time::sleep(POLL).await;
            continue;
        };
        reaction.mutations = earlier + counted;
        let before = reaction.requests;
        let (seen, loading) = network.lock().await.new_since(known);
        reaction.requests = seen;
        reaction.settled = quiet && seen == before && loading == 0;
        let more = quiet && !reaction.settled;
        if !more || !requests_done(network, known, deadline).await {
            reaction.waited_ms = elapsed_ms(start);
            return Some(reaction);
        }
        round = Instant::now();
    }
}

/// Milliseconds since `start`.
fn elapsed_ms(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Waits until the requests not in `known` finished: `false` when some
/// were still loading at `deadline`.
async fn requests_done(
    network: &Arc<Mutex<NetworkState>>,
    known: &HashSet<String>,
    deadline: Instant,
) -> bool {
    while Instant::now() < deadline {
        tokio::time::sleep(POLL).await;
        if network.lock().await.new_since(known).1 == 0 {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::NetworkRequest;
    use crate::handler::cdp_domains::own_world::snippet_of;

    fn request(url: &str) -> NetworkRequest {
        NetworkRequest {
            url: url.into(),
            method: "GET".into(),
            ..Default::default()
        }
    }

    /// ISSUE-21: a reply says how the page reacted, and nothing when it
    /// did not.
    #[test]
    fn the_note_says_how_the_page_reacted() {
        assert_eq!(Reaction::default().note(), None);
        let settled = Reaction {
            mutations: 4,
            requests: 1,
            waited_ms: 120,
            settled: true,
        };
        assert_eq!(
            settled.note().as_deref(),
            Some("The page reacted (the DOM changed, 1 request(s)) and settled after 120 ms.")
        );
        let busy = Reaction {
            mutations: 9,
            requests: 0,
            waited_ms: 1003,
            settled: false,
        };
        assert_eq!(
            busy.note().as_deref(),
            Some(
                "The page was still changing after 1003 ms (the DOM changed): use wait_for for the state you expect."
            )
        );
    }

    /// ISSUE-21: only requests the action started count, and they are
    /// waited for until they finish or fail.
    #[tokio::test]
    async fn requests_started_by_the_action_are_waited_for() {
        // Given a stream open before the action, and a request it started
        let mut state = NetworkState::default();
        state.insert_request("sse".into(), request("http://a/events"));
        let known = state.known_ids();
        state.insert_request("api".into(), request("http://a/api"));
        assert_eq!(state.new_since(&known), (1, 1));
        let network = Arc::new(Mutex::new(state));
        // When the request finishes 100 ms later
        let finishing = network.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let mut state = finishing.lock().await;
            if let Some(api) = state.find_request_mut("api") {
                api.finished = true;
            }
        });
        // Then the wait ends then, though the stream is still open
        let start = Instant::now();
        let deadline = start + MAX;
        assert!(requests_done(&network, &known, deadline).await);
        assert!(start.elapsed() >= Duration::from_millis(100));
        assert!(start.elapsed() < MAX);
        assert_eq!(network.lock().await.new_since(&known), (1, 0));
        // And a request that never ends is given up at the deadline
        network
            .lock()
            .await
            .insert_request("slow".into(), request("http://a/slow"));
        let soon = Instant::now() + Duration::from_millis(60);
        assert!(!requests_done(&network, &known, soon).await);
    }

    /// The browser's own request (its favicon, which it asks for once the
    /// page loaded) is not the action's: it is neither counted nor waited
    /// for (a click right after a navigation on Firefox counted it, and
    /// waited 130 to 260 ms).
    #[test]
    fn the_browsers_own_requests_are_not_the_actions() {
        // Given a favicon request that started after the action, loading
        let mut state = NetworkState::default();
        let known = state.known_ids();
        let favicon = NetworkRequest {
            made_by: crate::handler::MadeBy::Browser,
            ..request("http://a/favicon.ico")
        };
        state.insert_request("fav".into(), favicon);
        // Then the action started none
        assert_eq!(state.new_since(&known), (0, 0));
    }

    /// The page is read from the server, its own timers aside (a hidden
    /// page's wait 1 s, and a watch that waited with one made every input
    /// action on a Firefox tab in the background take 1 s): a page whose
    /// DOM changes for a while settles once it stayed unchanged for
    /// [`QUIET`], and one that replaced its document is watched again, its
    /// changes added to the first document's.
    #[tokio::test]
    async fn the_server_reads_the_watch_until_the_dom_is_quiet() {
        use crate::handler::cdp_domains::tests::{mock_handler, spawn_recording_mock};
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        // Given a page whose DOM changes until the fourth read, which finds
        // a new document, quiet from then on
        let mock = spawn_recording_mock().await;
        let reads = AtomicUsize::new(0);
        mock.respond_with("Runtime.evaluate", move |params| {
            let value = match snippet_of(params).as_str() {
                WATCH => json!(true),
                READ => match reads.fetch_add(1, SeqCst) {
                    0..=2 => json!({"mutations": 2, "quiet_ms": 0.0}),
                    3 => serde_json::Value::Null,
                    _ => json!({"mutations": 1, "quiet_ms": 500.0}),
                },
                _ => serde_json::Value::Null,
            };
            json!({"result": {"result": {"type": "object", "value": value}}})
        });
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let page = Page::Chrome(session.target(None).await.unwrap());
        let network = Arc::new(Mutex::new(NetworkState::default()));
        // When it is watched after an action
        let started = Instant::now();
        let reaction = settle(&page, &network, &HashSet::new()).await.unwrap();
        // Then it settled before the limit, counting both documents' changes
        assert!(reaction.settled && started.elapsed() < MAX, "{reaction:?}");
        assert_eq!(reaction.mutations, 3);
        // And each document was watched once, nothing awaited in the page
        let evaluated = mock.commands_named("Runtime.evaluate");
        let watched = evaluated.iter().filter(|c| snippet_of(&c.params) == WATCH);
        assert_eq!(watched.count(), 2);
        assert!(
            evaluated
                .iter()
                .all(|c| c.params.get("awaitPromise").is_none())
        );
    }

    /// ISSUE-21: the watch ignores style changes (animations), so a page
    /// that animates still settles; it replaces an earlier one and stops by
    /// itself, and a read of a document it does not watch says so.
    #[test]
    fn the_watch_ignores_style_changes() {
        assert!(WATCH.contains("attributeName !== 'style'"), "{WATCH}");
        assert!(WATCH.contains("if (window[key]) window[key].observer.disconnect()"));
        assert!(WATCH.contains("setTimeout(() => state.observer.disconnect(), 5000)"));
        assert!(
            READ.contains("return state ? {") && READ.contains(": null"),
            "{READ}"
        );
    }
}
