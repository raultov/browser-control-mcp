use crate::handler::cdp_domains::event_pump::ListenerHandles;
use crate::handler::cdp_domains::log::LogState;
use crate::handler::cdp_domains::tracing::TracingState;
use crate::handler::cdp_domains::webmcp::{WebmcpAvailability, WebmcpState};
use crate::handler::dialogs::DialogState;
use crate::handler::isolation::Contexts;
use crate::handler::stay_local::Followed;
use crate::handler::{CustomState, DebuggerState, NetworkState};
use cdp_browser_lite::Tab;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::{Mutex, watch};

pub type TabId = String;

/// Per-tab domain state handles needed to wire the CDP listeners.
pub(crate) struct TabDomainStates {
    pub(crate) debugger: Arc<Mutex<DebuggerState>>,
    pub(crate) network: Arc<Mutex<NetworkState>>,
    pub(crate) log: Arc<Mutex<LogState>>,
    pub(crate) tracing: Arc<Mutex<TracingState>>,
    pub(crate) webmcp: Arc<Mutex<WebmcpState>>,
    pub(crate) dialog: Arc<Mutex<DialogState>>,
    pub(crate) routes: Arc<Mutex<crate::handler::routes::RouteState>>,
    pub(crate) emulation: Arc<Mutex<crate::handler::cdp_domains::page::emulate::Emulation>>,
    pub(crate) init_script: Arc<Mutex<crate::handler::init_script::InitScript>>,
}

pub(crate) struct TabEntry {
    pub(crate) tab: Tab,
    pub(crate) label: Option<String>,
    pub(crate) url: String,
    /// The browser context the tab is isolated in (#384); `None` for the
    /// browser's own, whose cookies and storage its tabs share.
    pub(crate) context: Option<String>,
    pub(crate) debugger_state: Arc<Mutex<DebuggerState>>,
    pub(crate) network_state: Arc<Mutex<NetworkState>>,
    pub(crate) log_state: Arc<Mutex<LogState>>,
    pub(crate) tracing_state: Arc<Mutex<TracingState>>,
    pub(crate) custom_state: Arc<Mutex<CustomState>>,
    pub(crate) webmcp_state: Arc<Mutex<WebmcpState>>,
    pub(crate) dialog_state: Arc<Mutex<DialogState>>,
    pub(crate) route_state: Arc<Mutex<crate::handler::routes::RouteState>>,
    /// What `emulate` set on the tab so far.
    pub(crate) emulation_state: Arc<Mutex<crate::handler::cdp_domains::page::emulate::Emulation>>,
    /// The script `navigate` or `reload` set for the tab's new documents.
    pub(crate) init_script_state: Arc<Mutex<crate::handler::init_script::InitScript>>,
    /// The virtual authenticator `virtual_authenticator` added (#349),
    /// forgotten with the tab.
    pub(crate) webauthn_state: Arc<Mutex<crate::handler::cdp_domains::webauthn::WebauthnState>>,
    /// Whether `--local` keeps the tab off pages that are not local.
    pub(crate) followed: Followed,
    pub(crate) listeners: Option<ListenerHandles>,
    /// Whether the tab's domains are enabled: `tab_lifecycle::register`
    /// sets it, and waits for it when another registration does it.
    pub(crate) enabled: Arc<watch::Sender<bool>>,
}

impl TabEntry {
    /// The entry of a new tab, its other states those of a tab nothing was
    /// done to yet.
    fn new(tab: Tab, info: NewTab, network: NetworkState, webmcp: WebmcpState) -> Self {
        let log = LogState::of_chrome(tab.target_id());
        Self {
            tab,
            label: info.label,
            url: info.url,
            context: info.context,
            debugger_state: Default::default(),
            network_state: Arc::new(Mutex::new(network)),
            log_state: Arc::new(Mutex::new(log)),
            tracing_state: Default::default(),
            custom_state: Default::default(),
            webmcp_state: Arc::new(Mutex::new(webmcp)),
            dialog_state: Default::default(),
            route_state: Default::default(),
            emulation_state: Default::default(),
            init_script_state: Default::default(),
            webauthn_state: Default::default(),
            followed: Default::default(),
            listeners: None,
            enabled: Default::default(),
        }
    }

    pub(crate) fn domain_states(&self) -> TabDomainStates {
        TabDomainStates {
            debugger: self.debugger_state.clone(),
            network: self.network_state.clone(),
            log: self.log_state.clone(),
            tracing: self.tracing_state.clone(),
            webmcp: self.webmcp_state.clone(),
            dialog: self.dialog_state.clone(),
            routes: self.route_state.clone(),
            emulation: self.emulation_state.clone(),
            init_script: self.init_script_state.clone(),
        }
    }
}

/// What the caller knows about a tab it registers.
pub(crate) struct NewTab {
    /// Optional unique label chosen by the agent.
    pub(crate) label: Option<String>,
    /// URL at registration time.
    pub(crate) url: String,
    /// The context it is isolated in ([`TabEntry::context`]).
    pub(crate) context: Option<String>,
}

impl NewTab {
    pub(crate) fn new(label: Option<String>, url: impl Into<String>) -> Self {
        Self {
            label,
            url: url.into(),
            context: None,
        }
    }

    /// The tab, isolated in `context` unless `None`.
    pub(crate) fn isolated_in(self, context: Option<String>) -> Self {
        Self { context, ..self }
    }
}

pub(crate) struct TabRegistry {
    pub(crate) tabs: HashMap<TabId, TabEntry>,
    pub(crate) active_tab_id: Option<TabId>,
    pub(crate) max_tabs: usize,
    pub(crate) counter: usize,
    /// Pages Chrome announced that the lifecycle listener is still
    /// attaching and registering: an action that opened a tab waits for
    /// them before naming the tabs it opened.
    pub(crate) opening: usize,
    /// Pages Chrome announced that were not registered, the instance being
    /// at `max_tabs`: an action that opened one says so (ISSUE-95).
    pub(crate) untracked: u64,
    /// The pages counted in `untracked`, so a page Chrome announces again
    /// is counted once (at most [`MAX_KNOWN_PAGES`]).
    untracked_pages: HashSet<String>,
    /// The target ids of the pages open when the lifecycle listener started
    /// (at most [`MAX_KNOWN_PAGES`]): Chrome announces them again, and an
    /// action during which they are registered did not open them (ISSUE-97).
    preexisting: HashSet<String>,
    /// Those of them Chrome has not announced (or closed) yet: an action
    /// waits for them, so the tab it opened, announced after them, is
    /// registered before it names it.
    replay_pending: HashSet<String>,
    /// Whether the instance's start tab is no longer offered to `open_tab`:
    /// it took it already (#187: it is taken once, however it looks
    /// afterwards), or the session reconnected to a browser that lived on
    /// (#190: a new connection cannot tell the start tab from a tab an
    /// action opened). Cleared with the registry, for a new browser.
    pub(crate) start_tab_taken: bool,
    /// Whether the lifecycle listener is still listing the open pages.
    listing: bool,
    /// Tabs in the order they were last made active (most recent last), so
    /// closing the active tab falls back to the previous one.
    recent: Vec<TabId>,
    /// The tabs' frames and ref numbering (`BrowserSession::frames`), by
    /// target id: a tab's goes with it (#273).
    pub(crate) frames: Arc<crate::handler::frames::FrameTables>,
    /// The tabs a `close_tab` call is closing ([`Self::claim_close`]).
    closing: HashSet<TabId>,
    /// The browser's contexts, its own and those of isolated tabs.
    pub(crate) contexts: Contexts,
}

/// Most page ids [`TabRegistry`] keeps in each of its sets of pages.
const MAX_KNOWN_PAGES: usize = 512;

impl TabRegistry {
    /// The lifecycle listener starts listing the open pages.
    pub(crate) fn start_listing(&mut self) {
        self.listing = true;
    }

    /// Records the pages open `before` the lifecycle listener turned
    /// discovery on, which no action opened, and those open once it was on
    /// (`announced`), each of which Chrome announces, or closes, next.
    pub(crate) fn set_preexisting(&mut self, before: Vec<String>, announced: Vec<String>) {
        if before.len() > MAX_KNOWN_PAGES {
            tracing::warn!(pages = before.len(), "more open pages than are remembered");
        }
        self.preexisting = before.into_iter().take(MAX_KNOWN_PAGES).collect();
        // Those registered already (by open_tab) need no announcement.
        let registered: HashSet<&str> = self.tabs.values().map(|e| e.tab.target_id()).collect();
        self.replay_pending = announced
            .into_iter()
            .filter(|page| !registered.contains(page.as_str()))
            .take(MAX_KNOWN_PAGES)
            .collect();
        self.listing = false;
    }

    /// The announcements of the open pages will not all come (events were
    /// lost, or the listener stopped): actions no longer wait for them.
    pub(crate) fn replay_finished(&mut self) {
        self.replay_pending.clear();
        self.listing = false;
    }

    /// Chrome's announcement (or closing) of page `target_id` was handled.
    pub(crate) fn replayed(&mut self, target_id: &str) {
        self.replay_pending.remove(target_id);
    }

    /// Whether the pages open when the listener started are still being
    /// listed or announced.
    pub(crate) fn discovering(&self) -> bool {
        self.listing || !self.replay_pending.is_empty()
    }

    /// Whether page `target_id` was open when the listener started.
    pub(crate) fn was_open(&self, target_id: &str) -> bool {
        self.preexisting.contains(target_id)
    }

    /// The pages open when the listener started.
    pub(crate) fn preexisting(&self) -> &HashSet<String> {
        &self.preexisting
    }

    /// Counts page `target_id`, not registered at the cap, in `untracked`
    /// unless it was open before or already counted (ISSUE-95, ISSUE-97).
    pub(crate) fn note_untracked(&mut self, target_id: &str) {
        if self.was_open(target_id) || self.untracked_pages.contains(target_id) {
            return;
        }
        if self.untracked_pages.len() < MAX_KNOWN_PAGES {
            self.untracked_pages.insert(target_id.to_string());
        }
        self.untracked += 1;
    }

    pub(crate) fn new(max_tabs: usize) -> Self {
        Self {
            tabs: HashMap::new(),
            active_tab_id: None,
            max_tabs,
            counter: 1,
            opening: 0,
            untracked: 0,
            untracked_pages: HashSet::new(),
            preexisting: HashSet::new(),
            start_tab_taken: false,
            replay_pending: HashSet::new(),
            listing: false,
            recent: Vec::new(),
            frames: Arc::default(),
            closing: HashSet::new(),
            contexts: Contexts::default(),
        }
    }

    /// Claims tab `tab_id` for the `close_tab` call about to close it:
    /// `false` when another call claimed it first. Chrome answers every
    /// close of a page it is closing with success, so calls sent at once
    /// for one tab each reported closing it (#274).
    pub(crate) fn claim_close(&mut self, tab_id: &str) -> bool {
        self.closing.insert(tab_id.to_string())
    }

    /// The `close_tab` call that claimed tab `tab_id` ended.
    pub(crate) fn end_close(&mut self, tab_id: &str) {
        self.closing.remove(tab_id);
    }

    pub(crate) fn register_tab(
        &mut self,
        tab: Tab,
        info: NewTab,
        enable_webmcp: bool,
    ) -> Result<TabId, String> {
        // A page registered needs no announcement: on a browser connection
        // whose discovery was on before the listener started (the last tab
        // closed), Chrome replays none, and every action waited for it.
        self.replayed(tab.target_id());
        // `open_tab` and the `Target.targetCreated` listener race to register
        // the same target: the second one gets the existing id.
        let existing = self
            .tabs
            .iter()
            .find(|(_, entry)| entry.tab.target_id() == tab.target_id())
            .map(|(id, _)| id.clone());
        if let Some(id) = existing {
            if info.label.is_some() {
                self.check_label(info.label.as_deref(), Some(&id))?;
                if let Some(entry) = self.tabs.get_mut(&id) {
                    entry.label = info.label;
                }
            }
            return Ok(id);
        }
        self.check_new(info.label.as_deref())?;

        let tab_id = format!("tab-{}", self.counter);
        self.counter += 1;

        let webmcp_st = WebmcpState {
            availability: WebmcpAvailability::initial(enable_webmcp),
            ..Default::default()
        };

        // A web page open before the connection sent requests unseen (#304).
        let web = info.url.starts_with("http://") || info.url.starts_with("https://");
        let network = NetworkState {
            loaded_before_connection: web && self.was_open(tab.target_id()),
            ..NetworkState::default()
        };
        let started = self.was_open(tab.target_id()) && !self.start_tab_taken;
        let mut entry = TabEntry::new(tab, info, network, webmcp_st);
        if started {
            entry.followed = Followed::from_start(&entry.url);
        }

        self.tabs.insert(tab_id.clone(), entry);
        if self.active_tab_id.is_none() {
            self.activate(&tab_id);
        }

        Ok(tab_id)
    }

    /// The tabs in the order they were opened (tab-2 before tab-10), as
    /// they are listed to the agent.
    pub(crate) fn in_order(&self) -> Vec<(&TabId, &TabEntry)> {
        let mut entries: Vec<_> = self.tabs.iter().collect();
        entries.sort_by_key(|(id, _)| tab_number(id));
        entries
    }

    /// Whether a new tab labelled `label` may be registered (under the cap,
    /// label unused). `open_tab` checks before creating the page.
    pub(crate) fn check_new(&self, label: Option<&str>) -> Result<(), String> {
        if self.tabs.len() >= self.max_tabs {
            return Err(format!("Tab limit reached ({})", self.max_tabs));
        }
        self.check_label(label, None)
    }

    /// Refuses `label` if a tab other than `except` uses it.
    fn check_label(&self, label: Option<&str>, except: Option<&str>) -> Result<(), String> {
        let labels = self
            .tabs
            .iter()
            .map(|(id, e)| (id.as_str(), e.label.as_deref()));
        crate::handler::chrome_instance::tab_registry::check_label(labels, label, except)
    }

    pub(crate) fn attach_listeners(&mut self, tab_id: &str, handles: ListenerHandles) {
        if let Some(entry) = self.tabs.get_mut(tab_id) {
            entry.listeners = Some(handles);
        }
    }

    pub(crate) fn remove_tab(&mut self, tab_id: &str) -> Option<TabEntry> {
        let removed = self.tabs.remove(tab_id);
        if let Some(entry) = &removed {
            self.frames.forget(entry.tab.target_id());
        }
        self.recent.retain(|id| id != tab_id);
        if removed.is_some() && self.active_tab_id.as_deref() == Some(tab_id) {
            self.active_tab_id = next_active(&self.recent, self.tabs.keys());
        }
        removed
    }

    pub(crate) fn switch_tab(&mut self, tab_id: &str) -> Result<(), String> {
        if !self.tabs.contains_key(tab_id) {
            return Err(format!("Tab with ID '{}' not found", tab_id));
        }
        self.activate(tab_id);
        Ok(())
    }

    fn activate(&mut self, tab_id: &str) {
        self.recent.retain(|id| id != tab_id);
        self.recent.push(tab_id.to_string());
        self.active_tab_id = Some(tab_id.to_string());
    }

    pub(crate) fn clear(&mut self) {
        self.tabs.clear();
        self.frames.clear();
        self.recent.clear();
        self.active_tab_id = None;
        // The listener that kept these is gone (ISSUE-97): a new one
        // starts from scratch, and nothing waits for the old one.
        self.opening = 0;
        self.listing = false;
        self.replay_pending.clear();
        self.preexisting.clear();
        self.start_tab_taken = false;
        self.untracked_pages.clear();
        self.closing.clear();
        // Those created went with the connection (`disposeOnDetach`).
        self.contexts = Contexts::default();
    }

    /// The context `closed`, a tab just removed, leaves without tabs
    /// ([`Contexts::left_empty`]).
    pub(crate) fn left_empty(&self, closed: &TabEntry) -> Option<String> {
        let others = self.tabs.values().map(|tab| tab.context.as_deref());
        self.contexts.left_empty(closed.context.as_deref(), others)
    }
}

/// The number of tab id `tab-N` (0 for any other id), so tabs sort in the
/// order they were opened (`tab-10` after `tab-9`).
pub(crate) fn tab_number(id: &str) -> u64 {
    id.strip_prefix("tab-")
        .and_then(|n| n.parse().ok())
        .unwrap_or_default()
}

/// The tab that becomes active once the active one closed (the same rule on
/// every browser): the most recently active one still `open` (`recent`,
/// oldest first), else the newest open one.
pub(crate) fn next_active<'a>(
    recent: &[String],
    open: impl Iterator<Item = &'a String>,
) -> Option<String> {
    let open: Vec<&String> = open.collect();
    recent
        .iter()
        .rev()
        .find(|id| open.contains(id))
        .or_else(|| open.iter().copied().max_by_key(|id| tab_number(id)))
        .cloned()
}

/// Refuses `label` if a tab other than `except` uses it; `labels` yields
/// `(tab id, label)` (shared by the Chrome and Firefox registries).
pub(crate) fn check_label<'a>(
    mut labels: impl Iterator<Item = (&'a str, Option<&'a str>)>,
    label: Option<&str>,
    except: Option<&str>,
) -> Result<(), String> {
    let Some(label) = label else {
        return Ok(());
    };
    if labels.any(|(id, l)| Some(id) != except && l == Some(label)) {
        return Err(format!("Label '{label}' is already in use by another tab"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ISSUE-69: one rule for the next active tab on every browser: the
    /// most recently active one still open, else the newest (by number:
    /// tab-10 is newer than tab-9); and tabs are listed in that order.
    #[test]
    fn next_active_and_tab_order_are_shared() {
        let ids = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let open = ids(&["tab-9", "tab-2", "tab-10"]);
        // The most recently active open tab wins
        let recent = ids(&["tab-9", "tab-2"]);
        assert_eq!(next_active(&recent, open.iter()).as_deref(), Some("tab-2"));
        // Without one, the newest
        assert_eq!(next_active(&[], open.iter()).as_deref(), Some("tab-10"));
        assert_eq!(next_active(&[], std::iter::empty()), None);
        // And the order is the tabs' numbers
        let mut sorted = open.clone();
        sorted.sort_by_key(|id| tab_number(id));
        assert_eq!(sorted, ids(&["tab-2", "tab-9", "tab-10"]));
    }

    /// ISSUE-69 (Chrome): closing the active opener of tabs a click opened
    /// (never active) activates the newest one, as on Firefox.
    #[tokio::test]
    async fn closing_an_opener_activates_the_newest_tab() {
        // Given tab-1 active and tab-2..tab-4 never made active
        let port = crate::handler::cdp_domains::tests::spawn_mock_chrome_server().await;
        let address = format!("127.0.0.1:{port}");
        let timeout = std::time::Duration::from_secs(5);
        let browser = cdp_browser_lite::BrowserClient::connect(&address, timeout)
            .await
            .unwrap();
        let mut registry = TabRegistry::new(16);
        for _ in 0..4 {
            let tab = browser.new_tab("about:blank").await.unwrap();
            registry
                .register_tab(tab, NewTab::new(None, "about:blank"), false)
                .unwrap();
        }
        registry.switch_tab("tab-1").unwrap();
        // When tab-1 is closed
        registry.remove_tab("tab-1");
        // Then tab-4 becomes active
        assert_eq!(registry.active_tab_id.as_deref(), Some("tab-4"));
    }

    /// #432: the tab a browser starts with is followed (`--local`), its page
    /// being nobody's choice; not one a page opens, one the user's own profile
    /// opens elsewhere, nor those of a browser that lived on.
    #[tokio::test]
    async fn the_tab_a_browser_starts_with_is_followed() {
        let port = crate::handler::cdp_domains::tests::spawn_mock_chrome_server().await;
        let address = format!("127.0.0.1:{port}");
        let timeout = std::time::Duration::from_secs(5);
        let browser = cdp_browser_lite::BrowserClient::connect(&address, timeout)
            .await
            .unwrap();
        for (open, url, lived_on, followed) in [
            (true, "about:blank", false, true),
            (true, "chrome://newtab/", false, true),
            (true, "http://remote.test/", false, false),
            (true, "about:blank", true, false),
            (false, "about:blank", false, false),
        ] {
            // Given a page, open or not when the browser was connected to
            let tab = browser.new_tab(url).await.unwrap();
            let before = open.then(|| tab.target_id().to_string());
            let mut registry = TabRegistry::new(16);
            registry.set_preexisting(before.into_iter().collect(), Vec::new());
            registry.start_tab_taken = lived_on;
            // When it is registered, Then it is followed as the case says
            let info = NewTab::new(None, url);
            let id = registry.register_tab(tab, info, false).unwrap();
            let on = registry.tabs[&id].followed.is_on().await;
            assert_eq!(on, followed, "{url}, {open}, {lived_on}");
        }
    }

    /// A page registered as a tab (by `open_tab`) needs no announcement:
    /// once the last tab closed, a new lifecycle listener on the browser
    /// connection, whose target discovery was already on, waited for a
    /// replay Chrome never sends, and every input action then waited 2 s
    /// for it (measured on Chrome 158 with open_tab, click_element and
    /// close_tab).
    #[tokio::test]
    async fn a_registered_page_is_no_longer_awaited() {
        // Given a page the lifecycle listener awaits Chrome's announcement of
        let port = crate::handler::cdp_domains::tests::spawn_mock_chrome_server().await;
        let address = format!("127.0.0.1:{port}");
        let timeout = std::time::Duration::from_secs(5);
        let browser = cdp_browser_lite::BrowserClient::connect(&address, timeout)
            .await
            .unwrap();
        let tab = browser.new_tab("about:blank").await.unwrap();
        let page = tab.target_id().to_string();
        let mut registry = TabRegistry::new(16);
        registry.set_preexisting(vec![page.clone()], vec![page.clone()]);
        assert!(registry.discovering());
        // When open_tab registers it
        registry
            .register_tab(tab, NewTab::new(None, "about:blank"), false)
            .unwrap();
        // Then nothing awaits it
        assert!(!registry.discovering());
        // And one registered before the listener lists it is not awaited
        registry.set_preexisting(vec![page.clone()], vec![page]);
        assert!(!registry.discovering());
    }

    /// #304: a tab whose web page was loaded before the server connected
    /// (an attached browser) is marked, whichever tool made the
    /// connection, so its first `get_network_logs` says the requests sent
    /// before were not captured; a blank page, or a page a tool opened,
    /// sent none.
    #[tokio::test]
    async fn pages_loaded_before_the_connection_are_marked() {
        let port = crate::handler::cdp_domains::tests::spawn_mock_chrome_server().await;
        let address = format!("127.0.0.1:{port}");
        let timeout = std::time::Duration::from_secs(5);
        let browser = cdp_browser_lite::BrowserClient::connect(&address, timeout)
            .await
            .unwrap();
        for (open_before, url, marked) in [
            (true, "http://a.test/page", true),
            (true, "about:blank", false),
            (false, "http://a.test/page", false),
        ] {
            // Given a page open before the connection, or not, on `url`
            let tab = browser.new_tab("about:blank").await.unwrap();
            let page = tab.target_id().to_string();
            let mut registry = TabRegistry::new(16);
            let before = if open_before {
                vec![page.clone()]
            } else {
                Vec::new()
            };
            registry.set_preexisting(before, Vec::new());
            // When it is registered
            let id = registry
                .register_tab(tab, NewTab::new(None, url), false)
                .unwrap();
            // Then only a web page loaded before is marked
            let network = registry.tabs[&id].network_state.clone();
            let noted = network.lock().await.loaded_before_connection;
            assert_eq!(noted, marked, "{open_before} {url}");
        }
    }

    /// #273: a tab's ref numbering lives as long as the tab. The tables of
    /// closed tabs stayed, and once 64 of them filled the cap, the oldest
    /// table, an open tab's, was forgotten: its next page gave `e1` again.
    #[tokio::test]
    async fn a_closed_tab_takes_its_ref_table_with_it() {
        // Given tab-1, whose page gave refs up to e2
        let port = crate::handler::cdp_domains::tests::spawn_mock_chrome_server().await;
        let address = format!("127.0.0.1:{port}");
        let timeout = std::time::Duration::from_secs(5);
        let browser = cdp_browser_lite::BrowserClient::connect(&address, timeout)
            .await
            .unwrap();
        let mut registry = TabRegistry::new(16);
        let refs = |registry: &TabRegistry, key: &str, given: Option<u64>| {
            let tab_refs = crate::handler::frames::TabRefs::page(&registry.frames, Some(key));
            if let Some(given) = given {
                tab_refs.saw(&serde_json::json!({"refs": given}));
            }
            tab_refs.floor()
        };
        let first = browser.new_tab("about:blank").await.unwrap();
        let kept = first.target_id().to_string();
        registry
            .register_tab(first, NewTab::new(None, "about:blank"), false)
            .unwrap();
        refs(&registry, &kept, Some(2));
        // When 70 other tabs are opened, give refs and are closed
        let mut closed = Vec::new();
        for _ in 0..70 {
            let tab = browser.new_tab("about:blank").await.unwrap();
            let key = tab.target_id().to_string();
            let id = registry
                .register_tab(tab, NewTab::new(None, "about:blank"), false)
                .unwrap();
            refs(&registry, &key, Some(5));
            registry.remove_tab(&id);
            closed.push(key);
        }
        // Then tab-1 still numbers its refs above e2, and the closed tabs'
        // tables are gone
        assert_eq!(refs(&registry, &kept, None), 2);
        assert!(closed.iter().all(|key| refs(&registry, key, None) == 0));
        // And a registry cleared for a new browser keeps none
        registry.clear();
        assert_eq!(refs(&registry, &kept, None), 0);
    }

    /// FIX-08: Closing the active tab activates the most recently used one.
    #[tokio::test]
    async fn closing_active_tab_activates_previous() {
        // Given tabs tab-1, tab-2, tab-3 used in that order and tab-3 active
        let port = crate::handler::cdp_domains::tests::spawn_mock_chrome_server().await;
        let address = format!("127.0.0.1:{port}");
        let timeout = std::time::Duration::from_secs(5);
        let browser = cdp_browser_lite::BrowserClient::connect(&address, timeout)
            .await
            .unwrap();
        let mut registry = TabRegistry::new(16);
        for _ in 0..3 {
            let tab = browser.new_tab("about:blank").await.unwrap();
            registry
                .register_tab(tab, NewTab::new(None, "about:blank"), false)
                .unwrap();
        }
        for id in ["tab-1", "tab-2", "tab-3"] {
            registry.switch_tab(id).unwrap();
        }
        // When tab-3 is closed
        registry.remove_tab("tab-3");
        // Then tab-2 becomes active
        assert_eq!(registry.active_tab_id.as_deref(), Some("tab-2"));
    }

    /// FIX-10: A tab opened with open_tab is registered once.
    #[tokio::test]
    async fn open_tab_registers_once() {
        let port = crate::handler::cdp_domains::tests::spawn_mock_chrome_server().await;
        let address = format!("127.0.0.1:{port}");
        let timeout = std::time::Duration::from_secs(5);
        let browser = cdp_browser_lite::BrowserClient::connect(&address, timeout)
            .await
            .unwrap();
        let mut registry = TabRegistry::new(16);
        // Given the lifecycle listener registered the target first
        let tab = browser.attach("T-page-1").await.unwrap();
        let first = registry
            .register_tab(tab, NewTab::new(None, "about:blank"), false)
            .unwrap();
        // When open_tab registers the same target with a label
        let tab = browser.attach("T-page-1").await.unwrap();
        let info = NewTab::new(Some("mine".into()), "about:blank");
        let second = registry.register_tab(tab, info, false).unwrap();
        // Then there is one entry, with the label
        assert_eq!(first, second);
        assert_eq!(registry.tabs.len(), 1);
        assert_eq!(registry.tabs[&first].label.as_deref(), Some("mine"));
    }

    /// REV-06: a label taken by another tab is refused on the
    /// already-registered path too, and `check_new` refuses it up front.
    #[tokio::test]
    async fn labels_stay_unique_when_a_target_registers_twice() {
        // Given tab-1 labelled "x" and tab-2 registered by target discovery
        let port = crate::handler::cdp_domains::tests::spawn_mock_chrome_server().await;
        let browser = cdp_browser_lite::BrowserClient::connect(
            &format!("127.0.0.1:{port}"),
            std::time::Duration::from_secs(5),
        )
        .await
        .unwrap();
        let mut registry = TabRegistry::new(16);
        let first = browser.attach("T-page-1").await.unwrap();
        registry
            .register_tab(first, NewTab::new(Some("x".into()), "about:blank"), false)
            .unwrap();
        let second = browser.attach("T-page-2").await.unwrap();
        registry
            .register_tab(second, NewTab::new(None, "about:blank"), false)
            .unwrap();
        // When open_tab registers T-page-2 again with the label "x"
        let again = browser.attach("T-page-2").await.unwrap();
        let taken =
            registry.register_tab(again, NewTab::new(Some("x".into()), "about:blank"), false);
        // Then it is refused, and so is a new tab with that label
        assert!(taken.is_err());
        assert!(registry.check_new(Some("x")).is_err());
        assert!(registry.check_new(Some("y")).is_ok());
    }
}
