use crate::handler::cdp_domains;
use crate::handler::chrome_instance::tab_registry::TabRegistry;
use cdp_browser_lite::{BrowserClient, CdpResult, WsResponse};
use std::sync::{Arc, RwLock};
use tokio_stream::StreamExt;

/// Brings the active tab to the browser's front. The browser shows one tab
/// per window: the others are hidden (`visibilityState`), run no
/// `requestAnimationFrame`, throttle their timers and Chrome draws no frame
/// of them (an element screenshot waits until it times out). The browser
/// picks its own front tab when a page opens or closes one, so it is set
/// back to the tab the tools act on. Best effort: a failure is logged.
pub(crate) async fn front_active(tabs: &RwLock<TabRegistry>) {
    let active = {
        let registry = crate::util::sync::read(tabs);
        registry.active_tab_id.as_ref().and_then(|id| {
            registry
                .tabs
                .get(id)
                .map(|entry| (id.clone(), entry.tab.clone()))
        })
    };
    if let Some((tab_id, tab)) = active
        && let Err(e) = tab.activate().await
    {
        let error = cdp_domains::event_pump::error_kind(&e);
        tracing::debug!(tab_id, error, "could not bring the active tab to the front");
    }
}

/// Waits (at most `limit`) until the pages Chrome announced are registered,
/// so an action that opened a tab can name it even when its reply comes
/// before the listener attached the page.
pub(crate) async fn registrations_done(tabs: &RwLock<TabRegistry>, limit: std::time::Duration) {
    let deadline = tokio::time::Instant::now() + limit;
    let pending = || {
        let registry = crate::util::sync::read(tabs);
        registry.opening > 0 || registry.discovering()
    };
    while pending() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(REGISTRATION_POLL).await;
    }
}

/// How often [`registrations_done`] looks again.
const REGISTRATION_POLL: std::time::Duration = std::time::Duration::from_millis(20);

/// Makes tab `tab_id` the active one and brings it to the front.
pub(crate) async fn make_active(tabs: &RwLock<TabRegistry>, tab_id: &str) -> Result<(), String> {
    crate::util::sync::write(tabs).switch_tab(tab_id)?;
    front_active(tabs).await;
    Ok(())
}

/// Forgets tab `tab_id` (closed by close_tab, the page or the user) and
/// brings the active tab, maybe another one now, to the front. The context
/// of an isolated tab goes with its last one (#384). Returns the active tab
/// id.
pub(crate) async fn forget_tab(tabs: &RwLock<TabRegistry>, tab_id: &str) -> Option<String> {
    let closed = crate::util::sync::write(tabs).remove_tab(tab_id);
    if let Some(closed) = closed {
        super::browser_context::tab_closed(tabs, &closed).await;
    }
    front_active(tabs).await;
    crate::util::sync::read(tabs).active_tab_id.clone()
}

pub(crate) fn start_tab_lifecycle_listener(
    browser_client: BrowserClient,
    tabs: Arc<RwLock<TabRegistry>>,
    enable_webmcp: bool,
) -> tokio::task::JoinHandle<()> {
    let mut target_events = browser_client.client().on_domain("Target");
    let bc = browser_client.clone();
    let tabs_clone = tabs.clone();
    crate::util::sync::write(&tabs).start_listing();

    tokio::spawn(async move {
        // #141: popups are paused until their first requests can be
        // recorded; owned by this task, so aborted with it.
        let mut _pages = cdp_domains::event_pump::ListenerHandles::default();
        _pages.push(super::page_attach::start_page_watcher(
            bc.client().clone(),
            tabs_clone.clone(),
        ));
        // ISSUE-97: the pages open before discovery are not opened by any
        // action; those open once it is on are each announced (Chrome's
        // replay) or closed on `target_events`, and actions wait for that.
        let own = super::browser_context::own(&bc).await;
        crate::util::sync::write(&tabs_clone)
            .contexts
            .learn_own(own.as_deref());
        let before = open_pages(&bc).await;
        // Enable target discovery to receive targetCreated/targetDestroyed events
        let _ = bc.set_discover_targets(true).await;
        let announced = open_pages(&bc).await;
        crate::util::sync::write(&tabs_clone).set_preexisting(before, announced);

        while let Some(item) = target_events.next().await {
            match item {
                Ok(event) => {
                    let _ = process_target_event(&event, &bc, &tabs_clone, enable_webmcp).await;
                }
                Err(e) => {
                    tracing::warn!(
                        error = crate::handler::cdp_domains::event_pump::error_kind(&e),
                        "target lifecycle event stream error"
                    );
                    // Events were lost: the replay may never complete.
                    crate::util::sync::write(&tabs_clone).replay_finished();
                }
            }
        }
        crate::util::sync::write(&tabs_clone).replay_finished();
    })
}

/// The target ids of the browser's pages (see [`is_page`]); none, logged,
/// when they cannot be listed.
async fn open_pages(browser: &BrowserClient) -> Vec<String> {
    match browser.list_targets().await {
        Ok(targets) => targets
            .into_iter()
            .filter(|t| is_page(&t.r#type, &t.url))
            .map(|page| page.target_id)
            .collect(),
        Err(e) => {
            let error = crate::handler::cdp_domains::event_pump::error_kind(&e);
            tracing::warn!(error, "could not list the open pages");
            Vec::new()
        }
    }
}

async fn process_target_event(
    event: &WsResponse,
    browser_client: &BrowserClient,
    tabs: &Arc<RwLock<TabRegistry>>,
    enable_webmcp: bool,
) -> CdpResult<()> {
    let (Some(method), Some(params)) = (event.method.as_deref(), &event.params) else {
        return Ok(());
    };
    match method {
        "Target.targetCreated" => {
            if let Some(page) = Page::of_target(params) {
                crate::util::sync::write(tabs).opening += 1;
                on_page_created(browser_client, tabs, page, enable_webmcp).await;
                let mut registry = crate::util::sync::write(tabs);
                registry.opening = registry.opening.saturating_sub(1);
                registry.replayed(page.target_id);
            }
        }
        "Target.targetDestroyed" => {
            if let Some(target_id) = params.get("targetId").and_then(|v| v.as_str()) {
                crate::util::sync::write(tabs).replayed(target_id);
                let tab_id = crate::util::sync::read(tabs)
                    .tabs
                    .iter()
                    .find(|(_, entry)| entry.tab.target_id() == target_id)
                    .map(|(id, _)| id.clone());
                if let Some(tab_id) = tab_id {
                    forget_tab(tabs, &tab_id).await;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// A page Chrome announced.
#[derive(Clone, Copy)]
struct Page<'a> {
    target_id: &'a str,
    url: &'a str,
    /// The browser context it is in.
    context: Option<&'a str>,
}

impl<'a> Page<'a> {
    /// The page of a created target, ignoring extension pages.
    fn of_target(params: &'a serde_json::Value) -> Option<Self> {
        let info = params.get("targetInfo")?;
        let part = |key: &str| info.get(key).and_then(|v| v.as_str());
        let page = Self {
            target_id: part("targetId")?,
            url: part("url")?,
            context: part("browserContextId"),
        };
        is_page(part("type").unwrap_or_default(), page.url).then_some(page)
    }
}

/// Whether a target of `kind` showing `url` is a page the server tracks
/// as a tab (extension pages are not).
fn is_page(kind: &str, url: &str) -> bool {
    kind == "page" && !url.starts_with("chrome-extension://")
}

/// Registers a page the browser opened (unless already known) and starts
/// its listeners.
async fn on_page_created(
    browser_client: &BrowserClient,
    tabs: &Arc<RwLock<TabRegistry>>,
    page: Page<'_>,
    enable_webmcp: bool,
) {
    let target_id = page.target_id;
    let already_exists = crate::util::sync::read(tabs)
        .tabs
        .values()
        .any(|entry| entry.tab.target_id() == target_id);
    if already_exists {
        return;
    }
    let Ok(tab) = browser_client.attach(target_id).await else {
        return;
    };
    let context = crate::util::sync::read(tabs)
        .contexts
        .isolating(page.context);
    let info = super::tab_registry::NewTab::new(None, page.url).isolated_in(context);
    // Enabled in the background: a page that does not answer (closed while
    // its domains are enabled) would hold up every target event after it,
    // a popup it opened among them (#202).
    let setup = Setup {
        enable_webmcp,
        enabling: Enabling::InBackground,
    };
    let registered = register(tabs, &tab, info, setup);
    if registered.await.is_err() {
        // At the cap (no label to refuse): counted for the action that
        // opened it to say so (ISSUE-95), and its session released.
        crate::util::sync::write(tabs).note_untracked(target_id);
        let _ = tab.detach().await;
    }
}

/// How [`register`] sets a tab up.
#[derive(Clone, Copy)]
struct Setup {
    /// Whether WebMCP is on (`--enable-webmcp`).
    enable_webmcp: bool,
    enabling: Enabling,
}

/// How [`register`] enables a tab's domains.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Enabling {
    /// Before it returns: the caller acts on the tab next (`open_tab`
    /// navigates it, and its requests must be recorded). Also when the
    /// target listener registered the page first: `open_tab` answered while
    /// it was still being enabled, which undid what a debugger tool set
    /// next (`Debugger.setSkipAllPauses`), and nothing paused.
    Awaited,
    /// In a task owned by the tab's listeners (aborted when the tab goes):
    /// a page the browser opened, which the target listener must not wait
    /// for (#202).
    InBackground,
}

/// Registers `tab` and enables its domains before returning (see
/// [`register`]).
pub(crate) async fn register_and_listen(
    tabs: &Arc<RwLock<TabRegistry>>,
    tab: &cdp_browser_lite::Tab,
    info: super::tab_registry::NewTab,
    enable_webmcp: bool,
) -> Result<String, String> {
    let setup = Setup {
        enable_webmcp,
        enabling: Enabling::Awaited,
    };
    register(tabs, tab, info, setup).await
}

/// Registers `tab`, then starts its listeners **before** enabling its
/// domains: enabling is what makes Chrome emit its authoritative replay
/// (`WebMCP.enable` re-emits the whole tool list, `Debugger.enable` replays
/// `scriptParsed`, ...). A subscriber created afterwards never sees those
/// events — tokio's broadcast channel delivers nothing retroactively — and
/// nothing re-triggers them once the page is loaded. Attaching to an
/// already-loaded page is even more exposed: the replay is the only way to
/// learn about tools it registered before we arrived.
async fn register(
    tabs: &Arc<RwLock<TabRegistry>>,
    tab: &cdp_browser_lite::Tab,
    info: super::tab_registry::NewTab,
    setup: Setup,
) -> Result<String, String> {
    let Setup {
        enable_webmcp,
        enabling,
    } = setup;
    let (tab_id, enabled, mut done, states) = {
        let mut registry = crate::util::sync::write(tabs);
        let tab_id = registry.register_tab(tab.clone(), info, enable_webmcp)?;
        let Some(entry) = registry.tabs.get(&tab_id) else {
            return Ok(tab_id);
        };
        // Only the registration whose session the entry kept wires it: the
        // other one (same target, another session) would replace the
        // listeners with ones deaf to the events of the session in use.
        let kept = entry.tab.session_id() == tab.session_id();
        let enabled = kept.then(|| entry.enabled.clone());
        let done = entry.enabled.subscribe();
        (tab_id, enabled, done, entry.domain_states())
    };
    if let Some(enabled) = enabled {
        let (webmcp, debugger) = (states.webmcp.clone(), states.debugger.clone());
        let mut handles = cdp_domains::start_tab_listeners(tab, states);
        let tab = tab.clone();
        let enable = async move {
            cdp_domains::enable_tab_domains(&tab, &webmcp, &debugger).await;
            enabled.send_replace(true);
        };
        if enabling == Enabling::InBackground {
            handles.push(tokio::spawn(enable));
            crate::util::sync::write(tabs).attach_listeners(&tab_id, handles);
            return Ok(tab_id);
        }
        crate::util::sync::write(tabs).attach_listeners(&tab_id, handles);
        enable.await;
    } else if enabling == Enabling::Awaited {
        // Fails when the tab goes, and the task enabling it with it.
        let _ = done.wait_for(|done| *done).await;
    }
    Ok(tab_id)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::handler::chrome_instance::tab_registry::NewTab;
    use std::time::Duration;

    /// A page in the browser's own context.
    fn page<'a>(target_id: &'a str, url: &'a str) -> Page<'a> {
        Page {
            target_id,
            url,
            context: None,
        }
    }

    /// TAB-RACE1: `open_tab` and the `Target.targetCreated` listener attach
    /// the same page twice (two sessions). The losing registration must not
    /// replace the winner's listeners: commands go through the winner's
    /// session, so events answered there (`Tracing.tracingComplete`) would
    /// be lost.
    #[tokio::test]
    async fn second_registration_of_a_target_keeps_the_first_listeners() {
        // Given one page attached twice and the first attachment registered
        let port = crate::handler::cdp_domains::tests::spawn_mock_chrome_server().await;
        let browser = BrowserClient::connect(&format!("127.0.0.1:{port}"), Duration::from_secs(2))
            .await
            .expect("connect");
        let first = browser.attach("T-tab-1").await.expect("first attach");
        let second = browser.attach("T-tab-1").await.expect("second attach");
        assert_ne!(first.session_id(), second.session_id());
        let tabs = Arc::new(RwLock::new(TabRegistry::new(8)));
        let id = register_and_listen(&tabs, &first, NewTab::new(None, "about:blank"), false)
            .await
            .expect("first registration");
        let winners = crate::util::sync::read(&tabs).tabs[&id]
            .listeners
            .as_ref()
            .expect("listeners")
            .abort_handles();

        // When the second attachment registers the same target
        let again = register_and_listen(&tabs, &second, NewTab::new(None, "about:blank"), false)
            .await
            .expect("second registration");
        tokio::time::sleep(Duration::from_millis(50)).await;

        // Then it gets the same id and the first listeners keep running
        assert_eq!(again, id);
        assert!(winners.iter().all(|h| !h.is_finished()));
        let registry = crate::util::sync::read(&tabs);
        assert_eq!(registry.tabs[&id].tab.session_id(), first.session_id());
    }

    /// #202: a page the browser opened is registered without waiting for
    /// its domains to be enabled: a page that does not answer (closed while
    /// they are enabled, here `Debugger.enable` held for 1.5 s) no longer
    /// holds up the target events after it, and a popup opened meanwhile
    /// is named by the action that opened it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_page_slow_to_enable_does_not_hold_up_the_next() {
        // Given a page whose debugger answers late
        let mock = crate::handler::cdp_domains::tests::spawn_recording_mock().await;
        mock.respond_with("Debugger.enable", |_| {
            std::thread::sleep(Duration::from_millis(1500));
            serde_json::json!({})
        });
        let addr = format!("127.0.0.1:{}", mock.http_port);
        let browser = BrowserClient::connect(&addr, Duration::from_secs(5))
            .await
            .unwrap();
        let tabs = Arc::new(RwLock::new(TabRegistry::new(8)));
        // When the browser announces it
        let started = std::time::Instant::now();
        on_page_created(&browser, &tabs, page("T-page-1", "about:blank"), false).await;
        // Then it is registered at once, its domains enabled meanwhile
        assert!(
            started.elapsed() < Duration::from_millis(1000),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(crate::util::sync::read(&tabs).tabs.len(), 1);
        for _ in 0..300 {
            if !mock.commands_named("Audits.enable").is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(mock.commands_named("Audits.enable").len(), 1);
    }

    /// `open_tab` finds its page registered by the target listener more
    /// often than not, its domains still being enabled in the background.
    /// It answered meanwhile, and the end of it undid what a debugger tool
    /// set next: nothing paused (found with #382).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_page_the_listener_registered_first_is_enabled_on_return() {
        // Given a page open_tab opened and the listener registered first,
        // whose debugger answers late
        let mock = crate::handler::cdp_domains::tests::spawn_recording_mock().await;
        mock.respond_with("Debugger.enable", |_| {
            std::thread::sleep(Duration::from_millis(200));
            serde_json::json!({})
        });
        let addr = format!("127.0.0.1:{}", mock.http_port);
        let browser = BrowserClient::connect(&addr, Duration::from_secs(5))
            .await
            .unwrap();
        let opened = browser.attach("T-page-1").await.unwrap();
        let tabs = Arc::new(RwLock::new(TabRegistry::new(8)));
        on_page_created(&browser, &tabs, page("T-page-1", "about:blank"), false).await;
        assert!(mock.commands_named("WebMCP.enable").is_empty());
        // When open_tab registers it
        let info = NewTab::new(None, "about:blank");
        let id = register_and_listen(&tabs, &opened, info, false).await;
        // Then it returns once the last of its domains is enabled
        assert_eq!(id.as_deref(), Ok("tab-1"));
        assert_eq!(mock.commands_named("WebMCP.enable").len(), 1);
    }

    /// The wait of the test above ends with the tab: a page closed while
    /// its domains are enabled does not hold up the call that opened it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_page_closed_while_it_is_enabled_is_not_waited_for() {
        // Given a page the listener registered, whose debugger never answers
        let mock = crate::handler::cdp_domains::tests::spawn_recording_mock().await;
        mock.respond_with("Debugger.enable", |_| {
            std::thread::sleep(Duration::from_millis(1500));
            serde_json::json!({})
        });
        let addr = format!("127.0.0.1:{}", mock.http_port);
        let browser = BrowserClient::connect(&addr, Duration::from_secs(5))
            .await
            .unwrap();
        let opened = browser.attach("T-page-1").await.unwrap();
        let tabs = Arc::new(RwLock::new(TabRegistry::new(8)));
        on_page_created(&browser, &tabs, page("T-page-1", "about:blank"), false).await;
        // When it is forgotten while open_tab waits for it (from a thread:
        // the mock's sleep may hold the runtime's timers)
        let started = std::time::Instant::now();
        let registry = tabs.clone();
        let closing = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            crate::util::sync::write(&registry).remove_tab("tab-1");
        });
        let info = NewTab::new(None, "about:blank");
        let id = register_and_listen(&tabs, &opened, info, false).await;
        // Then open_tab does not wait for the rest
        let waited = started.elapsed();
        closing.join().unwrap();
        assert_eq!(id.as_deref(), Ok("tab-1"));
        assert!(waited < Duration::from_millis(1000), "{waited:?}");
    }

    pub(crate) type Mock = &'static cdp_browser_lite::test_support::mock_devtools::MockDevTools;

    /// A mock Chrome instance with pages `T-page-1` (tab-1) and `T-page-2`
    /// (tab-2) registered, tab-2 active.
    pub(crate) async fn two_tabs() -> (Mock, crate::handler::McpHandler, BrowserClient) {
        use crate::handler::cdp_domains::tests::{mock_handler, spawn_recording_mock};
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let addr = format!("127.0.0.1:{}", mock.http_port);
        let browser = BrowserClient::connect(&addr, Duration::from_secs(5))
            .await
            .unwrap();
        for target in ["T-page-1", "T-page-2"] {
            let tab = browser.attach(target).await.unwrap();
            let info = NewTab::new(None, "about:blank");
            crate::util::sync::write(&session.tabs)
                .register_tab(tab, info, false)
                .unwrap();
        }
        crate::util::sync::write(&session.tabs)
            .switch_tab("tab-2")
            .unwrap();
        (mock, handler, browser)
    }

    /// The targets `Target.activateTarget` was sent for, in order.
    pub(crate) fn activated(mock: Mock) -> Vec<String> {
        mock.commands_named("Target.activateTarget")
            .iter()
            .filter_map(|c| c.params["targetId"].as_str().map(str::to_string))
            .collect()
    }

    /// ISSUE-68 (Chrome): closing the active tab (close_tab forgets it
    /// this way) brings the next active one to the browser's front, so its
    /// page is not left hidden.
    #[tokio::test]
    async fn closing_the_active_tab_fronts_the_next_one() {
        // Given tab-1 and the active tab-2
        let (mock, handler, _browser) = two_tabs().await;
        let session = handler.session(None).await.unwrap();
        // When the active tab is forgotten after its close
        let active = forget_tab(&session.tabs, "tab-2").await;
        // Then tab-1 is active and in front
        assert_eq!(active.as_deref(), Some("tab-1"));
        assert_eq!(activated(mock).last().map(String::as_str), Some("T-page-1"));
    }

    /// ISSUE-95 (Chrome): a page Chrome announces while the instance is at
    /// its cap is not registered but counted, for the action that opened
    /// it to say so (it was dropped without a word).
    #[tokio::test]
    async fn a_page_beyond_the_cap_is_counted() {
        // Given an instance that holds one tab, its cap
        let mock = crate::handler::cdp_domains::tests::spawn_recording_mock().await;
        let address = format!("127.0.0.1:{}", mock.http_port);
        let browser = BrowserClient::connect(&address, Duration::from_secs(2))
            .await
            .expect("connect");
        let tabs = Arc::new(RwLock::new(TabRegistry::new(1)));
        let first = browser.attach("T-tab-1").await.expect("attach");
        register_and_listen(&tabs, &first, NewTab::new(None, "about:blank"), false)
            .await
            .expect("registration");
        // When Chrome announces a page the instance's page opened
        on_page_created(&browser, &tabs, page("T-popup", "http://a/"), false).await;
        // Then it is counted, not registered, and its session released
        let registry = crate::util::sync::read(&tabs);
        assert_eq!((registry.tabs.len(), registry.untracked), (1, 1));
        assert_eq!(mock.commands_named("Target.detachFromTarget").len(), 1);
    }

    /// ISSUE-97 (Chrome): at the cap, a page that was open when the server
    /// attached (Chrome's replay of its pages) is not counted as untracked,
    /// nor is a page counted twice when Chrome announces it again.
    #[tokio::test]
    async fn pages_already_open_or_announced_twice_are_not_counted() {
        // Given an instance at its cap of one tab, with T-old open before
        let mock = crate::handler::cdp_domains::tests::spawn_recording_mock().await;
        let address = format!("127.0.0.1:{}", mock.http_port);
        let browser = BrowserClient::connect(&address, Duration::from_secs(2))
            .await
            .expect("connect");
        let tabs = Arc::new(RwLock::new(TabRegistry::new(1)));
        let first = browser.attach("T-tab-1").await.expect("attach");
        register_and_listen(&tabs, &first, NewTab::new(None, "about:blank"), false)
            .await
            .expect("registration");
        let old = vec!["T-old".to_string()];
        crate::util::sync::write(&tabs).set_preexisting(old.clone(), old);
        // When Chrome announces T-old, then T-popup twice
        on_page_created(&browser, &tabs, page("T-old", "http://a/"), false).await;
        on_page_created(&browser, &tabs, page("T-popup", "http://a/"), false).await;
        on_page_created(&browser, &tabs, page("T-popup", "http://a/"), false).await;
        // Then only T-popup is counted, once
        assert_eq!(crate::util::sync::read(&tabs).untracked, 1);
    }

    /// ISSUE-97 (Chrome): an action waits until Chrome announced (or
    /// closed) every page open when the listener started, so the tab it
    /// opened, announced after them, is registered when it names it.
    #[tokio::test]
    async fn actions_wait_for_the_pages_open_before() {
        use crate::handler::cdp_domains::tests::make_event;
        let mock = crate::handler::cdp_domains::tests::spawn_recording_mock().await;
        let address = format!("127.0.0.1:{}", mock.http_port);
        let browser = BrowserClient::connect(&address, Duration::from_secs(2))
            .await
            .expect("connect");
        let tabs = Arc::new(RwLock::new(TabRegistry::new(8)));
        // Given the listener is listing, then found two pages
        crate::util::sync::write(&tabs).start_listing();
        assert!(crate::util::sync::read(&tabs).discovering());
        let open = vec!["T-a".to_string(), "T-b".to_string()];
        crate::util::sync::write(&tabs).set_preexisting(open.clone(), open);
        // When Chrome announces one and closes the other
        let info = serde_json::json!({"targetInfo": {"targetId": "T-a", "type": "page", "url": "http://a/"}});
        process_target_event(
            &make_event("Target.targetCreated", info),
            &browser,
            &tabs,
            false,
        )
        .await
        .unwrap();
        assert!(crate::util::sync::read(&tabs).discovering());
        let gone = serde_json::json!({"targetId": "T-b"});
        process_target_event(
            &make_event("Target.targetDestroyed", gone),
            &browser,
            &tabs,
            false,
        )
        .await
        .unwrap();
        // Then nothing is left to wait for, and T-a is a registered tab
        let registry = crate::util::sync::read(&tabs);
        assert!(!registry.discovering());
        assert_eq!(registry.tabs.len(), 1);
        // And a replay whose events were lost is not waited for
        drop(registry);
        crate::util::sync::write(&tabs).set_preexisting(Vec::new(), vec!["T-c".to_string()]);
        assert!(crate::util::sync::read(&tabs).discovering());
        crate::util::sync::write(&tabs).replay_finished();
        assert!(!crate::util::sync::read(&tabs).discovering());
        let registry = crate::util::sync::read(&tabs);
        // And a cleared registry (the listener aborted) waits for nothing
        drop(registry);
        let mut registry = crate::util::sync::write(&tabs);
        registry.start_listing();
        registry.opening = 3;
        registry.clear();
        assert!(!registry.discovering() && registry.opening == 0);
    }

    /// ISSUE-68 (Chrome): a click that opens a tab waits for the listener
    /// to register the pages Chrome announced, so the reply names the tab
    /// (and the opener is brought back to the front), within a bound.
    #[tokio::test]
    async fn opened_pages_are_awaited_until_registered() {
        // Given a page Chrome announced, registered 60 ms later
        let tabs = Arc::new(RwLock::new(TabRegistry::new(8)));
        crate::util::sync::write(&tabs).opening = 1;
        let later = tabs.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            crate::util::sync::write(&later).opening = 0;
        });
        // When the click waits for registrations
        let start = std::time::Instant::now();
        registrations_done(&tabs, Duration::from_secs(2)).await;
        // Then it waited for that one, not for the bound
        let waited = start.elapsed();
        assert!(waited >= Duration::from_millis(60), "{waited:?}");
        assert!(waited < Duration::from_secs(1), "{waited:?}");
        // And a registration that never ends costs only the bound
        crate::util::sync::write(&tabs).opening = 1;
        let start = std::time::Instant::now();
        registrations_done(&tabs, Duration::from_millis(100)).await;
        assert!(start.elapsed() < Duration::from_millis(500));
    }

    /// ISSUE-68 (Chrome): a tab open_tab created becomes the active one,
    /// in front, as the browser shows it.
    #[tokio::test]
    async fn an_opened_tab_becomes_active_in_front() {
        // Given tab-1 and the active tab-2
        let (mock, handler, _browser) = two_tabs().await;
        let session = handler.session(None).await.unwrap();
        // When tab-1 is made active
        make_active(&session.tabs, "tab-1").await.unwrap();
        // Then it is active and in front
        let active = crate::util::sync::read(&session.tabs).active_tab_id.clone();
        assert_eq!(active.as_deref(), Some("tab-1"));
        assert_eq!(activated(mock).last().map(String::as_str), Some("T-page-1"));
    }

    /// ISSUE-68 (Chrome): a tab the page or the user closed brings the
    /// active one back to the front.
    #[tokio::test]
    async fn a_tab_closed_by_the_page_fronts_the_active_one() {
        // Given tab-1 and the active tab-2
        let (mock, handler, browser) = two_tabs().await;
        let session = handler.session(None).await.unwrap();
        // When Chrome reports tab-2's page destroyed
        let event: WsResponse = serde_json::from_value(serde_json::json!({
            "method": "Target.targetDestroyed", "params": {"targetId": "T-page-2"}
        }))
        .unwrap();
        process_target_event(&event, &browser, &session.tabs, false)
            .await
            .unwrap();
        // Then tab-1 is active and in front
        let active = crate::util::sync::read(&session.tabs).active_tab_id.clone();
        assert_eq!(active.as_deref(), Some("tab-1"));
        assert_eq!(activated(mock).last().map(String::as_str), Some("T-page-1"));
    }
}
