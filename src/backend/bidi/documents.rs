//! The documents a tab shows while a call loads one (Firefox).
//!
//! A page may go on to another by script, and Firefox asks for the one its
//! `load` handler goes to under the navigation of the page itself: the HTTP
//! status of a reply, looked up by that navigation, was the other page's,
//! told with the URL of the first (#425). The tab's events tell each
//! document it commits, with its URL, after the request it comes from: all
//! a reply says of a page is read from them, so it is of one document. They
//! tell too that a page goes on to another as it loads, which fires no
//! `load`: Firefox answers the command there, and the other is waited for
//! ([`Documents::finished`]), as on Chrome.

use super::page::url_now;
use super::pump::is_document;
use crate::backend::error::BackendError;
use crate::handler::navigation::NavigationOutcome;
use crate::handler::page_wait::holds_before;
use crate::util::url::without_userinfo;
use bidi_browser_lite::{BidiError, BidiResult, EventFilter, Tab, WsResponse};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::time::Duration;
use tokio::time::Instant;
use tokio_stream::StreamExt;

/// How many requests of documents are kept until one commits: a page may
/// ask for others for as long as it loads.
const MAX_ASKED: usize = 32;

/// How long the tab may tell nothing of the page it goes on to, once no
/// server is to answer for it, before it is taken to stay where it is:
/// Firefox 162 refuses some without a word (a `data:` URL). The others were
/// there 154 ms after the last word at most, measured with five processes
/// busy for each core.
const NEXT_WAIT: Duration = Duration::from_secs(1);

/// How a document fails that was given up: a 204, or one the page stopped or
/// went on to another instead of.
pub(super) const ABORTED: &str = "NS_BINDING_ABORTED";

/// The documents a tab commits from [`Documents::of`] on, which goes before
/// the command that loads one: Firefox answers it after the commit.
pub(super) struct Documents {
    events: EventFilter,
    /// The URL the call asks for, [`as_asked`].
    wanted: Option<String>,
    /// Whether the tab showed the page at [`Self::wanted`].
    showed: bool,
    /// The requests of documents, the latest last.
    asked: VecDeque<Asked>,
    shown: Option<Document>,
    /// How many documents were shown.
    commits: usize,
    /// The navigation of the first move of the page within itself told, if
    /// one was: none is named (empty) but for a fragment's.
    within: Option<String>,
    /// Whether Firefox answered the command before its page
    /// ([`Self::note_early`]).
    early: bool,
    /// Whether the page shown started a navigation that asked for nothing
    /// yet: one to `about:blank` or a `blob:` never does.
    leaves: bool,
    /// When the tab last told something of a page to come.
    told: Instant,
    /// The navigation started since a page was shown: it commits nothing when
    /// it shows one Firefox kept (its back-forward cache).
    started: Option<String>,
    /// The last failure of a document told.
    failed: Option<Failure>,
}

/// A failure of a document.
struct Failure {
    reason: String,
    url: String,
    /// Whether the document was asked for since the call.
    ours: bool,
}

/// A request of a document.
struct Asked {
    navigation: String,
    request: String,
    url: String,
    state: State,
}

/// What became of the request of a document.
#[derive(Clone, Copy, PartialEq)]
enum State {
    /// Its server is to answer.
    Sent,
    /// Its document is to be shown: it was answered, or failed, and Firefox
    /// shows its page for that.
    Answered,
    /// Its document was shown, or none will be.
    Over,
}

/// A document of a tab.
struct Document {
    navigation: Option<String>,
    /// The request it comes from, when the tab told one.
    request: Option<String>,
    /// Its URL, as the page last changed it.
    url: String,
    /// Whether the tab told its `load`.
    loaded: bool,
}

impl Documents {
    /// Of `tab`.
    pub(super) fn of(tab: &Tab) -> Self {
        Self::told_by(tab.events())
    }

    /// Of `tab`, for a call that loads `url`.
    pub(super) fn loading(tab: &Tab, url: &str) -> Self {
        let wanted = Some(as_asked(url));
        Self {
            wanted,
            ..Self::of(tab)
        }
    }

    fn told_by(events: EventFilter) -> Self {
        Self {
            events,
            wanted: None,
            showed: false,
            asked: VecDeque::new(),
            shown: None,
            commits: 0,
            within: None,
            early: false,
            leaves: false,
            told: Instant::now(),
            started: None,
            failed: None,
        }
    }

    /// Runs `command`, noting what the tab tells meanwhile: read after it,
    /// the first events of a page with thousands of requests were gone.
    pub(super) async fn during<T>(&mut self, command: impl Future<Output = T>) -> T {
        self.until(command, |_| None).await
    }

    /// What Firefox answered the command that loads a page of `tab`, in its
    /// `reply`: nothing once it outlasts the command timeout, as the
    /// navigation goes on. One failed by a link of an application
    /// ([`to_an_application`]) is answered, with nothing, when the page that
    /// went there [`Self::stays`]. So is one given up ([`ABORTED`]) once the
    /// tab showed its page, which is followed as any other: Firefox 162 gives
    /// up a page that goes on to another by script when the call came as the
    /// page before was going on to one (#430). A URL that gives no page (a
    /// 204) is given up with none shown.
    pub(super) async fn answer(
        &mut self,
        tab: &Tab,
        reply: BidiResult<WsResponse>,
    ) -> BidiResult<Option<Value>> {
        let failure = match reply {
            Ok(reply) => return Ok(Some(reply.result.unwrap_or_else(|| json!({})))),
            Err(BidiError::Timeout { .. }) => return Ok(None),
            Err(failure) => failure,
        };
        let left = to_an_application(&failure);
        if !left && !failure.to_string().ends_with(ABORTED) {
            return Err(failure);
        }
        self.at(tab).await;
        let followed = if left { self.stays() } else { self.showed };
        followed.then(|| Some(json!({}))).ok_or(failure)
    }

    /// Notes whether Firefox gave `answer` before the page of the command:
    /// it does as the page the tab leaves gives itself another URL (a timer,
    /// or its `beforeunload` or `pagehide` handler, that calls
    /// `replaceState`), up to some ms before it says that the tab goes. The
    /// page is to come then. A move within the page that is the command's own
    /// is told by the navigation answered.
    pub(super) fn note_early(&mut self, answer: &Value) {
        let own = answer["navigation"].as_str();
        let within = self.within.as_deref();
        self.early = self.shown.is_none() && within.is_some() && within != own;
        if self.early && self.asked.is_empty() {
            (self.leaves, self.told) = (true, Instant::now());
        }
    }

    /// Whether the tab stays on a page of the call, whose navigation failed
    /// as it went to a link of an application: Firefox loads no more of it,
    /// so it is over, and the call ends there, as on Chrome.
    fn stays(&mut self) -> bool {
        let goes_on = self.goes_on();
        let page = self.shown.as_mut();
        let page = page.filter(|page| !goes_on && !is_error_page(&page.url));
        page.map(|page| page.loaded = true).is_some()
    }

    /// Waits, until `deadline`, for the page the tab ends on to load; `false`
    /// when it did not. The tab tells its `load`, or `page_says` so, asked
    /// again until it does: a page Firefox kept fires none, nor does one that
    /// stopped loading. One that goes on to another first fires none either,
    /// and says that it is complete: the other is waited for. The tab tells
    /// that it goes on before the page answers (measured on Firefox 162, over
    /// 1,400 loads).
    pub(super) async fn finished<F: Future<Output = Option<Value>>>(
        &mut self,
        deadline: Instant,
        page_says: impl Fn() -> F,
    ) -> bool {
        loop {
            let commits = self.commits;
            let says = async { Some(holds_before(deadline, &page_says).await) };
            // Unless the tab tells first.
            let told = |told: &Self| (told.loaded() || told.goes_on()).then_some(None);
            let says = self.until(says, told).await;
            self.read().await;
            if self.loaded() || Instant::now() >= deadline {
                return self.loaded();
            }
            match says {
                Some(says) if commits == self.commits && !self.goes_on() => return says,
                _ => self.next_page(deadline).await,
            }
        }
    }

    /// Waits for the page the tab goes on to: until it shows it, gives it up
    /// or tells nothing more of it ([`NEXT_WAIT`]), or until `deadline`. Not
    /// once the one shown has loaded: it is where the call ends.
    async fn next_page(&mut self, deadline: Instant) {
        while self.goes_on() && !self.loaded() {
            let until = match self.awaits(State::Sent) {
                true => deadline,
                false => deadline.min(self.told + NEXT_WAIT),
            };
            match tokio::time::timeout_at(until, self.events.next()).await {
                Ok(Some(Ok(event))) => self.note(&event),
                Ok(Some(Err(_))) => {}
                Ok(None) | Err(_) => self.end_all(),
            }
        }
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
            "network.responseStarted" | "network.responseCompleted" => {
                self.becomes(request_in(params), State::Answered);
            }
            "network.fetchError" => self.fails(params),
            "browsingContext.downloadWillBegin" => self.saves(params),
            "browsingContext.navigationStarted" => {
                self.started = text("navigation");
                // Without a page shown it is the call's own: one Firefox
                // kept commits nothing.
                self.leaves = self.shown.is_some() || self.early;
                self.told = Instant::now();
            }
            "browsingContext.navigationCommitted" => {
                let (navigation, url) = (text("navigation"), text("url").unwrap_or_default());
                let request = self.request_of(navigation.as_deref(), &url);
                self.showed |= self.is_wanted(request.as_deref(), &url);
                self.shown = Some(Document {
                    request,
                    navigation,
                    url,
                    loaded: false,
                });
                self.commits += 1;
                self.started = None;
                self.end_all();
            }
            "browsingContext.load" => {
                if let Some(shown) = self.shown.as_mut() {
                    shown.loaded = true;
                }
            }
            "browsingContext.historyUpdated" | "browsingContext.fragmentNavigated" => {
                let navigation = || text("navigation").unwrap_or_default();
                self.within.get_or_insert_with(navigation);
                if let (Some(shown), Some(url)) = (self.shown.as_mut(), text("url")) {
                    shown.url = url;
                }
            }
            _ => {}
        }
    }

    /// Whether the page at `url`, which comes from `request`, is the one the
    /// call asks for, or where that one redirects. A `file:` page tells no
    /// request.
    fn is_wanted(&self, request: Option<&str>, url: &str) -> bool {
        let hops = self.asked.iter();
        let hops = hops.filter(|asked| Some(&*asked.request) == request);
        let mut urls = hops.map(|asked| &*asked.url).chain([url]);
        urls.any(|url| self.wanted == Some(as_asked(url)))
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
            state: State::Sent,
        });
        self.leaves = false;
        self.told = Instant::now();
    }

    /// Notes what became of `request`, when it is a document's to come.
    fn becomes(&mut self, request: Option<&str>, state: State) {
        for asked in &mut self.asked {
            if Some(&*asked.request) == request && asked.state != State::Over {
                (asked.state, self.told) = (state, Instant::now());
            }
        }
    }

    /// Notes that the tab goes on to none of the documents asked for: it
    /// shows one, or stays where it is.
    fn end_all(&mut self) {
        self.leaves = false;
        for asked in &mut self.asked {
            asked.state = State::Over;
        }
    }

    /// Whether a document to come is in `state`.
    fn awaits(&self, state: State) -> bool {
        self.asked.iter().any(|asked| asked.state == state)
    }

    /// Whether the tab goes on to a page it does not show yet.
    fn goes_on(&self) -> bool {
        self.leaves || self.awaits(State::Sent) || self.awaits(State::Answered)
    }

    /// Whether the page shown has loaded.
    fn loaded(&self) -> bool {
        self.shown.as_ref().is_some_and(|shown| shown.loaded)
    }

    /// Whether the tab shows a page of the call whose `load` it did not tell:
    /// Firefox answered as the page went on to another, gave itself another
    /// URL (`pushState`, a fragment) or stopped loading. Or it answered before
    /// that page.
    pub(super) fn still_loads(&self) -> bool {
        self.early || self.shown.is_some() && !self.loaded()
    }

    /// Notes the failure `params` tell when it is a document's: Firefox shows
    /// its page for it, but for one [`ABORTED`].
    fn fails(&mut self, params: &Value) {
        let text = |at: &str| params.pointer(at).and_then(Value::as_str);
        if text("/navigation").is_none() {
            return;
        }
        let reason = text("/errorText").unwrap_or("network error");
        let request = request_in(params);
        self.becomes(
            request,
            match reason {
                ABORTED => State::Over,
                _ => State::Answered,
            },
        );
        self.failed = Some(Failure {
            reason: reason.to_string(),
            url: text("/request/url").unwrap_or_default().to_string(),
            ours: self.asked.iter().any(|a| Some(&*a.request) == request),
        });
    }

    /// Notes the document `params` tell that Firefox saves: it shows none.
    fn saves(&mut self, params: &Value) {
        let text = |key: &str| params.get(key).and_then(Value::as_str);
        let navigation = text("navigation");
        let mut asked = self.asked.iter();
        self.failed = Some(Failure {
            reason: crate::handler::navigation::DOWNLOAD.to_string(),
            url: text("url").unwrap_or_default().to_string(),
            ours: asked.any(|a| Some(&*a.navigation) == navigation),
        });
        self.end_all();
    }

    /// The URL `tab` is at, if Firefox tells it: asked for before the rest is
    /// read, so that all the tab told before Firefox answered the command is.
    /// Asked once more when the page the tab told of is at another: it may
    /// have given itself one meanwhile.
    pub(super) async fn at(&mut self, tab: &Tab) -> Option<String> {
        let mut now = None;
        for _ in 0..2 {
            now = self.during(url_now(tab)).await;
            self.read().await;
            if !self.left_for(now.as_deref()) {
                break;
            }
        }
        now
    }

    /// Whether the tab, `now` at that URL, shows another page than the one it
    /// told of: one Firefox kept, which it tells nothing of when a script of
    /// the page goes back to it. Not about:blank, which a tab shows for a
    /// moment as it goes on to another site (#360).
    fn left_for(&self, now: Option<&str>) -> bool {
        let now = now.filter(|now| *now != "about:blank");
        let shown = self.shown.as_ref();
        now.is_some_and(|now| shown.is_some_and(|shown| shown.url != now))
    }

    /// Whether the call moves `tab`: to another page, which it shows since or
    /// asked for, or within its own.
    pub(super) async fn moves(&mut self, tab: &Tab) -> bool {
        self.at(tab).await;
        self.shown.is_some() || !self.asked.is_empty() || self.within.is_some()
    }

    /// Whether the tab showed another since, as far as it told.
    pub(super) fn shows_another(&self) -> bool {
        self.commits > 0
    }

    /// The failure of the page the tab ended on, if it is one: Firefox tells
    /// it (`network.fetchError`), then commits its page for it, which never
    /// fires `load`. It tells nothing of some (a port it blocks): its page
    /// names them. A failure told of another page the tab went on to is none
    /// while a page is shown. With no page shown, it is of a history move, or
    /// of a command answered before its page (`answered`: Firefox said that
    /// the navigation succeeded), whose document was asked for since: one
    /// asked for before is of a page that was going on to another, which the
    /// move cut short.
    pub(super) fn failure(&mut self, answered: bool) -> Option<BackendError> {
        let told = self.failed.take();
        let failure = match &self.shown {
            Some(shown) if is_error_page(&shown.url) => told
                .filter(|told| told.reason != ABORTED)
                .or_else(|| named_by(&shown.url)),
            Some(_) => None,
            None => told.filter(|told| told.ours && (!answered || self.early)),
        }?;
        Some(BackendError::Navigation {
            reason: failure.reason,
            url: failure.url,
        })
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
    /// the command that loaded one, and `now` the URL the tab is at, else the
    /// one `requested`, for a page that commits none: the one it was, also
    /// moved within itself, or one Firefox kept ([`Self::left_for`]).
    pub(super) fn outcome(
        self,
        (now, requested): (Option<String>, &str),
        mut browser: Value,
    ) -> NavigationOutcome {
        let left = self.left_for(now.as_deref());
        if left && let Some(ids) = browser.as_object_mut() {
            // They are of the page left.
            ids.remove("navigation");
        }
        // One Firefox kept commits nothing either, but says that it starts.
        let same_page = self.shown.is_none() && self.started.is_none();
        let shown = self.shown.filter(|_| !left).unwrap_or(Document {
            navigation: self.started,
            request: None,
            url: now.unwrap_or_else(|| requested.to_string()),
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
            same_page,
            browser,
            ..Default::default()
        }
    }
}

/// `url` as the request of its document names it.
pub(super) fn as_asked(url: &str) -> String {
    without_userinfo(url.split('#').next().unwrap_or(url))
}

/// The id of the request `params` tell of.
fn request_in(params: &Value) -> Option<&str> {
    params.pointer("/request/request").and_then(Value::as_str)
}

/// Whether `failure` is how Firefox fails a navigation to a link of an
/// application (`mailto:`), that of a page that goes to one as it loads too:
/// no application takes it, or one does.
fn to_an_application(failure: &BidiError) -> bool {
    let said = failure.to_string();
    let codes = ["NS_ERROR_UNKNOWN_PROTOCOL", "NS_ERROR_NO_CONTENT"];
    codes.iter().any(|code| said.ends_with(code))
}

/// Whether `url` is one of Firefox's own pages for a load that failed
/// (`about:neterror`, `about:certerror`).
fn is_error_page(url: &str) -> bool {
    url.starts_with("about:") && url.contains("error?")
}

/// The failure Firefox's page for it, at `url`, names: its code (`e`) and the
/// URL that failed (`u`).
fn named_by(url: &str) -> Option<Failure> {
    let url = url::Url::parse(url).ok()?;
    let named = |key: &str| {
        let mut pairs = url.query_pairs();
        pairs.find_map(|(name, value)| (name == key).then(|| value.into_owned()))
    };
    Some(Failure {
        reason: named("e")?,
        url: named("u")?,
        ours: true,
    })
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

    /// The outcome on a tab at `now` which told `told`, for a command
    /// answered with `browser`.
    async fn outcome(told: Vec<Told>, now: &str, browser: Value) -> NavigationOutcome {
        let (mut documents, tell) = listening(64);
        tell(told);
        documents.read().await;
        documents.outcome((Some(now.to_string()), "http://a/asked"), browser)
    }

    /// #253 (Firefox): a history move names the navigation of the document
    /// it shows, the last one when it went on to another; one to a page
    /// Firefox kept names the navigation started, which commits nothing, and
    /// one within the document none. Both are at the URL of the tab. The last
    /// alone leaves the page as it was, with what is paused in it (#463).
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
            let outcome = outcome(told, url, json!({})).await;
            let named = outcome.browser.get("navigation").and_then(Value::as_str);
            assert_eq!((named, &*outcome.url), (navigation, url));
            assert_eq!(outcome.same_page, navigation.is_none());
        }
    }

    /// Firefox: a page whose script goes back, as it loads, to one Firefox
    /// kept is left for that one, of which it tells nothing, or its
    /// navigation alone: the reply is of the page the tab is at, with none
    /// of the ids of the one left (#425: it named that one, with the tab on
    /// the other). When Firefox does not say where it is, or says
    /// about:blank, it is of the page told of.
    #[tokio::test]
    async fn a_page_left_for_one_firefox_kept_is_not_the_one_named() {
        let kept = "http://a/kept";
        let answer = json!({"navigation": "n1", "url": FIRST});
        let starts = [first_shown(), vec![starts("n4", kept)]].concat();
        for (told, navigation) in [(first_shown(), Value::Null), (starts, json!("n4"))] {
            // Given a tab at a page it told nothing of, When it is named
            let outcome = outcome(told, kept, answer.clone()).await;
            // Then it is alone, without a request of its own
            assert_eq!((&*outcome.url, outcome.document), (kept, None));
            assert_eq!(outcome.browser["url"], kept);
            assert_eq!(outcome.browser["navigation"], navigation);
        }
        for now in [None, Some("about:blank".to_string())] {
            let (mut documents, tell) = listening(64);
            tell(first_shown());
            documents.read().await;
            let unsaid = documents.outcome((now, "http://a/asked"), answer.clone());
            assert_eq!((&*unsaid.url, &unsaid.browser), (FIRST, &answer));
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

    /// What the tab tells of a page it goes on to: its navigation starts,
    /// its request is sent, answered or ends with `error`, it is shown, saved
    /// or loaded.
    fn starts(navigation: &str, url: &str) -> Told {
        event("navigationStarted", navigation, url)
    }

    fn commits(navigation: &str, url: &str) -> Told {
        event("navigationCommitted", navigation, url)
    }

    fn loads(url: &str) -> Told {
        event("load", "n1", url)
    }

    fn answers(id: &str) -> Told {
        let params =
            json!({"context": "ctx-0", "navigation": "n1", "request": {"request": id, "url": ""}});
        ("network.responseStarted".to_string(), params)
    }

    fn ends(id: &str, error: &str) -> Told {
        let request = json!({"request": id, "url": SECOND});
        let params =
            json!({"context": "ctx-0", "navigation": "n1", "errorText": error, "request": request});
        ("network.fetchError".to_string(), params)
    }

    /// The first page, asked for and shown, not loaded.
    fn first_shown() -> Vec<Told> {
        vec![
            asks_document("n1", "r1", FIRST),
            answers("r1"),
            commits("n1", FIRST),
        ]
    }

    /// Firefox: a failure it tells nothing of, as of a port it blocks, is
    /// the one its page names: with its code and its URL, not those of a page
    /// given up for that one.
    #[tokio::test]
    async fn a_failure_told_of_by_its_page_alone_is_named() {
        let blocked = "about:neterror?e=deniedPortAccess&u=http%3A//127.0.0.1%3A9/%3Fq%3D1&c=UTF-8&d=This%20address";
        let page = commits("n2", blocked);
        let given_up = vec![asks_document("n2", "r2", SECOND), ends("r2", ABORTED)];
        for before in [vec![], first_shown(), given_up] {
            // Given a tab that ends on such a page
            let (mut documents, tell) = listening(64);
            tell([before, vec![page.clone()]].concat());
            documents.read().await;
            // When its failure is asked for, Then it is what the page says
            let failure = documents.failure(true).unwrap().to_string();
            let expected = "Navigation failed: deniedPortAccess (http://127.0.0.1:9/?q=1)";
            assert_eq!(failure, expected);
        }
    }

    /// Firefox: a page that goes to a link of an application as it loads
    /// fails the command that loaded it, and is where the call ends all the
    /// same. No other failure is of the page shown, nor is this one when the
    /// tab shows none, its page for a failure, or is to show another.
    #[tokio::test]
    async fn a_page_that_goes_to_an_application_is_over() {
        let goes_on = [first_shown(), vec![asks_document("n2", "r2", SECOND)]].concat();
        let error_page = vec![commits(
            "n1",
            "about:neterror?e=unknownProtocolFound&u=foo%3Abar",
        )];
        for (told, stays) in [
            (first_shown(), true),
            (first_shown()[..2].to_vec(), false),
            (goes_on, false),
            (error_page, false),
        ] {
            // Given a tab that told `told`, When its navigation fails so
            let (mut documents, tell) = listening(64);
            tell(told);
            documents.read().await;
            // Then the page shown is over, if there is one
            assert_eq!((documents.stays(), documents.loaded()), (stays, stays));
        }
        for (code, so) in [
            ("NS_ERROR_UNKNOWN_PROTOCOL", true),
            ("NS_ERROR_NO_CONTENT", true),
            ("NS_ERROR_NET_RESET", false),
        ] {
            let failure = BidiError::ProtocolError {
                error: "unknown error".to_string(),
                message: format!("Error: {code}"),
                stacktrace: None,
            };
            assert_eq!(to_an_application(&failure), so, "{code}");
        }
    }

    /// #430 (Firefox): the page of a call is known to have been shown though
    /// the tab is on another by then, under the navigation the call gave it or
    /// the next one, by its URL or the one that redirected there, with its
    /// request told or not (`file:`); not the page the one before was going on
    /// to, shown under the call's navigation, nor one given up with no page (a
    /// 204).
    #[tokio::test]
    async fn the_page_of_a_call_shown_and_left_is_known() {
        let hop = "http://user:secret@a/hop#there";
        let before = [commits("n1", "http://a/before"), starts("n2", FIRST)];
        let shown_since = [&before[..], &[commits("n2", FIRST), starts("n3", SECOND)]].concat();
        let asked = [asks_document("n1", "r1", FIRST)];
        let redirected = [asks_document("n1", "r1", "http://a/hop"), asked[0].clone()];
        let given_up = [ends("r1", ABORTED), commits("n1", "http://a/before")];
        for (told, requested, showed) in [
            ([&asked[..], &shown_since].concat(), FIRST, true),
            ([&redirected[..], &shown_since].concat(), hop, true),
            (shown_since.clone(), FIRST, true),
            ([&asked[..], &shown_since].concat(), SECOND, false),
            ([&asked[..], &before].concat(), FIRST, false),
            ([&asked[..], &given_up].concat(), FIRST, false),
            (vec![], FIRST, false),
        ] {
            // Given a call that asks for a page, of a tab that told so
            let (mut documents, tell) = listening(64);
            documents.wanted = Some(as_asked(requested));
            // When what the tab told is read
            tell(told);
            documents.read().await;
            // Then whether it showed the page is known
            assert_eq!(documents.showed, showed, "{requested}");
        }
    }

    /// What the page a tab shows answers, asked from each time (in ms) on.
    type Says<'a> = &'a [(u64, Option<bool>)];

    /// Whether the page a tab ends on loaded before 30 s passed, its URL, how
    /// many times it was asked, and after how many ms: of a tab that told
    /// `told`, whose page `says` whether it is complete, 1 ms after it is
    /// asked, and that tells each of `later` that many ms on.
    async fn finished(
        told: Vec<Told>,
        says: Says<'_>,
        later: Vec<(u64, Told)>,
    ) -> (bool, Option<String>, usize, u64) {
        let (mut documents, tell) = listening(1024);
        tell(told);
        documents.read().await;
        let start = Instant::now();
        let ms = || u64::try_from(start.elapsed().as_millis()).unwrap();
        let asked = std::cell::Cell::new(0);
        let page_says = async || {
            asked.set(asked.get() + 1);
            let now = ms();
            tokio::time::sleep(Duration::from_millis(1)).await;
            says.iter()
                .rfind(|(from, _)| *from <= now)?
                .1
                .map(Value::Bool)
        };
        let telling = async {
            for (at, told) in later {
                tokio::time::sleep_until(start + Duration::from_millis(at)).await;
                tell(vec![told]);
            }
            std::future::pending::<()>().await;
        };
        let deadline = start + Duration::from_secs(30);
        // What the tab tells comes before what the page answers then.
        let finished = tokio::select! {
            biased;
            () = telling => unreachable!(),
            finished = documents.finished(deadline, page_says) => finished,
        };
        (finished, documents.shown.map(|d| d.url), asked.get(), ms())
    }

    /// Firefox: a page is over once its `load` is told, asked nothing, or
    /// once it says so, asked again until it does: a page Firefox kept fires
    /// none, nor does one that stopped loading (`window.stop()`). One that
    /// gives itself another URL as it loads is still to load, though Firefox
    /// answered at that change (#425). One that does not answer has not
    /// loaded.
    #[tokio::test(start_paused = true)]
    async fn a_page_is_over_as_it_loads_or_says_so() {
        let told = |more: &[Told]| [&first_shown()[..], more].concat();
        let pushed = event("historyUpdated", "n9", SECOND);
        let kept = vec![starts("n4", FIRST)];
        let complete: Says = &[(0, Some(true))];
        let loading: Says = &[(0, Some(false)), (40, Some(true))];
        for (told, says, later, expected) in [
            (
                told(&[loads(FIRST)]),
                complete,
                vec![],
                (true, Some(FIRST), 0, 0),
            ),
            (told(&[]), complete, vec![], (true, Some(FIRST), 1, 1)),
            (
                told(&[pushed]),
                loading,
                vec![],
                (true, Some(SECOND), 3, 43),
            ),
            (
                told(&[]),
                loading,
                vec![(30, loads(FIRST))],
                (true, Some(FIRST), 2, 30),
            ),
            (kept, complete, vec![], (true, None, 1, 1)),
            (told(&[]), &[(0, None)], vec![], (false, Some(FIRST), 1, 1)),
        ] {
            let (over, url, asked, ms) = expected;
            let expected = (over, url.map(str::to_string), asked, ms);
            assert_eq!(finished(told, says, later).await, expected);
        }
    }

    /// Firefox: a page that goes on to another by script before its `load`
    /// fires none, and says that it is complete: the other is waited for,
    /// from its server's answer to its `load`, and so is the one that goes on
    /// to. The tab tells that it goes on as its navigation starts, or, as the
    /// page loads itself again, by a request alone. A page that goes on from
    /// its `load` handler has loaded, and is the one.
    #[tokio::test(start_paused = true)]
    async fn the_page_gone_on_to_is_waited_for() {
        const THIRD: &str = "http://a/third";
        let (start, asks) = (starts("n2", SECOND), asks_document("n2", "r2", SECOND));
        let on = vec![start.clone(), asks.clone()];
        // The other is answered, shown 10 ms later, and loads half a second on
        let second = |at| {
            vec![
                (at, answers("r2")),
                (at + 10, commits("n2", SECOND)),
                (at + 500, loads(SECOND)),
            ]
        };
        // Told while the page is asked, before it answers
        let as_asked = vec![(1, start), (1, asks.clone())];
        let itself = vec![(20, commits("n1", FIRST)), (30, loads(FIRST))];
        let blank = vec![
            (20, commits("n2", "about:blank")),
            (25, loads("about:blank")),
        ];
        let further = vec![
            (10, commits("n2", SECOND)),
            (10, starts("n3", THIRD)),
            (20, commits("n3", THIRD)),
            (30, loads(THIRD)),
        ];
        for (more, later, (url, ms)) in [
            (on.clone(), second(9_000), (SECOND, 9_500)),
            (vec![], [as_asked, second(300)].concat(), (SECOND, 800)),
            (vec![asks_document("n1", "r2", FIRST)], itself, (FIRST, 30)),
            (
                vec![starts("n2", "about:blank")],
                blank,
                ("about:blank", 25),
            ),
            (on.clone(), further, (THIRD, 30)),
            (vec![asks, loads(FIRST)], second(50), (FIRST, 0)),
            (on, vec![(5, loads(FIRST))], (FIRST, 5)),
        ] {
            // Given a page that goes on, complete, and another that loads
            let told = [first_shown(), more].concat();
            let says: Says = &[(0, Some(true)), (10, Some(false))];
            // When the page the tab ends on is waited for, Then it is the other
            let (over, shown, _, took) = finished(told, says, later).await;
            assert_eq!((over, shown.as_deref(), took), (true, Some(url), ms));
        }
    }

    /// Firefox: a page that goes on to what shows no page is over as the tab
    /// gives that up: a 204 or a `window.stop()` (its request is aborted), a
    /// download, or, told nothing of, a URL Firefox refuses. One a script
    /// goes to instead of another, whose request is aborted, is still to come,
    /// whatever navigation Firefox names with it. A server that never answers
    /// is waited for until the deadline.
    #[tokio::test(start_paused = true)]
    async fn a_page_that_goes_on_to_none_is_over() {
        let aborted = |id| ends(id, "NS_BINDING_ABORTED");
        let on = || vec![starts("n2", SECOND), asks_document("n2", "r2", SECOND)];
        let saved = event("downloadWillBegin", "n2", SECOND);
        let instead = vec![
            starts("n2", SECOND),
            starts("n3", SECOND),
            asks_document("n3", "r3", SECOND),
            asks_document("n3", "r2", "http://a/x"),
        ];
        let restarted = [on(), vec![starts("n3", SECOND), aborted("r2")]].concat();
        // Told whole while the page is asked, before it answers
        let at_once = [on(), vec![answers("r2"), aborted("r2")]].concat();
        let at_once = at_once.into_iter().map(|told| (1, told)).collect();
        let shown_at = |ms| vec![(ms, commits("n3", SECOND)), (ms, loads(SECOND))];
        let silent = u64::try_from(NEXT_WAIT.as_millis()).unwrap();
        for (more, later, expected) in [
            (
                on(),
                vec![(70, answers("r2")), (70, aborted("r2"))],
                (true, FIRST, 71),
            ),
            (vec![], at_once, (true, FIRST, 2)),
            (on(), vec![(40, aborted("r2"))], (true, FIRST, 41)),
            (
                on(),
                vec![(20, answers("r2")), (25, saved)],
                (true, FIRST, 26),
            ),
            (on(), vec![(20, answers("r2"))], (true, FIRST, 21 + silent)),
            (
                instead,
                [vec![(5, aborted("r2"))], shown_at(600)].concat(),
                (true, SECOND, 600),
            ),
            (restarted, shown_at(700), (true, SECOND, 700)),
            (on(), vec![], (false, FIRST, 30_000)),
        ] {
            // Given a page that goes on, complete, to none or to another
            let told = [first_shown(), more].concat();
            // When the page the tab ends on is waited for
            let (over, shown, _, took) = finished(told, &[(0, Some(true))], later).await;
            // Then it is the one it shows, once nothing is to come
            assert_eq!(
                (over, shown.as_deref(), took),
                (expected.0, Some(expected.1), expected.2)
            );
        }
    }

    /// Firefox: what a page says counts for it alone: not for the one the tab
    /// shows by the time it is read, nor for the one a history move asked
    /// for, not shown yet, while the page before still answers.
    #[tokio::test(start_paused = true)]
    async fn a_page_speaks_for_itself() {
        let says: Says = &[(0, Some(true)), (1, Some(false))];
        let shown = |ms, url| vec![(ms, commits("n1", url)), (ms + 200, loads(url))];
        // Given a page that says it is complete as another is shown, and a
        // move whose page is asked for, answered, and shown later
        let crossed = [vec![(1, starts("n2", SECOND))], shown(1, SECOND)].concat();
        let asked = first_shown()[..2].to_vec();
        for (told, later, expected) in [
            (first_shown(), crossed, (SECOND, 201)),
            (asked, shown(90, FIRST), (FIRST, 290)),
        ] {
            // When the page is waited for, Then it is the one shown, loaded
            let (over, url, _, took) = finished(told, says, later).await;
            assert_eq!(
                (over, url.as_deref(), took),
                (true, Some(expected.0), expected.1)
            );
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
        let gone_on = outcome(told, SECOND, answered.clone()).await;
        assert_eq!(
            (&*gone_on.url, gone_on.document.as_deref()),
            (SECOND, Some("r2"))
        );
        assert_eq!(gone_on.browser, json!({"navigation": "n2", "url": SECOND}));
        // And a tab that moved within its page: the ids are the answer's
        let moved = vec![event("fragmentNavigated", "n1", "http://a/now")];
        let answered = json!({"navigation": "n1", "url": "http://a/now"});
        let moved = outcome(moved, "http://a/now", answered).await;
        assert_eq!((&*moved.url, moved.document), ("http://a/now", None));
        assert_eq!(moved.browser["navigation"], "n1");
    }
}
