//! One Firefox instance: its `Browser`, its tabs and their buffered events.

use super::launch::FirefoxSpec;
use super::{lifecycle_error, protocol_error};
use crate::backend::error::BackendError;
use crate::handler::cdp_domains::event_pump::ListenerHandles;
use crate::handler::cdp_domains::log::LogState;
use crate::handler::chrome_instance::tab_registry::NewTab;
use crate::handler::dialogs::OpenDialog;
use crate::handler::isolation::Contexts;
use crate::handler::{CustomState, NetworkState};
use crate::util::sync::{read, write};
use bidi_browser_lite::{Browser, Tab};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use tokio::sync::Mutex;

/// Firefox's own start pages, where page scripts need system access.
fn is_privileged_start_page(url: &str) -> bool {
    matches!(url, "about:home" | "about:newtab" | "about:welcome")
}

/// The tab, and its URL, that takes the place of `start`, a launched
/// Firefox's start page on `url`: a new blank tab, once `start` is closed.
/// Its blank page is replaced by the first navigation, as an `open_tab`
/// tab's: navigating `start` to about:blank kept the start page and the
/// blank page in its history, and history back reached them (#119). When
/// Firefox opens no tab or keeps `start` open, `start` is navigated to
/// about:blank (it stays on `url` if that fails too).
async fn leave_start_page(browser: &Browser, start: Tab, url: &str) -> (Tab, String) {
    let blank = "about:blank";
    if let Ok(fresh) = browser.new_tab(blank).await {
        if start.clone().close().await.is_ok() {
            return (fresh, blank.to_string());
        }
        tracing::warn!("Firefox kept its start tab open; it goes to about:blank instead");
        let _ = fresh.close().await;
    }
    let ready = bidi_browser_lite::ReadinessState::Complete;
    match start.navigate(blank, ready).await {
        Ok(_) => (start, blank.to_string()),
        Err(_) => (start, url.to_string()),
    }
}

/// Each top-level context of `browser`, by its id
/// (`browsingContext.getTree`); empty when Firefox does not answer.
async fn open_contexts(browser: &Browser) -> HashMap<String, bidi_browser_lite::ContextInfo> {
    let contexts = browser.list_tabs().await.unwrap_or_default();
    contexts
        .into_iter()
        .map(|c| (c.context.clone(), c))
        .collect()
}

/// How long `stop` waits for the debuggers to detach.
const DETACH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(1);

/// Most tabs per Firefox instance (as for Chrome).
const MAX_TABS: usize = crate::handler::MAX_TABS;

/// Whether `context`, a top-level context, is a tab. Firefox names every
/// tab's context with a UUID and gives a numeric id to a top-level context
/// not shown in a tab: the static copies of a page's iframes it makes to
/// print it (`save_pdf`). It never reports those destroyed and refuses to
/// close them: adopted as tabs, they filled the instance's tabs.
pub(crate) fn is_tab_id(context: &str) -> bool {
    !context.bytes().all(|b| b.is_ascii_digit())
}

/// Buffered state of one tab (a top-level browsing context).
#[derive(Clone)]
pub(crate) struct FirefoxTab {
    /// BiDi handle of the context.
    pub(crate) tab: Tab,
    /// Label chosen by the agent.
    pub(crate) label: Option<String>,
    /// Last URL its events gave ([`FirefoxSession::url_now`] asks Firefox).
    pub(crate) url: String,
    /// The user context the tab is isolated in (#384); `None` for the
    /// profile's own, whose cookies and storage its tabs share.
    pub(crate) user_context: Option<String>,
    /// Console messages.
    pub(crate) log: Arc<Mutex<LogState>>,
    /// What its workers' console needs remembered (#213).
    pub(crate) workers: Arc<Mutex<super::workers::WorkerConsole>>,
    /// The instance's service workers, whose console each tab they serve
    /// lists (#392).
    pub(crate) service_workers: Arc<super::service_workers::ServiceWorkers>,
    /// Requests, by navigation.
    pub(crate) network: Arc<Mutex<NetworkState>>,
    /// Events of modules the agent subscribed to.
    pub(crate) custom: Arc<Mutex<CustomState>>,
    /// The JavaScript dialog open on the tab, if any.
    pub(crate) dialog: Arc<Mutex<crate::handler::dialogs::DialogState>>,
    /// Mocked routes, and the intercept answering them.
    pub(crate) routes: Arc<Mutex<crate::handler::routes::RouteState>>,
    /// The origins `emulate` granted the geolocation permission (#225).
    pub(crate) geolocation: Arc<Mutex<GeolocationGrants>>,
    /// What `emulate` set so far, for its replies; held while a call sets
    /// more, so that calls sent at once add up.
    pub(crate) emulation: Arc<Mutex<crate::handler::cdp_domains::page::emulate::Emulation>>,
    /// The script `navigate` or `reload` set for its new documents.
    pub(crate) init_script: Arc<Mutex<crate::handler::init_script::InitScript>>,
    /// Whether `--local` keeps the tab off pages that are not local.
    pub(crate) followed: crate::handler::stay_local::Followed,
}

impl FirefoxTab {
    /// What `permissions.setPermission` is sent to put the geolocation
    /// permission of `origin` in `state` for the tab: Firefox keeps it by
    /// user context (#384: an isolated tab's page waited at the prompt).
    pub(crate) fn geolocation_permission(&self, state: &str, origin: &str) -> serde_json::Value {
        let descriptor = serde_json::json!({"name": "geolocation"});
        let mut params =
            serde_json::json!({"descriptor": descriptor, "state": state, "origin": origin});
        if let Some(user_context) = &self.user_context {
            params["userContext"] = serde_json::json!(user_context);
        }
        params
    }
}

/// Most origins [`GeolocationGrants`] remembers; one past it is granted
/// still, and not taken back on a reset.
const MAX_GRANTED_ORIGINS: usize = 64;

/// The origins of a tab granted the geolocation permission while `emulate`
/// emulates a position (#225): Firefox grants it per origin, unlike
/// Chrome, so each origin the tab navigates to is granted too, or its page
/// waits at a prompt; a reset takes them all back to asking.
#[derive(Debug, Default)]
pub(crate) struct GeolocationGrants {
    /// Whether a position is emulated.
    emulated: bool,
    /// The origins granted, oldest first, at most [`MAX_GRANTED_ORIGINS`].
    origins: Vec<String>,
}

impl GeolocationGrants {
    /// A position is emulated, and `origin` (the page's, if http(s))
    /// granted.
    pub(crate) fn emulate(&mut self, origin: Option<&str>) {
        self.emulated = true;
        if let Some(origin) = origin {
            self.remember(origin);
        }
    }

    /// The origin of `url` to grant, when a position is emulated and it is
    /// an http(s) origin not granted yet (then remembered as granted).
    pub(crate) fn admit(&mut self, url: &str) -> Option<String> {
        if !self.emulated {
            return None;
        }
        let parsed = url::Url::parse(url).ok()?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return None;
        }
        let origin = parsed.origin().ascii_serialization();
        if self.origins.contains(&origin) {
            return None;
        }
        self.remember(&origin);
        Some(origin)
    }

    /// The origins granted while a position is emulated (none otherwise):
    /// what a reset of another tab leaves.
    pub(crate) fn held(&self) -> Vec<String> {
        match self.emulated {
            true => self.origins.clone(),
            false => Vec::new(),
        }
    }

    /// The emulation is reset: the origins granted, to take back.
    pub(crate) fn reset(&mut self) -> Vec<String> {
        self.emulated = false;
        std::mem::take(&mut self.origins)
    }

    fn remember(&mut self, origin: &str) {
        let known = self.origins.iter().any(|o| o == origin);
        if !known && self.origins.len() < MAX_GRANTED_ORIGINS {
            self.origins.push(origin.to_string());
        }
    }
}

/// Brings the active tab to the browser's front. Firefox shows one tab per
/// window: the others are hidden (`visibilityState`) and throttle
/// `requestAnimationFrame` and timers to about 1 s. The browser picks its
/// own front tab when a page opens or closes one, so it is set back to the
/// tab the tools act on. Best effort and bounded: a failure is logged.
pub(crate) async fn front_active(tabs: &RwLock<FirefoxTabs>) {
    let Some((tab_id, tab)) = read(tabs).active_tab() else {
        return;
    };
    let activated = tokio::time::timeout(FRONT_TIMEOUT, tab.activate()).await;
    if !matches!(activated, Ok(Ok(()))) {
        tracing::debug!(tab_id, "could not bring the active tab to the front");
    }
}

/// How long [`front_active`] waits for Firefox.
const FRONT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// What follows `closed`, a tab just forgotten (closed by close_tab, the
/// page or the user): the user context of an isolated one goes with its
/// last tab (#384), and the active tab, maybe another one now, comes to
/// the front.
pub(crate) async fn tab_closed(tabs: &RwLock<FirefoxTabs>, closed: Option<FirefoxTab>) {
    if let Some(closed) = closed {
        super::user_context::tab_closed(tabs, &closed).await;
    }
    front_active(tabs).await;
}

/// Tabs by MCP id, plus the context tree used to route iframe events.
#[derive(Default)]
pub(crate) struct FirefoxTabs {
    pub(crate) tabs: BTreeMap<String, FirefoxTab>,
    pub(crate) active: Option<String>,
    /// Tabs in the order they were made active (most recent last), for
    /// the tab that becomes active when the active one closes.
    recent: Vec<String>,
    counter: usize,
    /// Child context → parent context (iframes).
    pub(crate) parents: HashMap<String, String>,
    /// Tabs Firefox announced that were not registered, the instance being
    /// at [`MAX_TABS`]: an action that opened one says so (ISSUE-95).
    pub(crate) untracked: u64,
    /// The tabs open when the session started (no action opened them):
    /// `open_tab` takes one still blank instead of opening a tab (#180).
    pub(crate) initial: std::collections::HashSet<String>,
    /// The tabs' frames and ref numbering (`FirefoxSession::frames`), by
    /// tab id: a tab's goes with it (#273).
    pub(crate) frames: Arc<crate::handler::frames::FrameTables>,
    /// Firefox's user contexts, the profile's own and those of isolated
    /// tabs.
    pub(crate) contexts: Contexts,
    /// The service workers of all of them.
    pub(crate) service_workers: Arc<super::service_workers::ServiceWorkers>,
}

impl FirefoxTabs {
    /// The MCP id of the tab showing `context` (or one of its iframes).
    pub(crate) fn tab_of(&self, context: &str) -> Option<String> {
        let mut current = context;
        // Bounded walk: a malformed cycle cannot hang the pump.
        for _ in 0..32 {
            if let Some((id, _)) = self
                .tabs
                .iter()
                .find(|(_, t)| t.tab.context_id() == current)
            {
                return Some(id.clone());
            }
            current = self.parents.get(current)?;
        }
        None
    }

    /// Registers a tab (or returns the id it already has, updating its label).
    pub(crate) fn register(&mut self, tab: Tab, info: NewTab) -> Result<String, String> {
        if let Some(id) = self.tab_of_top(tab.context_id()) {
            if info.label.is_some() {
                self.check_label(info.label.as_deref(), Some(&id))?;
                if let Some(entry) = self.tabs.get_mut(&id) {
                    entry.label = info.label;
                }
            }
            return Ok(id);
        }
        self.check_new(info.label.as_deref())?;
        self.counter += 1;
        let id = format!("tab-{}", self.counter);
        let entry = FirefoxTab {
            tab,
            label: info.label,
            url: info.url,
            user_context: info.context,
            log: Arc::new(Mutex::new(LogState::of_firefox())),
            workers: Default::default(),
            service_workers: self.service_workers.clone(),
            network: Default::default(),
            custom: Default::default(),
            dialog: Default::default(),
            routes: Default::default(),
            geolocation: Default::default(),
            emulation: Default::default(),
            init_script: Default::default(),
            followed: Default::default(),
        };
        self.tabs.insert(id.clone(), entry);
        if self.active.is_none() {
            self.activate(&id);
        }
        Ok(id)
    }

    /// Makes tab `id` the one the tools act on.
    pub(crate) fn activate(&mut self, id: &str) {
        self.recent.retain(|seen| seen != id);
        self.recent.push(id.to_string());
        self.active = Some(id.to_string());
    }

    /// Registers a tab Firefox announced (opened by a page, or there when
    /// the session started), at `url` in `user_context`, counting it in
    /// `untracked` when the instance is at [`MAX_TABS`] (ISSUE-95: it was
    /// dropped without a word).
    pub(crate) fn adopt(
        &mut self,
        tab: Tab,
        url: &str,
        user_context: Option<&str>,
    ) -> Option<String> {
        let known = self.tab_of_top(tab.context_id()).is_some();
        let isolated = self.contexts.isolating(user_context);
        match self.register(tab, NewTab::new(None, url).isolated_in(isolated)) {
            Ok(id) => (!known).then_some(id),
            Err(_) => {
                self.untracked += 1;
                None
            }
        }
    }

    /// Registers a tab open when the session started, as [`Self::adopt`],
    /// remembering it in [`Self::initial`].
    pub(crate) fn adopt_initial(&mut self, tab: Tab, url: &str, user_context: Option<&str>) {
        let context = tab.context_id().to_string();
        self.adopt(tab, url, user_context);
        if let Some(id) = self.tab_of_top(&context) {
            self.initial.insert(id);
        }
    }

    /// The instance's start tab (#180), if it may still be it: the only
    /// tab, open when the session started, without a label, not isolated
    /// (one is among them when the session is a new one after a lost
    /// connection), on about:blank as far as the events told, and not taken
    /// yet ([`Self::take_start_tab`]).
    pub(crate) fn start_tab(&self) -> Option<Tab> {
        let mut tabs = self.tabs.iter();
        let (id, entry) = tabs.next()?;
        let start = tabs.next().is_none()
            && entry.label.is_none()
            && entry.user_context.is_none()
            && entry.url == "about:blank"
            && self.initial.contains(id);
        start.then(|| entry.tab.clone())
    }

    /// `open_tab` takes the start tab `tab`: it is no longer one (#187: an
    /// `open_tab` without a label or a URL leaves it looking untouched, and
    /// the next one took it again). `false` when another call took it first.
    pub(crate) fn take_start_tab(&mut self, tab: &Tab) -> bool {
        let id = self.tab_of_top(tab.context_id());
        id.is_some_and(|id| self.initial.remove(&id))
    }

    /// Whether a new tab labelled `label` may be registered (under the cap,
    /// label unused). `open_tab` checks before creating the page.
    pub(crate) fn check_new(&self, label: Option<&str>) -> Result<(), String> {
        if self.tabs.len() >= MAX_TABS {
            return Err(format!("Tab limit reached ({MAX_TABS})"));
        }
        self.check_label(label, None)
    }

    /// Refuses `label` if a tab other than `except` uses it.
    fn check_label(&self, label: Option<&str>, except: Option<&str>) -> Result<(), String> {
        let labels = self
            .tabs
            .iter()
            .map(|(id, t)| (id.as_str(), t.label.as_deref()));
        crate::handler::chrome_instance::tab_registry::check_label(labels, label, except)
    }

    /// Forgets every tab, keeping the id counter: an id from before a
    /// restart never names a different tab.
    pub(crate) fn clear(&mut self) {
        self.tabs.clear();
        self.frames.clear();
        self.initial.clear();
        self.parents.clear();
        self.recent.clear();
        self.active = None;
        self.contexts = Contexts::default();
        self.service_workers = Default::default();
    }

    /// The user context `closed`, a tab just removed, leaves without tabs
    /// ([`Contexts::left_empty`]).
    pub(crate) fn left_empty(&self, closed: &FirefoxTab) -> Option<String> {
        let others = self.tabs.values().map(|tab| tab.user_context.as_deref());
        self.contexts
            .left_empty(closed.user_context.as_deref(), others)
    }

    fn tab_of_top(&self, context: &str) -> Option<String> {
        self.tabs
            .iter()
            .find(|(_, t)| t.tab.context_id() == context)
            .map(|(id, _)| id.clone())
    }

    /// The active tab's handle, to bring it to the front.
    fn active_tab(&self) -> Option<(String, Tab)> {
        let id = self.active.clone()?;
        self.tabs.get(&id).map(|t| (id, t.tab.clone()))
    }

    /// Forgets a tab; the active tab falls back to another one.
    pub(crate) fn remove(&mut self, id: &str) -> Option<FirefoxTab> {
        let removed = self.tabs.remove(id);
        self.frames.forget(id);
        self.initial.remove(id);
        self.recent.retain(|seen| seen != id);
        if self.active.as_deref() == Some(id) {
            let open = self.tabs.keys();
            self.active =
                crate::handler::chrome_instance::tab_registry::next_active(&self.recent, open);
        }
        removed
    }

    /// Forgets the tab showing `context`, if it is a top-level one, and
    /// answers it.
    pub(crate) fn remove_context(&mut self, context: &str) -> Option<FirefoxTab> {
        self.parents.remove(context);
        // Its iframes go too (BiDi may report only the top one destroyed).
        let mut gone = vec![context.to_string()];
        while let Some(parent) = gone.pop() {
            let children: Vec<String> = self
                .parents
                .iter()
                .filter(|(_, p)| **p == parent)
                .map(|(child, _)| child.clone())
                .collect();
            for child in children {
                self.parents.remove(&child);
                gone.push(child);
            }
        }
        let id = self.tab_of_top(context)?;
        self.remove(&id)
    }

    /// Looks a tab up by MCP id (`None` = the active tab).
    pub(crate) fn get(&self, id: Option<&str>) -> Result<(String, FirefoxTab), String> {
        let id = match id {
            Some(id) => id.to_string(),
            None => self.active.clone().ok_or(crate::handler::NO_TAB_OPEN)?,
        };
        match self.tabs.get(&id) {
            Some(tab) => Ok((id, tab.clone())),
            None => {
                let ids: Vec<_> = self.tabs.keys().cloned().collect();
                Err(format!(
                    "Tab '{id}' not found. Available tabs: {}. Use 'list_tabs' to discover current tab IDs.",
                    if ids.is_empty() {
                        "none".to_string()
                    } else {
                        ids.join(", ")
                    }
                ))
            }
        }
    }
}

/// How many times Firefox is launched for a debugger port of its own.
const LAUNCHES: usize = 3;

/// Whether `spec` launches a Firefox of its own, headless, on a fresh
/// profile: the ones `--idle-timeout` may stop.
fn owns_a_fresh_headless_browser(spec: &FirefoxSpec) -> bool {
    spec.firefox.firefox_port.is_none() && spec.browser.headless && !spec.browser.user_profile
}

/// One Firefox instance, launched (or attached) lazily on first use.
pub(crate) struct FirefoxSession {
    pub(crate) spec: Mutex<FirefoxSpec>,
    /// Whether it has its debugger (RDP) port ([`Self::has_debugger`]).
    debugger: bool,
    browser: Mutex<Option<Arc<Browser>>>,
    pub(crate) tabs: Arc<RwLock<FirefoxTabs>>,
    pump: Mutex<ListenerHandles>,
    /// Events lost because the pump fell behind (reported once, then reset).
    pub(crate) lagged: Arc<AtomicU64>,
    /// Debuggers attached per tab (RDP), see `debugger.rs`.
    pub(crate) debuggers: Arc<super::debugger::Debuggers>,
    /// One lock per tab, held while its debugger attaches.
    pub(crate) attach_gates: Arc<super::debugger::AttachGates>,
    /// Subscription id of the pump (`send_bidi_command` may not remove it).
    pub(crate) own_subscription: RwLock<Option<String>>,
    /// Modules the agent subscribed to through `send_bidi_command`.
    pub(crate) custom_modules: Arc<RwLock<Vec<String>>>,
    /// The RDP actors whose event packets feed `get_custom_events` (one
    /// task each, see `raw::forward_rdp_events`), oldest first.
    pub(crate) rdp_forwards: Mutex<Vec<(String, ListenerHandles)>>,
    /// The `enable_proxy_auth` handler, replaced (aborted) on a new call.
    pub(crate) proxy_task: Mutex<ListenerHandles>,
    /// The `network.addIntercept` id of that handler, removed by the next call.
    pub(crate) proxy_intercept: Mutex<Option<String>>,
    /// The connection the pump listens on (its liveness is the session's).
    pump_client: RwLock<Option<bidi_browser_lite::BidiClient>>,
    /// Set when Firefox died under the session: calls report it instead of
    /// launching a new one, until `stop` (restart_browser, stop_browser).
    pub(crate) crashed: std::sync::atomic::AtomicBool,
    /// The frames of another origin `snapshot` read, per tab (see
    /// `handler::frames`), shared with `tabs`, which drops a closed tab's
    /// (#273).
    pub(crate) frames: Arc<crate::handler::frames::FrameTables>,
    /// The files the instance's pages downloaded, and where (#77).
    pub(crate) downloads: Arc<tokio::sync::Mutex<crate::handler::downloads::DownloadState>>,
    /// The instance's mouse and keyboard, held by one input action at a
    /// time (see `registry::input_turn`, #254).
    pub(crate) input: Arc<tokio::sync::Mutex<()>>,
    /// Held to its end by a call that measures a load, as on Chrome, where one
    /// trace is recorded at a time: calls sent at once for a tab interrupted
    /// each other's reload, and each failed (#456).
    pub(crate) measuring: Mutex<()>,
}

impl FirefoxSession {
    /// A session that has not launched anything yet.
    pub(crate) fn new(spec: FirefoxSpec) -> Self {
        let downloads =
            crate::handler::downloads::DownloadState::with_root(spec.downloads_dir.clone());
        let tabs = FirefoxTabs::default();
        let frames = tabs.frames.clone();
        Self {
            downloads: Arc::new(tokio::sync::Mutex::new(downloads)),
            debugger: spec.has_debugger(),
            spec: Mutex::new(spec),
            browser: Mutex::new(None),
            tabs: Arc::new(RwLock::new(tabs)),
            pump: Mutex::new(ListenerHandles::default()),
            lagged: Default::default(),
            debuggers: Default::default(),
            attach_gates: Default::default(),
            own_subscription: RwLock::new(None),
            custom_modules: Default::default(),
            rdp_forwards: Mutex::new(Vec::new()),
            proxy_task: Mutex::new(ListenerHandles::default()),
            proxy_intercept: Mutex::new(None),
            measuring: Mutex::default(),
            pump_client: RwLock::new(None),
            crashed: Default::default(),
            frames,
            input: Default::default(),
        }
    }

    /// Whether this instance has its debugger (RDP) port: it follows from
    /// how it was started, which no restart changes (only its proxy does).
    pub(crate) fn has_debugger(&self) -> bool {
        self.debugger
    }

    /// The running `Browser`, launching or attaching it on first use. A
    /// session that (re)started watches its tabs once the slot is free.
    pub(crate) async fn browser(&self) -> Result<Arc<Browser>, BackendError> {
        let (browser, started) = self.browser_slot().await?;
        if started && self.has_debugger() {
            // Boxed for the same layout-depth reason as the restart below.
            Box::pin(self.watch_initial_tabs(&browser)).await;
        }
        Ok(browser)
    }

    /// Waits for the launch under way to end, if there is one: it holds the
    /// browser's slot.
    pub(crate) async fn launched(&self) {
        drop(self.browser.lock().await);
    }

    /// The running `Browser` and whether this call started its session.
    async fn browser_slot(&self) -> Result<(Arc<Browser>, bool), BackendError> {
        let mut slot = self.browser.lock().await;
        if self.crashed.load(Ordering::SeqCst) {
            return Err(BackendError::Launch(crate::handler::BROWSER_GONE.into()));
        }
        if let Some(browser) = slot.clone() {
            if self.connected() {
                return Ok((browser, false));
            }
            if !browser.is_alive().await {
                // Firefox itself is gone (not only the WebSocket): its tabs
                // with it. Nothing is relaunched behind the agent's back.
                tracing::warn!("Firefox died; the instance needs restart_browser");
                self.reset().await;
                let _ = browser.stop().await;
                *slot = None;
                self.crashed.store(true, Ordering::SeqCst);
                return Err(BackendError::Launch(crate::handler::BROWSER_GONE.into()));
            }
            // The WebSocket was lost: `Browser` opens a new session on next
            // use, but the pump, subscription and tab handles belong to the
            // dead one.
            tracing::warn!("Firefox connection lost; starting a new session");
            // Boxed: inlined, this future nests every debugger and launch
            // future and overflows rustc's layout query depth.
            Box::pin(self.restart_session(&browser)).await?;
            return Ok((browser, true));
        }
        let browser = Arc::new(self.ensure().await?);
        self.start(&browser).await?;
        self.follow_start_tabs().await;
        *slot = Some(browser.clone());
        Ok((browser, true))
    }

    /// Has the tabs the browser starts with followed (`--local`). Not those of
    /// a new session after a lost connection: input actions may have led them.
    async fn follow_start_tabs(&self) {
        let tabs = read(&self.tabs).tabs.values().cloned().collect::<Vec<_>>();
        for tab in tabs {
            tab.followed.begin().await;
        }
    }

    /// Launches the browser, or attaches to it. One launched without its
    /// debugger, whose port another Firefox took first, is launched again on
    /// another port (#394).
    async fn ensure(&self) -> Result<Browser, BackendError> {
        let spec = self.spec.lock().await;
        let checked = spec.has_debugger() && spec.firefox.firefox_port.is_none();
        for _ in 0..LAUNCHES {
            let config = spec.config().map_err(BackendError::InvalidArgument)?;
            let browser = Browser::ensure(config).await.map_err(lifecycle_error)?;
            if !checked || !super::parent::is_anothers(&browser).await {
                return Ok(browser);
            }
            tracing::warn!("another Firefox took the debugger port; launching again");
            browser.stop().await.map_err(lifecycle_error)?;
        }
        Err(BackendError::Launch(format!(
            "Firefox: another Firefox took its debugger port in each of {LAUNCHES} launches: try again"
        )))
    }

    /// Whether the pump's connection to Firefox is still open.
    pub(crate) fn connected(&self) -> bool {
        read(&self.pump_client)
            .as_ref()
            .is_some_and(bidi_browser_lite::BidiClient::is_connected)
    }

    /// Subscribes once, starts the pump, registers the tabs already open.
    async fn start(&self, browser: &Arc<Browser>) -> Result<(), BackendError> {
        let client = browser.client().await.map_err(lifecycle_error)?;
        let events = client.subscribe();
        let all: Vec<&str> = super::pump::EVENTS
            .iter()
            .chain(super::pump::OPTIONAL_EVENTS)
            .copied()
            .collect();
        // An older Firefox refuses an event it does not know, and with it the
        // whole subscription: then the required ones only.
        let id = match client.subscribe_events(&all, None).await {
            Ok(id) => id,
            Err(_) => client
                .subscribe_events(super::pump::EVENTS, None)
                .await
                .map_err(|e| protocol_error("session.subscribe", &e))?,
        };
        *write(&self.own_subscription) = Some(id);
        *write(&self.pump_client) = Some(client.clone());
        let watcher = self.has_debugger().then(|| super::pump::Watcher {
            browser: browser.clone(),
            debuggers: self.debuggers.clone(),
            gates: self.attach_gates.clone(),
            tasks: Arc::default(),
        });
        let mut handles = ListenerHandles::default();
        let logins = client.subscribe();
        let login_intercept =
            super::login_prompt::close_unseen(&client, logins, &mut handles).await;
        let state = super::pump::PumpState {
            tabs: self.tabs.clone(),
            lagged: self.lagged.clone(),
            custom_modules: self.custom_modules.clone(),
            downloads: self.downloads.clone(),
            watcher,
            login_intercept,
        };
        let pump = super::pump::spawn(
            events,
            bidi_browser_lite::BrowserClient::from_client(client.clone()),
            state,
        );
        handles.push(pump);
        *self.pump.lock().await = handles;
        // Bodies are only kept for requests made after a collector exists
        // (spike H11); request bodies too (ISSUE-78). Best effort: older
        // Firefox versions lack it.
        let collector = serde_json::json!({"dataTypes": ["request", "response"], "maxEncodedDataSize": crate::handler::cdp_domains::network::get_network_logs::BODY_LIMIT});
        let _ = client
            .send_raw_command("network.addDataCollector", collector)
            .await;
        self.save_downloads(browser, &client).await;
        self.register_initial_tabs(browser).await
    }

    /// Has Firefox save downloads in the instance's directory (#77). Best
    /// effort: without it Firefox saves them where its profile says, and
    /// they are still reported. A directory that could not be created or
    /// written denies every download instead, which never lands in
    /// Firefox's default folder, outside the directory the operator chose
    /// (#125), nor in a folder Firefox made anew in place of a read-only
    /// one (#128).
    async fn save_downloads(&self, browser: &Browser, client: &bidi_browser_lite::BidiClient) {
        let profile = browser.profile_dir().await;
        let behavior = match self.downloads.lock().await.prepare(profile.as_deref()) {
            Ok(dir) => serde_json::json!({"type": "allowed", "destinationFolder": dir}),
            Err(e) => {
                tracing::warn!(error = %e.kind(), "could not create or write the downloads directory: downloads are denied");
                serde_json::json!({"type": "denied"})
            }
        };
        let behavior = serde_json::json!({ "downloadBehavior": behavior });
        if client
            .send_raw_command("browser.setDownloadBehavior", behavior)
            .await
            .is_err()
        {
            tracing::warn!(
                "Firefox refused browser.setDownloadBehavior: downloads go to its default folder"
            );
        }
    }

    /// Attaches the debugger of every registered tab (WebSocket frames and
    /// page errors from the first page load on). Runs once a session
    /// started, after the browser slot is released: attaching takes the
    /// tab's attach gate and the map of debuggers, which debugger tools take
    /// after the slot.
    async fn watch_initial_tabs(&self, browser: &Browser) {
        let tabs: Vec<(String, FirefoxTab)> = read(&self.tabs)
            .tabs
            .iter()
            .map(|(id, tab)| (id.clone(), tab.clone()))
            .collect();
        for (id, tab) in tabs {
            super::debugger::watch_tab(self, browser, &id, &tab).await;
        }
    }

    /// Registers the tabs already open (moving a launched Firefox off its
    /// privileged start page).
    async fn register_initial_tabs(&self, browser: &Browser) -> Result<(), BackendError> {
        write(&self.tabs)
            .contexts
            .learn_own(Some(super::user_context::OWN));
        let mut open = open_contexts(browser).await;
        let launched = !self.is_attached().await;
        for tab in browser
            .attach_to_all_tabs()
            .await
            .map_err(lifecycle_error)?
        {
            if !is_tab_id(tab.context_id()) {
                continue;
            }
            let (url, user_context) = open
                .remove(tab.context_id())
                .map(|context| (context.url, context.user_context))
                .unwrap_or_default();
            // A fresh Firefox opens about:home, a privileged page where BiDi
            // refuses scripts without -remote-allow-system-access: start
            // from a blank tab instead (only in instances we launched).
            let (tab, url) = if launched && is_privileged_start_page(&url) {
                leave_start_page(browser, tab, &url).await
            } else {
                (tab, url)
            };
            write(&self.tabs).adopt_initial(tab, &url, user_context.as_deref());
        }
        Ok(())
    }

    /// The URL each tab is at, by its context id, asked of Firefox (empty
    /// when it does not answer): the one kept from its events
    /// ([`FirefoxTab::url`]) can be one the tab left, as Firefox announces
    /// no event for a move back from a `#fragment` to the page without one
    /// (#375). Never written back: a navigation can commit while Firefox
    /// answers, and its event's URL is the newer one.
    pub(crate) async fn urls_now(&self) -> HashMap<String, String> {
        match self.browser().await {
            Ok(browser) => open_contexts(&browser)
                .await
                .into_iter()
                .map(|(id, context)| (id, context.url))
                .collect(),
            Err(_) => HashMap::new(),
        }
    }

    /// The URL `tab` is at ([`Self::urls_now`]), else its last known one.
    pub(crate) async fn url_now(&self, tab: &FirefoxTab) -> String {
        let now = self.urls_now().await.remove(tab.tab.context_id());
        now.unwrap_or_else(|| tab.url.clone())
    }

    /// Removes what isolated tabs had, detaches the debuggers, stops the
    /// pump, ends the session and stops (or releases) the browser. Safe to
    /// call when nothing runs.
    pub(crate) async fn stop(&self) -> Result<(), BackendError> {
        self.crashed.store(false, Ordering::SeqCst);
        let client = read(&self.pump_client).clone();
        if let Some(client) = client {
            super::user_context::remove_all(&client, &self.tabs).await;
        }
        self.reset().await;
        let browser = self.browser.lock().await.take();
        match browser {
            Some(browser) => browser.stop().await.map_err(lifecycle_error),
            None => Ok(()),
        }
    }

    /// Replaces a dead session's pump, subscription and tabs with new ones.
    /// The user contexts of isolated tabs are still in Firefox, theirs to
    /// go with.
    async fn restart_session(&self, browser: &Arc<Browser>) -> Result<(), BackendError> {
        let contexts = std::mem::take(&mut write(&self.tabs).contexts);
        self.reset().await;
        write(&self.tabs).contexts = contexts;
        self.start(browser).await
    }

    /// Forgets everything tied to the current session: debuggers, pump,
    /// proxy handler, subscriptions and tabs (never the browser itself).
    async fn reset(&self) {
        // Bounded: a debugger tool in flight holds the debuggers lock, and
        // the browser must still be stopped within the shutdown budget.
        let detach = super::debugger::detach_all(self);
        let _ = tokio::time::timeout(DETACH_TIMEOUT, detach).await;
        *self.pump.lock().await = ListenerHandles::default();
        *self.proxy_task.lock().await = ListenerHandles::default();
        *self.proxy_intercept.lock().await = None;
        write(&self.custom_modules).clear();
        self.rdp_forwards.lock().await.clear();
        write(&self.tabs).clear();
        *write(&self.own_subscription) = None;
        *write(&self.pump_client) = None;
        self.lagged.store(0, Ordering::Relaxed);
        // A relaunched browser may have another profile (#77).
        self.downloads.lock().await.reset();
    }

    /// Whether the session is attached to a Firefox it did not launch
    /// (`--firefox-port`).
    pub(crate) async fn is_attached(&self) -> bool {
        self.spec.lock().await.firefox.firefox_port.is_some()
    }

    /// Whether `--idle-timeout` may stop the browser (#260): one this
    /// session launched (not attached with `--firefox-port`) and still has,
    /// headless, on a fresh profile.
    pub(crate) async fn idle_stoppable(&self) -> bool {
        let launched = owns_a_fresh_headless_browser(&*self.spec.lock().await);
        launched && !self.crashed.load(Ordering::SeqCst) && self.browser.lock().await.is_some()
    }

    /// `(host, BiDi port, profile dir)` of the running browser.
    pub(crate) async fn address(&self) -> Option<(String, u16, Option<std::path::PathBuf>)> {
        let browser = self.browser.lock().await.clone()?;
        let (host, port) = browser.debug_address().await;
        Some((host, port, browser.profile_dir().await))
    }

    /// The `browserVersion` of the session.
    pub(crate) async fn version(&self) -> Option<String> {
        let browser = self.browser.lock().await.clone()?;
        let client = browser.client().await.ok()?;
        let caps = client.session()?.capabilities;
        caps.get("browserVersion")
            .and_then(|v| v.as_str())
            .map(str::to_string)
    }

    /// The tab `id` (`None` = active), launching the browser first.
    pub(crate) async fn tab(&self, id: Option<&str>) -> Result<(String, FirefoxTab), BackendError> {
        self.browser().await?;
        read(&self.tabs)
            .get(id)
            .map_err(BackendError::InvalidArgument)
    }

    /// The JavaScript dialog open on tab `id`, if any.
    pub(crate) async fn open_dialog(&self, id: &str) -> Option<OpenDialog> {
        let (_, tab) = read(&self.tabs).get(Some(id)).ok()?;
        tab.dialog.lock().await.open.clone()
    }

    /// Events lost since the last call, as a note for the agent.
    pub(crate) fn lag_note(&self) -> Option<String> {
        let lost = self.lagged.swap(0, Ordering::Relaxed);
        (lost > 0).then(|| format!("{lost} browser events were lost (the server fell behind)"))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use bidi_browser_lite::test_support::{MockBidi, MockBidiBehavior};
    use serde_json::json;

    /// A session attached to a mock Firefox (no RDP).
    pub(crate) fn attached(mock: &MockBidi) -> FirefoxSession {
        let mut spec = FirefoxSpec::default();
        spec.firefox.firefox_port = Some(mock.port());
        spec.firefox.firefox_path = Some("/nonexistent/firefox".into());
        FirefoxSession::new(spec)
    }

    /// BID-03: A busy Firefox session is reported with what to do.
    #[tokio::test]
    async fn busy_session_error_is_actionable() {
        let mock = MockBidi::start(MockBidiBehavior::SessionBusy)
            .await
            .unwrap();
        let err = attached(&mock).browser().await.unwrap_err().to_string();
        assert!(err.contains("already has an automation session"), "{err}");
        assert!(err.contains(&mock.port().to_string()), "{err}");
    }

    /// BID-04 / BID-06: one subscription; stop ends the session and the pump.
    #[tokio::test]
    async fn stop_ends_session_and_pump() {
        // Given a running session over the mock, used twice
        let mock = MockBidi::start(MockBidiBehavior::Ready).await.unwrap();
        let session = attached(&mock);
        session.browser().await.unwrap();
        session.browser().await.unwrap();
        // Then it subscribed exactly once and registered the existing tab
        assert_eq!(mock.count("session.subscribe"), 1);
        assert_eq!(read(&session.tabs).tabs.len(), 1);
        let pump = session.pump.lock().await.abort_handles();
        // When it is stopped
        session.stop().await.unwrap();
        // Then the session was ended, the pump finished and the tabs cleared
        assert_eq!(mock.count("session.end"), 1);
        assert!(!mock.session_active());
        tokio::task::yield_now().await;
        assert!(pump.iter().all(|h| h.is_finished()));
        assert!(read(&session.tabs).tabs.is_empty());
    }

    /// IDLE-03 (#260): `--idle-timeout` stops only a Firefox the session
    /// launched and has, headless, on a fresh profile: never one attached
    /// with --firefox-port, a headed one, or a session that runs none.
    #[tokio::test]
    async fn only_launched_headless_firefoxes_are_idle_stoppable() {
        // Given the specs of a launched headless Firefox and of the others
        let mut spec = FirefoxSpec::default();
        spec.browser.headless = true;
        let mut headed = spec.clone();
        headed.browser.headless = false;
        let mut found = spec.clone();
        found.firefox.firefox_port = Some(9444);
        // Then only the first one is the server's to stop
        assert!(owns_a_fresh_headless_browser(&spec));
        assert!(!owns_a_fresh_headless_browser(&headed));
        assert!(!owns_a_fresh_headless_browser(&found));
        // And a session that launched nothing yet is left alone
        assert!(!FirefoxSession::new(spec).idle_stoppable().await);
        // And so is one attached to a running Firefox, even headless
        let mock = MockBidi::start(MockBidiBehavior::Ready).await.unwrap();
        let session = attached(&mock);
        session.spec.lock().await.browser.headless = true;
        session.browser().await.unwrap();
        assert!(!session.idle_stoppable().await);
        session.stop().await.unwrap();
    }

    /// BID-05: list_instances shows the Firefox version.
    #[tokio::test]
    async fn info_reports_firefox_version() {
        let mock = MockBidi::start(MockBidiBehavior::Ready).await.unwrap();
        let session = attached(&mock);
        session.browser().await.unwrap();
        assert_eq!(session.version().await.as_deref(), Some("157.0.1"));
        session.stop().await.unwrap();
    }

    /// REV-09: after the WebSocket is lost the next use starts a new
    /// session (subscription, pump, tabs) instead of reusing a dead pump.
    #[tokio::test]
    async fn lost_connection_starts_a_fresh_session() {
        // Given a running session whose WebSocket then drops
        let mock = MockBidi::start(MockBidiBehavior::Ready).await.unwrap();
        let session = attached(&mock);
        session.browser().await.unwrap();
        mock.drop_connections();
        // (and the old session is gone; an orphan one is reported instead)
        mock.release_session();
        for _ in 0..100 {
            if !session.connected() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(!session.connected());
        // When a tool uses the session again
        session.browser().await.unwrap();
        // Then the server subscribed again on a live connection
        assert_eq!(mock.count("session.subscribe"), 2);
        assert!(session.connected());
        session.stop().await.unwrap();
    }

    /// AUD-LC-07: once Firefox itself is gone (its port no longer answers),
    /// calls say to restart, without relaunching anything, until the
    /// instance is stopped (it answered "the browser was stopped" forever).
    #[tokio::test]
    async fn dead_firefox_says_to_restart() {
        // Given a running session whose Firefox then dies
        let mock = MockBidi::start(MockBidiBehavior::Ready).await.unwrap();
        let session = attached(&mock);
        session.browser().await.unwrap();
        drop(mock);
        for _ in 0..100 {
            if !session.connected() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        // When tools use the session, twice
        for _ in 0..2 {
            let error = session.browser().await.unwrap_err().to_string();
            // Then each says the browser is gone, and its tabs are forgotten
            assert_eq!(error, crate::handler::BROWSER_GONE);
        }
        assert!(read(&session.tabs).tabs.is_empty());
        // And once stopped (what restart_browser does first) it is not reported
        session.stop().await.unwrap();
        assert!(!session.crashed.load(Ordering::SeqCst));
    }

    /// NAV-10 (#119): a launched Firefox's start page (about:home) gives way
    /// to a new blank tab, whose blank page the first navigation replaces
    /// (as for open_tab): navigating it to about:blank left about:home and
    /// about:blank in its history, and history back reached them.
    #[tokio::test]
    async fn the_start_page_gives_way_to_a_new_tab() {
        // Given Firefox showing its start page (the mock's ctx-0)
        let mock = MockBidi::start(MockBidiBehavior::Ready).await.unwrap();
        let session = attached(&mock);
        let browser = session.browser().await.unwrap();
        let start = browser.attach_tab("ctx-0").await.unwrap();
        mock.clear_commands();
        // When the server leaves it
        let (tab, url) = leave_start_page(&browser, start, "about:home").await;
        // Then a new blank tab took its place and the start tab is closed,
        // never navigated
        assert_eq!((tab.context_id(), url.as_str()), ("ctx-1", "about:blank"));
        let closed = mock.commands_named("browsingContext.close");
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].params["context"], "ctx-0");
        assert_eq!(mock.count("browsingContext.navigate"), 0);
        session.stop().await.unwrap();
    }

    /// NAV-10 (#119): when Firefox cannot open a tab, the start tab is
    /// navigated to about:blank, as before.
    #[tokio::test]
    async fn the_start_page_is_left_in_place_when_no_tab_opens() {
        // Given Firefox refusing to open a tab
        let mock = MockBidi::start(MockBidiBehavior::Ready).await.unwrap();
        mock.respond_with(
            "browsingContext.create",
            |_| json!({"type": "error", "error": "unknown error", "message": "no window"}),
        );
        let session = attached(&mock);
        let browser = session.browser().await.unwrap();
        let start = browser.attach_tab("ctx-0").await.unwrap();
        // When the server leaves the start page
        let (tab, url) = leave_start_page(&browser, start, "about:home").await;
        // Then the start tab itself went to about:blank and stays open
        assert_eq!((tab.context_id(), url.as_str()), ("ctx-0", "about:blank"));
        let navigated = mock.commands_named("browsingContext.navigate");
        assert_eq!(navigated[0].params["url"], "about:blank");
        assert_eq!(mock.count("browsingContext.close"), 0);
        session.stop().await.unwrap();
    }

    /// Two tabs of a mock Firefox: `ctx-1` labelled "x", `ctx-2` unlabelled.
    async fn two_tabs(mock: &MockBidi) -> (bidi_browser_lite::BrowserClient, FirefoxTabs) {
        let client = bidi_browser_lite::BrowserClient::connect(
            &format!("127.0.0.1:{}", mock.port()),
            std::time::Duration::from_secs(5),
        )
        .await
        .unwrap();
        let mut tabs = FirefoxTabs::default();
        let first = client.attach("ctx-1").await.unwrap();
        tabs.register(first, NewTab::new(Some("x".into()), "about:blank"))
            .unwrap();
        let second = client.attach("ctx-2").await.unwrap();
        tabs.register(second, NewTab::new(None, "about:blank"))
            .unwrap();
        (client, tabs)
    }

    /// REV-06: labels stay unique when a context registers twice, and
    /// `check_new` refuses a taken label before a tab is created.
    #[tokio::test]
    async fn labels_stay_unique_when_a_context_registers_twice() {
        // Given tab-1 labelled "x" and tab-2 registered by the pump
        let mock = MockBidi::start(MockBidiBehavior::Ready).await.unwrap();
        let (client, mut tabs) = two_tabs(&mock).await;
        // When open_tab registers ctx-2 again with the label "x"
        let again = client.attach("ctx-2").await.unwrap();
        let taken = tabs.register(again, NewTab::new(Some("x".into()), "about:blank"));
        // Then it is refused, and so is a new tab with that label
        assert!(taken.is_err());
        assert!(tabs.check_new(Some("x")).is_err());
        assert!(tabs.check_new(Some("y")).is_ok());
    }

    /// #273: a tab's ref numbering lives as long as the tab: the tables of
    /// closed tabs no longer fill the cap and push out an open tab's.
    #[tokio::test]
    async fn a_closed_tab_takes_its_ref_table_with_it() {
        // Given tab-1, whose page gave refs up to e2
        let mock = MockBidi::start(MockBidiBehavior::Ready).await.unwrap();
        let (client, mut tabs) = two_tabs(&mock).await;
        let refs = |tabs: &FirefoxTabs, key: &str, given: Option<u64>| {
            let tab_refs = crate::handler::frames::TabRefs::page(&tabs.frames, Some(key));
            if let Some(given) = given {
                tab_refs.saw(&json!({"refs": given}));
            }
            tab_refs.floor()
        };
        refs(&tabs, "tab-1", Some(2));
        // When 70 other tabs are opened, give refs and are closed, by
        // close_tab and by the page
        for n in 0..70 {
            let context = format!("ctx-other-{n}");
            let tab = client.attach(&context).await.unwrap();
            let id = tabs
                .register(tab, NewTab::new(None, "about:blank"))
                .unwrap();
            refs(&tabs, &id, Some(5));
            match n % 2 {
                0 => drop(tabs.remove(&id)),
                _ => drop(tabs.remove_context(&context)),
            }
            assert_eq!(refs(&tabs, &id, None), 0, "{id} kept its table");
        }
        // Then tab-1 still numbers its refs above e2
        assert_eq!(refs(&tabs, "tab-1", None), 2);
        // And tabs cleared for a new browser keep none
        tabs.clear();
        assert_eq!(refs(&tabs, "tab-1", None), 0);
    }

    /// ISSUE-95: a tab the browser announces once the instance holds
    /// MAX_TABS is not registered but counted, for the action that opened
    /// it to say so (it was dropped without a word).
    #[tokio::test]
    async fn a_tab_beyond_the_cap_is_counted() {
        // Given an instance at the cap
        let mock = MockBidi::start(MockBidiBehavior::Ready).await.unwrap();
        let (client, mut tabs) = two_tabs(&mock).await;
        for n in 3..=MAX_TABS {
            let tab = client.attach(&format!("ctx-{n}")).await.unwrap();
            tabs.adopt(tab, "about:blank", None);
        }
        assert_eq!((tabs.tabs.len(), tabs.untracked), (MAX_TABS, 0));
        // When the page opens one more
        let extra = client.attach("ctx-extra").await.unwrap();
        tabs.adopt(extra, "http://a/", None);
        // Then it is counted, not registered
        assert_eq!((tabs.tabs.len(), tabs.untracked), (MAX_TABS, 1));
    }

    /// #180: the only tab, open when the session started, unlabelled and
    /// blank, is the start tab open_tab takes; a tab an action opened, a
    /// labelled one, one that left about:blank, an isolated one (#384) or
    /// one among others is not.
    #[tokio::test]
    async fn only_an_untouched_initial_tab_is_the_start_tab() {
        let mock = MockBidi::start(MockBidiBehavior::Ready).await.unwrap();
        let client = bidi_browser_lite::BrowserClient::connect(
            &format!("127.0.0.1:{}", mock.port()),
            std::time::Duration::from_secs(5),
        )
        .await
        .unwrap();
        // Given the tab the session found open
        let mut tabs = FirefoxTabs::default();
        tabs.adopt_initial(client.attach("ctx-1").await.unwrap(), "about:blank", None);
        // Then it is the start tab
        assert_eq!(
            tabs.start_tab().map(|t| t.context_id().to_string()),
            Some("ctx-1".into())
        );
        // But not once it went elsewhere, nor labelled
        tabs.tabs.get_mut("tab-1").unwrap().url = "http://a/".into();
        assert!(tabs.start_tab().is_none());
        tabs.tabs.get_mut("tab-1").unwrap().url = "about:blank".into();
        tabs.tabs.get_mut("tab-1").unwrap().label = Some("x".into());
        assert!(tabs.start_tab().is_none());
        tabs.tabs.get_mut("tab-1").unwrap().label = None;
        tabs.tabs.get_mut("tab-1").unwrap().user_context = Some("U1".into());
        assert!(tabs.start_tab().is_none());
        tabs.tabs.get_mut("tab-1").unwrap().user_context = None;
        assert!(tabs.start_tab().is_some());
        // Nor beside another tab
        tabs.register(
            client.attach("ctx-2").await.unwrap(),
            NewTab::new(None, "about:blank"),
        )
        .unwrap();
        assert!(tabs.start_tab().is_none());
        // And a blank tab an action opened never is
        tabs.remove("tab-1");
        assert!(tabs.start_tab().is_none());
    }

    /// REV-13: tab ids are not reused after a restart.
    #[tokio::test]
    async fn tab_ids_are_not_reused_after_clear() {
        // Given tab-1 and tab-2
        let mock = MockBidi::start(MockBidiBehavior::Ready).await.unwrap();
        let (client, mut tabs) = two_tabs(&mock).await;
        // When the tabs are cleared (restart) and a tab registers
        tabs.clear();
        let tab = client.attach("ctx-3").await.unwrap();
        let id = tabs
            .register(tab, NewTab::new(None, "about:blank"))
            .unwrap();
        // Then it gets a new id
        assert_eq!(id, "tab-3");
        assert!(tabs.tabs.len() == 1 && tabs.parents.is_empty());
    }

    /// REV-12: destroying a context forgets its whole iframe subtree.
    #[test]
    fn destroying_a_context_forgets_its_subtree() {
        // Given ctx-1 > frame-a > frame-b, and ctx-9 > frame-z
        let mut tabs = FirefoxTabs::default();
        for (child, parent) in [
            ("frame-a", "ctx-1"),
            ("frame-b", "frame-a"),
            ("frame-z", "ctx-9"),
        ] {
            tabs.parents.insert(child.into(), parent.into());
        }
        // When ctx-1 is destroyed
        tabs.remove_context("ctx-1");
        // Then only ctx-9's frame remains
        assert_eq!(tabs.parents.len(), 1);
        assert!(tabs.parents.contains_key("frame-z"));
    }
}
