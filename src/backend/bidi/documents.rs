//! The documents a tab shows while a call loads one (Firefox).
//!
//! A page may go on to another by script, and Firefox asks for the one its
//! `load` handler goes to under the navigation of the page itself: the HTTP
//! status of a reply, looked up by that navigation, was the other page's,
//! told with the URL of the first (#425). The tab's events tell each
//! document it commits, with its URL, after the request it comes from: all
//! a reply says of a page is read from them, so it is of one document.

use super::page::url_now;
use super::pump::is_document;
use crate::backend::error::BackendError;
use crate::handler::navigation::NavigationOutcome;
use bidi_browser_lite::{EventFilter, Tab, WsResponse};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::time::Duration;
use tokio::time::Instant;
use tokio_stream::StreamExt;

/// How many requests of documents are kept until one commits: a page may
/// ask for others for as long as it loads.
const MAX_ASKED: usize = 32;

/// The documents a tab commits from [`Documents::of`] on, which goes before
/// the command that loads one: Firefox answers it after the commit.
pub(super) struct Documents {
    events: EventFilter,
    /// The requests of documents, the latest last.
    asked: VecDeque<Asked>,
    shown: Option<Document>,
    /// The last navigation started: it commits nothing when it shows a page
    /// Firefox kept (its back-forward cache).
    started: Option<String>,
    /// The last failure of a document told, and whether the document was
    /// asked for since the call.
    failed: Option<(bool, BackendError)>,
}

/// A request of a document.
struct Asked {
    navigation: String,
    request: String,
    url: String,
}

/// A document of a tab.
struct Document {
    navigation: Option<String>,
    /// The request it comes from, when the tab told one.
    request: Option<String>,
    /// Its URL, as the page last changed it.
    url: String,
    /// Whether the page changed it, and whether it has loaded.
    moved: bool,
    loaded: bool,
}

impl Documents {
    /// Of `tab`.
    pub(super) fn of(tab: &Tab) -> Self {
        Self::told_by(tab.events())
    }

    fn told_by(events: EventFilter) -> Self {
        Self {
            events,
            asked: VecDeque::new(),
            shown: None,
            started: None,
            failed: None,
        }
    }

    /// Runs `command`, noting what the tab tells meanwhile: read after it,
    /// the first events of a page with thousands of requests were gone.
    pub(super) async fn during<T>(&mut self, command: impl Future<Output = T>) -> T {
        self.until(command, |_| None).await
    }

    /// Whether the page shown loads: the tab tells its `load`, or `holds`
    /// says so (a page Firefox kept, or one that stopped loading, fires
    /// none), which ends too when the page did not load in time.
    pub(super) async fn loads(&mut self, holds: impl Future<Output = bool>) -> bool {
        let told = |told: &Self| {
            let loaded = told.shown.as_ref().is_some_and(|d| d.loaded);
            loaded.then_some(true)
        };
        self.until(holds, told).await
    }

    /// Whether the page the call asked for is there before `deadline`: the
    /// tab shows it, or its load failed, or Firefox saves it.
    pub(super) async fn arrives(&mut self, deadline: Instant) -> bool {
        let late = async {
            tokio::time::sleep_until(deadline).await;
            false
        };
        let told = |told: &Self| {
            let failed = matches!(told.failed, Some((true, _)));
            (failed || told.shown.is_some()).then_some(true)
        };
        self.until(late, told).await
    }

    /// [`Self::during`], ended before by what `ends` makes of what the tab
    /// told.
    async fn until<T>(
        &mut self,
        command: impl Future<Output = T>,
        ends: impl Fn(&Self) -> Option<T>,
    ) -> T {
        let mut command = std::pin::pin!(command);
        loop {
            if let Some(out) = ends(self) {
                return out;
            }
            tokio::select! {
                biased;
                Some(event) = self.events.next() => {
                    if let Ok(event) = event {
                        self.note(&event);
                    }
                }
                out = &mut command => return out,
            }
        }
    }

    /// Notes what the tab told already: all of it, not what one turn of the
    /// task may read (`unconstrained`).
    async fn read(&mut self) {
        let told = async {
            while let Ok(Some(event)) =
                tokio::time::timeout(Duration::ZERO, self.events.next()).await
            {
                if let Ok(event) = event {
                    self.note(&event);
                }
            }
        };
        tokio::task::unconstrained(told).await;
    }

    /// Notes what `event` tells.
    fn note(&mut self, event: &WsResponse) {
        let (Some(method), Some(params)) = (event.method.as_deref(), event.params.as_ref()) else {
            return;
        };
        let text = |key: &str| params.get(key).and_then(Value::as_str).map(str::to_string);
        match method {
            "network.beforeRequestSent" => self.asks(params),
            "network.fetchError" => self.fails(params),
            "browsingContext.downloadWillBegin" => self.saves(params),
            "browsingContext.navigationStarted" => self.started = text("navigation"),
            "browsingContext.navigationCommitted" => {
                let (navigation, url) = (text("navigation"), text("url").unwrap_or_default());
                self.shown = Some(Document {
                    request: self.request_of(navigation.as_deref(), &url),
                    navigation,
                    url,
                    moved: false,
                    loaded: false,
                });
            }
            "browsingContext.load" => {
                if let Some(shown) = self.shown.as_mut() {
                    shown.loaded = true;
                }
            }
            "browsingContext.historyUpdated" | "browsingContext.fragmentNavigated" => {
                if let (Some(shown), Some(url)) = (self.shown.as_mut(), text("url")) {
                    (shown.url, shown.moved) = (url, true);
                }
            }
            _ => {}
        }
    }

    /// Notes the request `params` tell when it is one of a document.
    fn asks(&mut self, params: &Value) {
        let text = |at: &str| params.pointer(at).and_then(Value::as_str);
        let (Some(navigation), Some(request)) = (text("/navigation"), text("/request/request"))
        else {
            return;
        };
        if !is_document(&params["request"]) {
            return;
        }
        if self.asked.len() == MAX_ASKED {
            self.asked.pop_front();
        }
        self.asked.push_back(Asked {
            navigation: navigation.to_string(),
            request: request.to_string(),
            url: text("/request/url").unwrap_or_default().to_string(),
        });
    }

    /// Notes the failure `params` tell when it is a document's.
    fn fails(&mut self, params: &Value) {
        let text = |at: &str| params.pointer(at).and_then(Value::as_str);
        if text("/navigation").is_none() {
            return;
        }
        let request = text("/request/request");
        let ours = self.asked.iter().any(|a| Some(&*a.request) == request);
        let failure = BackendError::Navigation {
            reason: text("/errorText").unwrap_or("network error").to_string(),
            url: text("/request/url").unwrap_or_default().to_string(),
        };
        self.failed = Some((ours, failure));
    }

    /// Notes the document `params` tell that Firefox saves: it shows none.
    fn saves(&mut self, params: &Value) {
        let text = |key: &str| params.get(key).and_then(Value::as_str);
        let navigation = text("navigation");
        let ours = self
            .asked
            .iter()
            .any(|a| Some(&*a.navigation) == navigation);
        let saved = BackendError::Navigation {
            reason: crate::handler::navigation::DOWNLOAD.to_string(),
            url: text("url").unwrap_or_default().to_string(),
        };
        self.failed = Some((ours, saved));
    }

    /// The URL `tab` is at, if Firefox tells it: asked for before the rest is
    /// read, so that all the tab told before Firefox answered the command is.
    pub(super) async fn at(&mut self, tab: &Tab) -> Option<String> {
        let now = self.during(url_now(tab)).await;
        self.read().await;
        now
    }

    /// Whether the call moves `tab` to another page: the tab shows one since,
    /// or asked for one.
    pub(super) async fn moves(&mut self, tab: &Tab) -> bool {
        self.at(tab).await;
        self.shown.is_some() || !self.asked.is_empty()
    }

    /// Whether the page shown changed its own URL (`pushState`, a fragment)
    /// and has not loaded yet: Firefox then answered the navigation at that
    /// change (measured on Firefox 162: after 17 ms of the 620 it loads in).
    pub(super) fn moved_as_it_loads(&self) -> bool {
        self.shown.as_ref().is_some_and(|d| d.moved && !d.loaded)
    }

    /// The failure of the page the tab ended on, when the tab told one:
    /// Firefox tells it (`network.fetchError`), then commits its error page,
    /// which never fires `load`. One told of another page the tab went on to
    /// is none while a page is shown. With no page shown, it is of a history
    /// move (`answered`: Firefox said that the navigation succeeded) whose
    /// document was asked for since: one asked for before is of a page that
    /// was going on to another, which the move cut short.
    pub(super) fn failure(&mut self, answered: bool) -> Option<BackendError> {
        let (ours, failure) = self.failed.take()?;
        let its = match &self.shown {
            Some(shown) => is_error_page(&shown.url),
            None => ours && !answered,
        };
        its.then_some(failure)
    }

    /// The request of the document `navigation` commits at `url`: the last
    /// one for that URL, its own before another navigation's. While a
    /// navigation the tab had before goes on, Firefox takes one for the
    /// other: a document asked for under one commits under the next
    /// (measured on Firefox 162, a call right after one whose page went on).
    fn request_of(&self, navigation: Option<&str>, url: &str) -> Option<String> {
        let mut there = self.asked.iter().rev().filter(|a| a.url == url);
        let last = there.clone().next()?;
        let own = there.find(|a| Some(&*a.navigation) == navigation);
        Some(own.unwrap_or(last).request.clone())
    }

    /// The outcome on the document the tab shows: `browser` is the reply to
    /// the command that loaded one, and `now` the URL the tab is at, for a
    /// page that is the one it was, or moved within itself: it commits none.
    pub(super) fn outcome(self, now: String, mut browser: Value) -> NavigationOutcome {
        let shown = self.shown.unwrap_or(Document {
            navigation: self.started,
            request: None,
            url: now,
            moved: false,
            loaded: true,
        });
        // The ids are the document's too, for who looks its request up.
        if let Some(navigation) = shown.navigation {
            browser["navigation"] = json!(navigation);
        }
        if let Some(url) = browser.get_mut("url") {
            *url = json!(shown.url);
        }
        NavigationOutcome {
            url: shown.url,
            document: shown.request,
            browser,
            ..Default::default()
        }
    }
}

/// Whether `url` is one of Firefox's own pages for a load that failed
/// (`about:neterror`, `about:certerror`).
fn is_error_page(url: &str) -> bool {
    url.starts_with("about:") && url.contains("error?")
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: &str = "http://a/first";
    const SECOND: &str = "http://a/second";

    /// An event the tab tells: its method and its params.
    type Told = (String, Value);

    /// An event of the tab, about `navigation` at `url`.
    fn event(method: &str, navigation: &str, url: &str) -> Told {
        let params = json!({"context": "ctx-0", "navigation": navigation, "url": url});
        (format!("browsingContext.{method}"), params)
    }

    /// The request `id` of `navigation` for `url`, for a `destination`.
    fn asks(navigation: &str, (id, url): (&str, &str), destination: &str) -> Told {
        let request = json!({"request": id, "url": url, "destination": destination});
        let params = json!({"context": "ctx-0", "navigation": navigation, "request": request});
        ("network.beforeRequestSent".to_string(), params)
    }

    fn asks_document(navigation: &str, id: &str, url: &str) -> Told {
        asks(navigation, (id, url), "document")
    }

    /// The documents of a tab that will tell what is sent.
    fn listening(capacity: usize) -> (Documents, impl Fn(Vec<Told>)) {
        let (sender, events) = tokio::sync::broadcast::channel(capacity);
        let tell = move |told: Vec<Told>| {
            for (method, params) in told {
                let event = WsResponse {
                    method: Some(method),
                    params: Some(params),
                    ..Default::default()
                };
                sender.send(event).unwrap();
            }
        };
        let documents = Documents::told_by(EventFilter::for_context(events, "", "ctx-0"));
        (documents, tell)
    }

    /// The request and the URL of the document shown once `told` is read.
    async fn shown(told: Vec<Told>) -> Option<(Option<String>, String)> {
        let (mut documents, tell) = listening(1024);
        tell(told);
        documents.read().await;
        documents.shown.map(|d| (d.request, d.url))
    }

    fn document(request: &str, url: &str) -> Option<(Option<String>, String)> {
        Some((Some(request.to_string()), url.to_string()))
    }

    /// #425 (Firefox): the request of a document is the one its navigation
    /// asked for at its URL, though a script of the page asked for another
    /// under the same navigation since; once the other commits, its own is.
    #[tokio::test]
    async fn a_document_comes_from_the_request_for_its_url() {
        let committed = |url: &str| event("navigationCommitted", "n1", url);
        let (first, second) = (
            asks_document("n1", "r1", FIRST),
            asks_document("n1", "r2", SECOND),
        );
        // Given a page whose script asked for another, told after its commit
        let mut told = vec![first.clone(), committed(FIRST), second.clone()];
        assert_eq!(shown(told.clone()).await, document("r1", FIRST));
        // And once the other committed
        told.push(committed(SECOND));
        assert_eq!(shown(told).await, document("r2", SECOND));
        // And with the other's request told before the commit of the first
        let told = vec![first, second, committed(FIRST)];
        assert_eq!(shown(told).await, document("r1", FIRST));
    }

    /// #425 (Firefox): a page loaded while the tab still goes on to another
    /// commits under a navigation it was not asked for by: Firefox gave the
    /// one of the call to the other, and the page's `load` handler asks for
    /// the other again under the page's. The page keeps its request.
    #[tokio::test]
    async fn a_document_keeps_its_request_when_navigations_cross() {
        let told = vec![
            event("navigationStarted", "n0", SECOND),
            event("navigationStarted", "n1", FIRST),
            asks_document("n1", "r1", FIRST),
            event("navigationCommitted", "n1", SECOND),
        ];
        // Given the other page, shown under the navigation of the call
        assert_eq!(shown(told.clone()).await, Some((None, SECOND.to_string())));
        // When the page of the call is, Then its request is its own
        let page = vec![
            event("navigationStarted", "n2", FIRST),
            event("navigationCommitted", "n2", FIRST),
            asks_document("n2", "r2", SECOND),
        ];
        let told = [told, page].concat();
        assert_eq!(shown(told).await, document("r1", FIRST));
    }

    /// The request of a document is the last one for its URL, its own before
    /// another navigation's: not one for another URL (a redirect gives it
    /// one more), nor what an element of the page loads (#247).
    #[tokio::test]
    async fn a_document_comes_from_a_request_of_its_navigation() {
        let committed = event("navigationCommitted", "n1", SECOND);
        let embeds = asks("n1", ("r3", SECOND), "embed");
        let redirected = [
            asks_document("n1", "r1", FIRST),
            asks_document("n1", "r1", SECOND),
        ];
        let others = asks_document("n2", "r2", SECOND);
        for (told, request) in [
            (
                [&redirected[..], &[others.clone(), embeds]].concat(),
                Some("r1"),
            ),
            (vec![others], Some("r2")),
            (vec![asks_document("n1", "r1", FIRST)], None),
            (vec![], None),
        ] {
            let told = [told, vec![committed.clone()]].concat();
            let expected = Some((request.map(str::to_string), SECOND.to_string()));
            assert_eq!(shown(told).await, expected);
        }
    }

    /// The URL of a document is the one its page last gave it (`pushState`,
    /// a fragment); a move of the page from before the call shows none.
    #[tokio::test]
    async fn the_url_is_the_one_the_page_last_had() {
        let pushed = event("historyUpdated", "n9", "http://a/pushed");
        let fragment = event("fragmentNavigated", "n9", "http://a/pushed#x");
        assert_eq!(shown(vec![pushed.clone()]).await, None);
        let mut told = vec![
            asks_document("n1", "r1", FIRST),
            event("navigationCommitted", "n1", FIRST),
            pushed,
        ];
        assert_eq!(shown(told.clone()).await, document("r1", "http://a/pushed"));
        told.push(fragment);
        assert_eq!(shown(told).await, document("r1", "http://a/pushed#x"));
    }

    /// What a page tells is read as it comes: one with more events than the
    /// connection keeps has its document all the same, and so has one read
    /// at once after more of them than a turn of the task may read. The
    /// requests kept are bounded.
    #[tokio::test]
    async fn a_page_that_tells_much_keeps_its_document() {
        let noise = || vec![asks("n1", ("r9", "http://a/x.png"), "image"); 40];
        // Given a page that tells ten times what the connection keeps
        let (mut documents, tell) = listening(64);
        tell(vec![
            asks_document("n1", "r1", FIRST),
            event("navigationCommitted", "n1", FIRST),
        ]);
        let loads = async {
            for _ in 0..16 {
                tell(noise());
                tokio::task::yield_now().await;
            }
        };
        // When the command that loads it ends
        documents.during(loads).await;
        // Then its document is known
        let shown_then = documents.shown.as_ref().map(|d| d.request.as_deref());
        assert_eq!(shown_then, Some(Some("r1")));
        assert_eq!(documents.asked.len(), MAX_ASKED);
        // And a document told after 640 events is, read all at once
        let mut told: Vec<_> = (0..16).flat_map(|_| noise()).collect();
        told.push(asks_document("n2", "r2", SECOND));
        told.push(event("navigationCommitted", "n2", SECOND));
        assert_eq!(shown(told).await, document("r2", SECOND));
    }

    /// The outcome on a tab at `http://a/now` which told `told`, for a
    /// command answered with `browser`.
    async fn outcome(told: Vec<Told>, browser: Value) -> NavigationOutcome {
        let (mut documents, tell) = listening(64);
        tell(told);
        documents.read().await;
        documents.outcome("http://a/now".to_string(), browser)
    }

    /// #253 (Firefox): a history move names the navigation of the document
    /// it shows, the last one when it went on to another; one to a page
    /// Firefox kept names the navigation started, which commits nothing, and
    /// one within the document none. Both are at the URL of the tab.
    #[tokio::test]
    async fn a_history_move_names_its_navigation() {
        let started = |navigation: &str| event("navigationStarted", navigation, FIRST);
        let committed = |navigation: &str| event("navigationCommitted", navigation, FIRST);
        let now = "http://a/now";
        for (told, navigation, url) in [
            (vec![started("n1"), committed("n1")], Some("n1"), FIRST),
            (
                vec![
                    started("n1"),
                    committed("n1"),
                    started("n2"),
                    committed("n2"),
                ],
                Some("n2"),
                FIRST,
            ),
            (
                vec![started("n1"), committed("n1"), started("n2")],
                Some("n1"),
                FIRST,
            ),
            (vec![started("n4")], Some("n4"), now),
            (vec![event("historyUpdated", "n9", now)], None, now),
        ] {
            let outcome = outcome(told, json!({})).await;
            let named = outcome.browser.get("navigation").and_then(Value::as_str);
            assert_eq!((named, &*outcome.url), (navigation, url));
        }
    }

    /// Firefox: a move whose document request failed (`network.fetchError`
    /// of a navigation, before the error page's commit) fails with its error
    /// and URL, also when the page before was going on to another, shown
    /// meanwhile (#425: such a move waited 30 s for the error page to load).
    /// A failed request of the page's own (no navigation), of a page it went
    /// on to, or of one the page before was going on to is no failure of the
    /// move, nor is none.
    #[tokio::test]
    async fn a_moves_failed_document_is_its_failure() {
        let fails = |navigation: Value| {
            let request = json!({"request": "r1", "url": SECOND});
            let params = json!({"context": "ctx-0", "navigation": navigation, "errorText": "NS_ERROR_CONNECTION_REFUSED", "request": request});
            ("network.fetchError".to_string(), params)
        };
        let failed = fails(json!("n1"));
        let error_page = event("navigationCommitted", "n1", "about:neterror?e=x");
        let committed = event("navigationCommitted", "n1", FIRST);
        let asked = asks_document("n1", "r1", SECOND);
        for (told, answered, fails) in [
            (vec![failed.clone(), error_page.clone()], false, true),
            (vec![failed.clone(), error_page.clone()], true, true),
            (
                vec![committed.clone(), failed.clone(), error_page],
                false,
                true,
            ),
            (vec![committed, failed.clone()], false, false),
            (vec![asked.clone(), failed.clone()], false, true),
            (vec![asked, failed.clone()], true, false),
            (vec![failed], false, false),
            (vec![fails(Value::Null)], false, false),
            (vec![], false, false),
        ] {
            let (mut documents, tell) = listening(64);
            tell(told);
            documents.read().await;
            let failure = documents.failure(answered).map(|e| e.to_string());
            let expected = format!("Navigation failed: NS_ERROR_CONNECTION_REFUSED ({SECOND})");
            assert_eq!(failure, fails.then_some(expected));
        }
    }

    /// #425 (Firefox): a page that changes its own URL as it loads has not
    /// loaded when Firefox answers, until the tab tells its `load`, or the
    /// page says that it has; one that changes none is answered loaded.
    #[tokio::test]
    async fn a_page_that_moves_as_it_loads_is_still_to_load() {
        let told = |method: &str| event(method, "n1", FIRST);
        for (then, still) in [
            ("historyUpdated", true),
            ("fragmentNavigated", true),
            ("domContentLoaded", false),
        ] {
            // Given a page shown, that changes its URL or not
            let (mut documents, tell) = listening(64);
            tell(vec![told("navigationCommitted"), told(then)]);
            documents.read().await;
            // Then it is still to load, and whether it does is what it says
            assert_eq!(documents.moved_as_it_loads(), still, "{then}");
            assert!(!documents.loads(async { false }).await);
            assert!(documents.loads(async { true }).await);
            // And once its `load` is told it has loaded, asked no more
            tell(vec![told("load")]);
            assert!(documents.loads(std::future::pending()).await);
            assert!(!documents.moved_as_it_loads());
        }
    }

    /// #425 (Firefox): all a reply gives of a page is of the one it names:
    /// the ids Firefox answered with are of the page the command loaded.
    #[tokio::test]
    async fn the_ids_are_those_of_the_document_named() {
        let answered = json!({"navigation": "n1", "url": FIRST});
        // Given a page that went on to another by the time it is read
        let told = vec![
            asks_document("n1", "r1", FIRST),
            event("navigationCommitted", "n1", FIRST),
            asks_document("n2", "r2", SECOND),
            event("navigationCommitted", "n2", SECOND),
        ];
        let gone_on = outcome(told, answered.clone()).await;
        assert_eq!(
            (&*gone_on.url, gone_on.document.as_deref()),
            (SECOND, Some("r2"))
        );
        assert_eq!(gone_on.browser, json!({"navigation": "n2", "url": SECOND}));
        // And a tab that moved within its page: the ids are the answer's
        let moved = vec![event("fragmentNavigated", "n1", "http://a/now")];
        let moved = outcome(moved, json!({"navigation": "n1", "url": "http://a/now"})).await;
        assert_eq!((&*moved.url, moved.document), ("http://a/now", None));
        assert_eq!(moved.browser["navigation"], "n1");
    }
}
