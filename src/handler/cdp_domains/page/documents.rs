//! The documents a tab shows while a call loads one (Chrome).
//!
//! A page may go on to another by script as it loads, and the tab then
//! commits both: a reply with the URL of one, read from the tab's history,
//! and the HTTP status of the other, looked up by the navigation the call
//! started, told of a page that is neither (#425). The tab's `Page` events
//! name each document it commits with its URL and its loader id, the id of
//! its request, and tell when it finished loading: all a reply says of a
//! page comes from them, so it is of one document.

use crate::handler::cdp_domains::cdp_target::CdpTarget;
use crate::handler::navigation::{NOT_LOADED_NOTE, NavigationOutcome};
use cdp_browser_lite::{EventFilter, WsResponse};
use serde_json::{Value, json};
use tokio::time::Instant;
use tokio_stream::StreamExt;

/// The documents a tab commits from [`Documents::of`] on, which goes before
/// the command that loads one: its events can come before its reply.
pub(crate) struct Documents {
    pub(crate) events: EventFilter,
    /// The loader of the call's navigation until it commits: a document
    /// committed before is of a navigation started before the call's.
    awaited: Option<String>,
    shown: Option<Document>,
}

/// A document of a tab's top frame.
#[derive(Debug, Clone, PartialEq)]
struct Document {
    frame: String,
    loader: String,
    /// Its URL, as the page last changed it.
    url: String,
    /// How it was done loading, once it was.
    over: Option<Over>,
}

/// How a document is done loading.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Over {
    /// It fired `load`, or the back-forward cache kept it.
    Loaded,
    /// It stopped without its `load`, and fires none: it called
    /// `window.stop()` or went to a URL that shows no page (a download, a
    /// 204), or its script goes back to a page the back-forward cache kept,
    /// shown a moment later.
    Stopped,
}

impl Document {
    /// The one `frame` describes, a `Page.Frame`: at the URL that failed
    /// when it is Chrome's error page.
    fn of(frame: &Value) -> Option<Self> {
        let text = |key: &str| frame.get(key).and_then(Value::as_str);
        let fragment = text("urlFragment").unwrap_or_default();
        let url = match text("unreachableUrl").filter(|url| !url.is_empty()) {
            Some(failed) => failed.to_string(),
            None => format!("{}{fragment}", text("url")?),
        };
        Some(Self {
            frame: text("id")?.to_string(),
            loader: text("loaderId")?.to_string(),
            url,
            over: None,
        })
    }
}

impl Documents {
    /// Of the tab of `target`.
    pub(crate) fn of(target: &CdpTarget) -> Self {
        Self {
            events: target.on_domain("Page"),
            awaited: None,
            shown: None,
        }
    }

    /// Counts the documents from the one of `loader` on, the navigation
    /// the call started. A `load` before its commit is the previous
    /// document's, still loading when the navigation started: answering on
    /// it let the agent's next navigation cancel the new page before it was
    /// in the history (ISSUE-94).
    pub(crate) fn awaiting(&mut self, loader: &str) {
        self.awaited = Some(loader.to_string());
    }

    /// Notes what `event` tells; whether it moved the tab, to another
    /// document or within the one it shows.
    fn note(&mut self, event: &WsResponse) -> bool {
        let (Some(method), Some(params)) = (event.method.as_deref(), event.params.as_ref()) else {
            return false;
        };
        if method == "Page.frameNavigated" {
            return self.committed(params);
        }
        let within = method == "Page.navigatedWithinDocument";
        let Some(shown) = self.shown.as_mut() else {
            return within;
        };
        let own = params["frameId"] == shown.frame.as_str();
        match method {
            "Page.loadEventFired" => shown.over = Some(Over::Loaded),
            "Page.frameStoppedLoading" if own => {
                shown.over = shown.over.or(Some(Over::Stopped));
            }
            "Page.navigatedWithinDocument" if own => {
                if let Some(url) = params["url"].as_str() {
                    shown.url = url.to_string();
                }
            }
            _ => {}
        }
        within
    }

    /// Notes the document a frame committed (`Page.frameNavigated`'s
    /// `params`), a frame's or one from before the call's navigation left
    /// out; whether it counts.
    fn committed(&mut self, params: &Value) -> bool {
        let frame = &params["frame"];
        let top = frame.get("parentId").is_none();
        let Some(mut document) = Document::of(frame).filter(|_| top) else {
            return false;
        };
        if params["type"] == "BackForwardCacheRestore" {
            document.over = Some(Over::Loaded);
        }
        if self.awaited.as_ref().is_some_and(|l| *l != document.loader) {
            return false;
        }
        self.awaited = None;
        self.shown = Some(document);
        true
    }

    /// Waits, until `deadline`, for the document the tab ends on to finish
    /// loading; `false` when it did not. A page that goes on to another
    /// before its `load` never fires it: the other's ends the wait.
    pub(crate) async fn finished(&mut self, deadline: Instant) -> bool {
        loop {
            let finished = self.over().is_some();
            // What came already is read first: another may be shown by now.
            let until = if finished { Instant::now() } else { deadline };
            match tokio::time::timeout_at(until, self.events.next()).await {
                Ok(Some(Ok(event))) => {
                    self.note(&event);
                }
                Ok(Some(Err(_))) => {}
                Ok(None) | Err(_) => return finished,
            }
        }
    }

    /// How the document shown is done loading, if it is.
    fn over(&self) -> Option<Over> {
        self.shown.as_ref()?.over
    }

    /// Whether the tab shows a document since: not the one it was, which may
    /// have moved within itself.
    pub(crate) fn shows_another(&self) -> bool {
        self.shown.is_some()
    }

    /// Waits, until `deadline`, for the tab to move: to another document,
    /// or within the one it shows (`pushState`, a fragment).
    pub(crate) async fn moved(&mut self, deadline: Instant) -> bool {
        while let Ok(Some(event)) = tokio::time::timeout_at(deadline, self.events.next()).await {
            if event.is_ok_and(|event| self.note(&event)) {
                return true;
            }
        }
        false
    }

    /// The outcome on the document the tab shows, with a note unless it
    /// `loaded`: `browser` is the reply to the command that loaded one, and
    /// `requested` the URL when Chrome tells none.
    pub(crate) async fn outcome(
        &mut self,
        target: &CdpTarget,
        (requested, mut browser): (&str, Value),
        loaded: bool,
    ) -> NavigationOutcome {
        // Without a commit the page is the one it was, at most moved within
        // it, and one that stopped may be left for another by now. Asked
        // before the rest is read, so that all the tab told by then is.
        let ask = self.shown.is_none() || self.over() == Some(Over::Stopped);
        let now = match ask {
            true => in_frame_tree(target).await,
            false => None,
        };
        while let Ok(Some(event)) =
            tokio::time::timeout(std::time::Duration::ZERO, self.events.next()).await
        {
            if let Ok(event) = event {
                self.note(&event);
            }
        }
        let there = |shown: &Document| {
            shown.over != Some(Over::Stopped)
                || now.as_ref().is_none_or(|now| now.loader == shown.loader)
        };
        let shown = self.shown.clone().filter(there);
        let (url, document) = match shown.or(now) {
            Some(shown) => (shown.url, Some(shown.loader)),
            None => {
                let url = super::navigate::committed_url(target).await;
                (url.unwrap_or_else(|| requested.to_string()), None)
            }
        };
        // The ids are the document's too, for who looks its request up.
        if let (Some(id), Some(loader)) = (browser.get_mut("loaderId"), &document) {
            *id = json!(loader);
        }
        NavigationOutcome {
            url,
            document,
            browser,
            notes: match loaded {
                true => Vec::new(),
                false => vec![NOT_LOADED_NOTE.to_string()],
            },
            status: None,
        }
    }
}

/// The document of the tab's top frame now (`Page.getFrameTree`).
async fn in_frame_tree(target: &CdpTarget) -> Option<Document> {
    let tree = target
        .send_raw_command("Page.getFrameTree", json!({}))
        .await
        .ok()?
        .result?;
    Document::of(tree.pointer("/frameTree/frame")?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::cdp_domains::tests::make_event;
    use std::time::Duration;

    /// The documents a tab whose events are `told` commits, those of the
    /// navigation of `awaited` on.
    fn documents(told: Vec<WsResponse>, awaited: Option<&str>) -> Documents {
        let (sender, events) = tokio::sync::broadcast::channel(64);
        for event in told {
            sender.send(event).unwrap();
        }
        // Chrome says no more: kept open, as the connection is.
        Box::leak(Box::new(sender));
        Documents {
            events: EventFilter::new(events, "Page"),
            awaited: awaited.map(str::to_string),
            shown: None,
        }
    }

    fn commit(loader: &str, url: &str) -> WsResponse {
        let frame = json!({"id": "F1", "loaderId": loader, "url": url});
        make_event("Page.frameNavigated", json!({"frame": frame}))
    }

    fn framed_commit(loader: &str) -> WsResponse {
        let frame = json!({"id": "F2", "parentId": "F1", "loaderId": loader, "url": "http://a/f"});
        make_event("Page.frameNavigated", json!({"frame": frame}))
    }

    fn load() -> WsResponse {
        make_event("Page.loadEventFired", json!({"timestamp": 1.0}))
    }

    fn stopped(frame: &str) -> WsResponse {
        make_event("Page.frameStoppedLoading", json!({"frameId": frame}))
    }

    /// Whether the document shown finished within a moment, and the one.
    async fn finished(documents: &mut Documents) -> (bool, Option<(String, String)>) {
        let soon = Instant::now() + Duration::from_millis(50);
        let finished = documents.finished(soon).await;
        let shown = documents.shown.clone().map(|d| (d.loader, d.url));
        (finished, shown)
    }

    fn shown(loader: &str, url: &str) -> Option<(String, String)> {
        Some((loader.to_string(), url.to_string()))
    }

    /// ISSUE-94: only the `load` of the document the navigation commits
    /// (its `frameNavigated` carries the reply's loader) ends the wait; a
    /// `load` before it is the previous document's, still loading when the
    /// navigation started: answering then let the next navigation cancel
    /// the page before it was in the history.
    #[tokio::test]
    async fn only_the_new_documents_load_ends_the_wait() {
        // Given the load of the previous document, the commit of a frame and
        // of a navigation before the call's, each with a load after it
        let stale = [
            load(),
            framed_commit("L2"),
            load(),
            commit("L0", "http://a/0"),
            load(),
        ];
        // When the wait for loader L2 reads them, Then they do not end it
        let mut documents = documents(stale.to_vec(), Some("L2"));
        assert_eq!(finished(&mut documents).await, (false, None));
        // But L2's commit followed by a load does
        let fresh = [&stale[..], &[commit("L2", "http://a/2"), load()]].concat();
        let mut documents = super::tests::documents(fresh, Some("L2"));
        assert_eq!(
            finished(&mut documents).await,
            (true, shown("L2", "http://a/2"))
        );
    }

    /// #425: a page that goes on to another by script before its `load`
    /// never fires it: the wait goes on to the other's, and what is known
    /// of the page, its URL and its request, is the other's. One committed
    /// after the first's `load`, by the time it is read, counts too.
    #[tokio::test]
    async fn the_document_gone_on_to_is_the_one_waited_for() {
        let first = commit("L1", "http://a/1");
        for before in [vec![first.clone()], vec![first, load(), stopped("F1")]] {
            // Given a page that went on to another, still loading
            let mut told = [&before[..], &[commit("L2", "http://a/2")]].concat();
            let mut loading = documents(told.clone(), Some("L1"));
            // When the wait reads it, Then it is not over
            assert_eq!(
                finished(&mut loading).await,
                (false, shown("L2", "http://a/2"))
            );
            // Until the other loads
            told.push(load());
            let mut loaded = documents(told, Some("L1"));
            assert_eq!(
                finished(&mut loaded).await,
                (true, shown("L2", "http://a/2"))
            );
        }
    }

    /// #425: a document that stops loading without its `load`, as one whose
    /// script goes to a download or a 204 or calls `window.stop()`, ends the
    /// wait as it stops: it took 30 s. A frame of it that stops does not,
    /// nor one of the previous page, which stops after the commit.
    #[tokio::test]
    async fn a_document_that_stops_loading_ends_the_wait() {
        // Given a document whose frame, or the previous page's, stopped
        let told = vec![commit("L1", "http://a/1"), stopped("F2")];
        // When the wait reads it, Then it is not over
        assert!(!finished(&mut documents(told.clone(), None)).await.0);
        // And once the document itself stops it is
        let told = [&told[..], &[stopped("F1")]].concat();
        assert!(finished(&mut documents(told, None)).await.0);
    }

    /// A page the back-forward cache kept has loaded as it is shown: it
    /// fires no `load`, and one that a script of the page loaded goes back to
    /// was waited for 30 s. One loaded again is waited for.
    #[tokio::test]
    async fn a_page_the_back_forward_cache_kept_has_loaded() {
        let back_to = |how: &str| {
            let frame = json!({"id": "F1", "loaderId": "L0", "url": "http://a/0"});
            make_event("Page.frameNavigated", json!({"frame": frame, "type": how}))
        };
        for (how, over) in [("BackForwardCacheRestore", true), ("Navigation", false)] {
            // Given a page that stops as its script goes back to another
            let told = vec![commit("L1", "http://a/1"), stopped("F1"), back_to(how)];
            // When the wait reads it, Then it is over with one kept alone
            let mut documents = documents(told, Some("L1"));
            let back = shown("L0", "http://a/0");
            assert_eq!(finished(&mut documents).await, (over, back), "{how}");
        }
    }

    /// #425: the URL of a document is the one its page last gave it, by its
    /// own moves alone, with the fragment it was asked with; and Chrome's
    /// error page is at the URL that failed.
    #[tokio::test]
    async fn the_url_is_the_one_the_page_last_had() {
        let within = |frame: &str, url: &str| {
            make_event(
                "Page.navigatedWithinDocument",
                json!({"frameId": frame, "url": url}),
            )
        };
        // Given a page with a fragment, which pushes a URL as its frame does
        let frame = json!({"id": "F1", "loaderId": "L1", "url": "http://a/1", "urlFragment": "#x"});
        let mut told = vec![
            make_event("Page.frameNavigated", json!({"frame": frame})),
            load(),
        ];
        let mut fragment = documents(told.clone(), None);
        assert_eq!(finished(&mut fragment).await.1, shown("L1", "http://a/1#x"));
        told.extend([
            within("F1", "http://a/pushed"),
            within("F2", "http://a/frame"),
        ]);
        let mut pushed = documents(told, None);
        assert_eq!(
            finished(&mut pushed).await.1,
            shown("L1", "http://a/pushed")
        );
        // And the error page of a URL that failed
        let failed = json!({"id": "F1", "loaderId": "L3", "url": "chrome-error://chromewebdata/", "unreachableUrl": "http://a/down"});
        let told = vec![
            make_event("Page.frameNavigated", json!({"frame": failed})),
            load(),
        ];
        let mut error_page = documents(told, None);
        assert_eq!(
            finished(&mut error_page).await.1,
            shown("L3", "http://a/down")
        );
    }

    /// A history move ends at the commit of its entry's document, or as the
    /// page moves within the one it shows; not at a frame's commit.
    #[tokio::test]
    async fn a_move_is_a_commit_or_one_within_the_document() {
        let soon = || Instant::now() + Duration::from_millis(50);
        let within = json!({"frameId": "F1", "url": "http://a/1#x"});
        let within = make_event("Page.navigatedWithinDocument", within);
        for (told, moves) in [
            (vec![load(), framed_commit("L9")], false),
            (vec![commit("L2", "http://a/2")], true),
            (vec![within], true),
        ] {
            assert_eq!(documents(told, None).moved(soon()).await, moves);
        }
    }
}
