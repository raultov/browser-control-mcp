use super::browser_context;
use crate::handler::McpHandler;
use crate::handler::cdp_domains::page::navigate::{load_and_wait, unless_stopped};
use crate::handler::navigation::{NavigationOutcome, open_tab_navigation_failed};
use rust_mcp_sdk::{
    macros,
    schema::{CallToolError, CallToolRequestParams, CallToolResult},
};

#[macros::mcp_tool(
    name = "open_tab",
    description = "Opens a tab (launching the instance if needed), makes it the active tab and waits for url to load. Returns its tab_id.",
    destructive_hint = false
)]
#[derive(Debug, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema)]
pub struct OpenTabTool {
    /// Default: 'default'.
    pub instance_id: Option<String>,
    /// Default: about:blank.
    pub url: Option<String>,
    /// Unique label.
    pub label: Option<String>,
    /// Behind the active tab, which stays active and shown. Default: false.
    pub background: Option<bool>,
    /// As a new visitor: cookies, storage and cache of its own, gone when it closes. Default: false.
    pub isolated: Option<bool>,
}

/// The page a new tab is created on.
const BLANK: &str = "about:blank";

/// The URL to navigate a freshly created (blank) tab to, if any.
fn deferred_navigation(url: &str) -> Option<&str> {
    (url != BLANK).then_some(url)
}

/// How `open_tab` creates a tab.
#[derive(Clone, Copy, Default)]
struct Opening {
    /// Behind the one shown (#340).
    background: bool,
    /// In a browser context of its own (#384).
    isolated: bool,
}

/// Creates a blank tab as `opening` says and registers it with its
/// listeners. The label and the tab limit are checked first, and a tab that
/// still fails to register is closed: no page is left open that no tab id
/// reaches, nor a context that no page is in.
async fn create_tab(
    session: &crate::handler::BrowserSession,
    label: Option<String>,
    url: &str,
    opening: Opening,
) -> Result<(String, String), CallToolError> {
    crate::util::sync::read(&session.tabs)
        .check_new(label.as_deref())
        .map_err(CallToolError::from_message)?;
    let browser_client = session.browser_client().await?;
    let context = match opening.isolated {
        true => Some(browser_context::create(session, &browser_client).await?),
        false => None,
    };
    let info = super::tab_registry::NewTab::new(label, url).isolated_in(context.clone());
    let tab = blank_tab(&browser_client, opening.background, context.as_deref());
    let created = match tab.await {
        Err(e) => Err(format!("Failed to create new tab: {e}")),
        Ok(tab) => {
            let target_id = tab.target_id().to_string();
            let webmcp = session.enable_webmcp;
            let register = super::tab_lifecycle::register_and_listen;
            match register(&session.tabs, &tab, info, webmcp).await {
                Ok(tab_id) => Ok((tab_id, target_id)),
                Err(e) => {
                    let _ = browser_client.close_tab(&target_id).await;
                    Err(format!("Failed to register tab in registry: {e}"))
                }
            }
        }
    };
    if let (Err(_), Some(context)) = (&created, context) {
        browser_context::discard(browser_client.client(), &session.tabs, &context).await;
    }
    created.map_err(CallToolError::from_message)
}

/// A blank tab. It navigates only once its listeners are enabled: created
/// straight on a URL, the page's first requests (and their network events)
/// were already gone. In `context` unless `None`, and with `background`
/// behind the one shown (`Target.createTarget`'s parameters, which the
/// lifecycle crate's `new_tab` does not send), attached as `new_tab`
/// attaches one.
async fn blank_tab(
    browser_client: &cdp_browser_lite::BrowserClient,
    background: bool,
    context: Option<&str>,
) -> cdp_browser_lite::CdpResult<cdp_browser_lite::Tab> {
    let mut params = serde_json::json!({"url": BLANK});
    match (background, context) {
        (false, None) => return browser_client.new_tab(BLANK).await,
        (true, _) => params["background"] = serde_json::json!(true),
        (false, Some(_)) => {}
    }
    if let Some(context) = context {
        params["browserContextId"] = serde_json::json!(context);
    }
    let created = browser_client
        .client()
        .send_raw_command("Target.createTarget", params)
        .await?;
    let target = created.result.as_ref().and_then(|r| r["targetId"].as_str());
    let missing = || {
        let message = "Target.createTarget returned no `targetId`".to_string();
        cdp_browser_lite::CdpError::InternalError(message)
    };
    browser_client.attach(target.ok_or_else(missing)?).await
}

/// Navigates a registered blank tab to `url`, through the registered
/// session: the target-discovery listener may have registered this page
/// first, with its own session, and still be enabling its domains (the
/// navigation enables Network on it first, so the page's first requests
/// are recorded). Waits for `load` like `navigate`, and fails as it does,
/// naming the tab that stays open.
async fn open_url(
    session: &crate::handler::BrowserSession,
    tab_id: &str,
    url: &str,
    local: bool,
) -> Result<NavigationOutcome, CallToolError> {
    let registered = session.target(Some(tab_id.to_string())).await?;
    let network = session.network_state(Some(tab_id.to_string()))?;
    let load = Box::pin(load_and_wait(&registered, &network, url));
    let opened = unless_stopped(&registered, ("open_tab", local), load).await;
    let opened = opened.map_err(|e| {
        CallToolError::from_message(open_tab_navigation_failed(&e.to_string(), tab_id))
    })?;
    drop_creation_page(&registered, tab_id).await;
    Ok(opened)
}

/// Drops the blank page the tab was created with from its history (#112:
/// 'back' went to about:blank), so the URL is its first entry, as on
/// Firefox. `Page.resetNavigationHistory` keeps only the current entry, so
/// it runs only on a history of exactly `[about:blank, url]`: entries the
/// page pushed while loading (#116: `pushState`) are kept, and 'back' never
/// reaches the blank page anyway (`navigate::is_creation_page`). Best
/// effort: Chrome refuses while the tab is not selected or a navigation is
/// pending, and the tab is usable either way.
async fn drop_creation_page(
    tab: &crate::handler::cdp_domains::cdp_target::CdpTarget,
    tab_id: &str,
) {
    let history = tab
        .send_raw_command("Page.getNavigationHistory", serde_json::json!({}))
        .await;
    let history = history
        .ok()
        .and_then(|reply| reply.result)
        .unwrap_or_default();
    let entries = history["entries"].as_array().map_or(0, Vec::len);
    let blank_then_url = entries == 2
        && history["currentIndex"] == 1
        && crate::handler::cdp_domains::page::navigate::is_creation_page(&history, 0);
    if !blank_then_url {
        return;
    }
    let method = "Page.resetNavigationHistory";
    if tab
        .send_raw_command(method, serde_json::json!({}))
        .await
        .is_err()
    {
        tracing::debug!(
            method,
            tab_id,
            "open_tab kept the blank page in the history"
        );
    }
}

/// How long `open_tab` waits for the pages open before the session
/// tracked the browser to be registered, to find its start tab.
const DISCOVERY_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// Whether a navigation history is a page that never left the blank page
/// it opened on: one entry, about:blank.
fn is_blank_history(history: &serde_json::Value) -> bool {
    history["entries"]
        .as_array()
        .is_some_and(|entries| entries.len() == 1 && entries[0]["url"] == BLANK)
}

/// The instance's start tab, which `open_tab` takes, labelled `label`,
/// instead of opening a tab beside it (#180: a fresh instance kept its
/// empty about:blank tab open next to the one the agent opened): the only
/// tab, open before the session tracked the browser (no action opened it),
/// without a label, with the browser's own cookies and still blank. Taken once (#187): an `open_tab`
/// without a label or a URL leaves it looking untouched, and the next one
/// must open a tab of its own. Never after a new connection to a browser
/// that lived on (#190, see [`TabRegistry::start_tab_taken`]).
/// `(tab id, target id)`.
///
/// [`TabRegistry::start_tab_taken`]: super::tab_registry::TabRegistry::start_tab_taken
async fn start_tab(
    session: &crate::handler::BrowserSession,
    label: Option<&str>,
) -> Option<(String, String)> {
    super::tab_lifecycle::registrations_done(&session.tabs, DISCOVERY_WAIT).await;
    let (tab_id, target_id) = {
        let registry = crate::util::sync::read(&session.tabs);
        let mut tabs = registry.tabs.iter();
        let (id, entry) = tabs.next()?;
        let target_id = entry.tab.target_id();
        let start = tabs.next().is_none()
            && entry.label.is_none()
            && entry.context.is_none()
            && registry.was_open(target_id)
            && !registry.start_tab_taken;
        start.then(|| (id.clone(), target_id.to_string()))?
    };
    let target = session.target(Some(tab_id.clone())).await.ok()?;
    let history = target
        .send_raw_command("Page.getNavigationHistory", serde_json::json!({}))
        .await
        .ok()?
        .result?;
    if !is_blank_history(&history) {
        return None;
    }
    let mut registry = crate::util::sync::write(&session.tabs);
    registry.check_new(label).ok()?;
    // Checked again: another open_tab may have taken it meanwhile.
    if registry.start_tab_taken {
        return None;
    }
    let entry = registry.tabs.get_mut(&tab_id)?;
    entry.label = label.map(str::to_string);
    registry.start_tab_taken = true;
    Some((tab_id, target_id))
}

/// Connects the session, then takes the instance's untouched start tab
/// ([`start_tab`]) or creates a tab; with `background`, while a tab is
/// active, creates one behind it, never taking the start tab (the one
/// shown), nor for an isolated tab (it has the instance's cookies). Answers
/// whether the tab was opened in the background. The session connection
/// starts target discovery (popups, tabs the page or the user closes, the
/// browser's first page): without it a session whose first call is
/// open_tab would never track them. It connects to a page: with none left
/// (the last tab was closed), the tab is created first (ISSUE-101).
async fn connect_and_create(
    session: &crate::handler::BrowserSession,
    label: Option<String>,
    url: &str,
    opening: Opening,
) -> Result<((String, String), bool), CallToolError> {
    // Asked only before the session connects: one round trip, not one per tab.
    let connected = session.client.lock().await.is_some();
    if !connected && session.page_count().await == Some(0) {
        let shown = Opening {
            background: false,
            ..opening
        };
        let (tab_id, target_id) = create_tab(session, label, url, shown).await?;
        // As text: the error type is not `Send` across the await.
        let connecting = session
            .get_or_connect()
            .await
            .map(drop)
            .map_err(|e| e.to_string());
        // The connection lists the tab just created as open before it: it
        // is not the instance's start tab (#190).
        crate::util::sync::write(&session.tabs).start_tab_taken = true;
        return match connecting {
            Ok(()) => Ok(((tab_id, target_id), false)),
            Err(e) => Err(CallToolError::from_message(format!(
                "{e} (the new tab {tab_id} stays open)"
            ))),
        };
    }
    drop(session.get_or_connect().await?);
    // With no tab active (all closed), the new one is the active tab
    // anyway: the registry activates its first entry.
    let behind = opening.background && {
        super::tab_lifecycle::registrations_done(&session.tabs, DISCOVERY_WAIT).await;
        crate::util::sync::read(&session.tabs)
            .active_tab_id
            .is_some()
    };
    if !behind
        && !opening.isolated
        && let Some(start) = start_tab(session, label.as_deref()).await
    {
        return Ok((start, false));
    }
    let opening = Opening {
        background: behind,
        ..opening
    };
    Ok((create_tab(session, label, url, opening).await?, behind))
}

/// What the tab `tab_id`, new and blank, shows once `url` is loaded in it,
/// with [`open_url`] unless it is [`BLANK`], or why it is not, as text: the
/// error type is not `Send`. The tab is followed as it loads and from then on,
/// also when its page failed to load: it stays open.
async fn opened(
    session: &crate::handler::BrowserSession,
    tab_id: &str,
    url: &str,
    local: bool,
) -> Result<NavigationOutcome, String> {
    let load = async {
        match deferred_navigation(url) {
            Some(url) => open_url(session, tab_id, url, local)
                .await
                .map_err(|e| e.to_string()),
            None => Ok(NavigationOutcome::at(BLANK)),
        }
    };
    session.followed(Some(tab_id)).opening(load).await
}

impl OpenTabTool {
    pub async fn handle(
        params: CallToolRequestParams,
        handler: &McpHandler,
    ) -> Result<CallToolResult, CallToolError> {
        let args: OpenTabTool = crate::handler::parse_args(params)?;
        let session = handler.session(args.instance_id.clone()).await?;

        // Refused before anything starts a browser.
        let url = args.url.clone().unwrap_or_else(|| BLANK.to_string());
        crate::handler::navigation::checked_url(&url).map_err(CallToolError::from_message)?;
        if handler.flags.local && !crate::handler::is_local_address(&url) {
            return Err(CallToolError::from_message(format!(
                "Navigation to '{}' is blocked by local-only restrictions.",
                url
            )));
        }

        session.check_browser().await?;
        {
            let mut manager = session.chrome_manager.lock().await;
            manager.ensure_instance().await.map_err(|e| {
                CallToolError::from_message(format!(
                    "Failed to ensure Chrome instance: {}",
                    super::launch::describe_launch_failure(&e.to_string())
                ))
            })?;
        }
        let opening = Opening {
            background: args.background == Some(true),
            isolated: args.isolated == Some(true),
        };
        let ((tab_id, target_id), behind) =
            connect_and_create(&session, args.label.clone(), &url, opening).await?;
        browser_context::set_up_downloads(&session, &tab_id).await;
        // The browser shows the new tab: it becomes the tab the tools act on.
        if !behind {
            super::tab_lifecycle::make_active(&session.tabs, &tab_id)
                .await
                .map_err(CallToolError::from_message)?;
        }
        let opened = opened(&session, &tab_id, &url, handler.flags.local)
            .await
            .map_err(CallToolError::from_message)?;
        let active = crate::util::sync::read(&session.tabs)
            .active_tab_id
            .as_deref()
            == Some(&tab_id);
        Ok(CallToolResult::text_content(vec![
            args.reply((&tab_id, &target_id), &opened, active)
                .to_string()
                .into(),
        ]))
    }
}

impl OpenTabTool {
    /// The reply, both browsers: the tab's ids (`(tab id, target id)`), the
    /// URL it `opened` on, with what `navigate` would note of that page
    /// (#437), its label, and with `background` whether it is the active
    /// tab (it is when no tab was active to stay so).
    pub(crate) fn reply(
        &self,
        tab: (&str, &str),
        opened: &NavigationOutcome,
        active: bool,
    ) -> serde_json::Value {
        let mut reply = serde_json::json!({
            "tab_id": tab.0,
            "target_id": tab.1,
            "url": opened.url,
            "label": self.label,
        });
        if !opened.notes.is_empty() {
            reply["notes"] = serde_json::json!(opened.notes);
        }
        if self.background == Some(true) {
            reply["active"] = serde_json::json!(active);
        }
        if self.isolated == Some(true) {
            reply["isolated"] = serde_json::json!(true);
        }
        reply
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TAB-OPEN1: `open_tab` with a URL creates a blank tab and navigates it
    /// after its listeners are enabled, so the first requests are captured.
    #[test]
    fn open_tab_navigates_only_after_creating_a_blank_tab() {
        // Given a URL and the default blank page
        // When the deferred navigation is computed
        // Then only the real URL is navigated to
        assert_eq!(
            deferred_navigation("http://127.0.0.1/"),
            Some("http://127.0.0.1/")
        );
        assert_eq!(deferred_navigation(BLANK), None);
    }

    /// #180: open_tab takes a fresh instance's start tab (the only tab,
    /// open before the session tracked the browser, still blank), with
    /// the label asked for, instead of opening a second tab beside it.
    #[tokio::test]
    async fn open_tab_takes_the_untouched_start_tab() {
        use crate::handler::cdp_domains::tests::spawn_recording_mock;
        // Given an instance whose only tab is its blank start page
        let mock = spawn_recording_mock().await;
        mock.respond_with("Page.getNavigationHistory", |_| {
            serde_json::json!({"currentIndex": 0, "entries": [{"id": 1, "url": "about:blank"}]})
        });
        let (_handler, session, _browser, tab_id) = loading_tab(mock).await;
        crate::util::sync::write(&session.tabs).set_preexisting(vec!["T-page-1".into()], vec![]);
        // When open_tab looks for a tab to use
        let start = start_tab(&session, Some("main")).await;
        // Then it is the start tab, now labelled
        assert_eq!(start, Some((tab_id.clone(), "T-page-1".to_string())));
        let registry = crate::util::sync::read(&session.tabs);
        assert_eq!(registry.tabs[&tab_id].label.as_deref(), Some("main"));
    }

    /// #187: the start tab is taken once. An open_tab without a label or a
    /// URL leaves it as it was (blank, no label): the next open_tab opens
    /// a tab of its own instead of taking it again.
    #[tokio::test]
    async fn open_tab_takes_the_start_tab_only_once() {
        use crate::handler::cdp_domains::tests::spawn_recording_mock;
        // Given an instance whose only tab is its blank start page
        let mock = spawn_recording_mock().await;
        mock.respond_with("Page.getNavigationHistory", |_| {
            serde_json::json!({"currentIndex": 0, "entries": [{"id": 1, "url": "about:blank"}]})
        });
        let (_handler, session, _browser, tab_id) = loading_tab(mock).await;
        crate::util::sync::write(&session.tabs).set_preexisting(vec!["T-page-1".into()], vec![]);
        // When open_tab takes it without a label, and looks again
        let first = start_tab(&session, None).await;
        let second = start_tab(&session, None).await;
        // Then only the first call got it
        assert_eq!(first, Some((tab_id, "T-page-1".to_string())));
        assert_eq!(second, None);
    }

    /// #384: a blank tab found open in a context of someone else's (an
    /// incognito window) is not the start tab: its cookies are not the
    /// browser's own.
    #[tokio::test]
    async fn open_tab_takes_no_isolated_start_tab() {
        use crate::handler::cdp_domains::tests::spawn_recording_mock;
        // Given an instance whose only tab is blank, in another context
        let mock = spawn_recording_mock().await;
        mock.respond_with("Page.getNavigationHistory", |_| {
            serde_json::json!({"currentIndex": 0, "entries": [{"id": 1, "url": "about:blank"}]})
        });
        let (_handler, session, _browser, tab_id) = loading_tab(mock).await;
        {
            let mut registry = crate::util::sync::write(&session.tabs);
            registry.set_preexisting(vec!["T-page-1".into()], vec![]);
            registry.tabs.get_mut(&tab_id).unwrap().context = Some("incognito".into());
        }
        // When open_tab looks for a tab to use, Then there is none
        assert_eq!(start_tab(&session, None).await, None);
    }

    /// #180: a tab an action opened, or a start tab that left its blank
    /// page, is never taken: open_tab opens a tab of its own.
    #[tokio::test]
    async fn open_tab_leaves_tabs_in_use_alone() {
        use crate::handler::cdp_domains::tests::spawn_recording_mock;
        // Given a tab that was not open before the session tracked the browser
        let mock = spawn_recording_mock().await;
        mock.respond_with("Page.getNavigationHistory", |_| {
            serde_json::json!({"currentIndex": 0, "entries": [{"id": 1, "url": "about:blank"}]})
        });
        let (_handler, session, _browser, _tab_id) = loading_tab(mock).await;
        crate::util::sync::write(&session.tabs).set_preexisting(Vec::new(), Vec::new());
        // When open_tab looks for a tab to use, Then there is none
        assert_eq!(start_tab(&session, None).await, None);
        // And a start tab whose history went on is not blank
        let went_on = serde_json::json!({"currentIndex": 1, "entries": [{"url": "about:blank"}, {"url": "http://127.0.0.1:8/"}]});
        assert!(!is_blank_history(&went_on));
        let elsewhere =
            serde_json::json!({"currentIndex": 0, "entries": [{"url": "http://127.0.0.1:8/"}]});
        assert!(!is_blank_history(&elsewhere));
        let blank = serde_json::json!({"currentIndex": 0, "entries": [{"url": "about:blank"}]});
        assert!(is_blank_history(&blank));
    }

    /// What [`loading_tab`] keeps alive: the handler, the session, the
    /// browser connection and the tab id.
    type LoadingTab = (
        crate::handler::McpHandler,
        std::sync::Arc<crate::handler::BrowserSession>,
        cdp_browser_lite::BrowserClient,
        String,
    );

    /// A blank tab open_tab created, on a mock Chrome whose navigation to
    /// http://127.0.0.1:8/page commits and loads.
    async fn loading_tab(
        mock: &'static cdp_browser_lite::test_support::mock_devtools::MockDevTools,
    ) -> LoadingTab {
        use crate::handler::cdp_domains::tests::landed;
        tab_told(mock, landed("L1", "http://127.0.0.1:8/page")).await
    }

    /// [`loading_tab`], whose navigation tells `events`.
    async fn tab_told(
        mock: &'static cdp_browser_lite::test_support::mock_devtools::MockDevTools,
        events: Vec<(&'static str, serde_json::Value)>,
    ) -> LoadingTab {
        use crate::handler::cdp_domains::tests::{fire_events_after, mock_handler};
        mock.respond_with(
            "Page.navigate",
            |_| serde_json::json!({"frameId": "F1", "loaderId": "L1"}),
        );
        fire_events_after(mock, "Page.navigate", events);
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let browser = cdp_browser_lite::BrowserClient::connect(
            &format!("127.0.0.1:{}", mock.http_port),
            std::time::Duration::from_secs(5),
        )
        .await
        .unwrap();
        let tab = browser.attach("T-page-1").await.unwrap();
        let info = super::super::tab_registry::NewTab::new(None, BLANK);
        let tab_id = crate::util::sync::write(&session.tabs)
            .register_tab(tab, info, false)
            .unwrap();
        (handler, session, browser, tab_id)
    }

    /// TAB-OPEN2 (#112): the URL open_tab loads is the tab's first history
    /// entry: the blank page the tab was created with is dropped
    /// (`Page.resetNavigationHistory` once the URL loaded, the history
    /// being `[about:blank, url]`), so history 'back' from it fails without
    /// moving, as on Firefox.
    #[tokio::test]
    async fn open_tab_url_is_the_first_history_entry() {
        use crate::handler::cdp_domains::tests::{committed_url, spawn_recording_mock};
        // Given a tab open_tab created, whose navigation loads
        let mock = spawn_recording_mock().await;
        committed_url(mock, "http://127.0.0.1:8/page");
        let (_handler, session, _browser, tab_id) = loading_tab(mock).await;
        // When it navigates the tab to the URL
        let url = open_url(&session, &tab_id, "http://127.0.0.1:8/page", false).await;
        // Then the history before the URL was dropped, after it loaded
        assert_eq!(url.unwrap().url, "http://127.0.0.1:8/page");
        let names: Vec<String> = mock.commands().into_iter().map(|c| c.method).collect();
        let navigated = names.iter().position(|m| m == "Page.navigate");
        let reset = names
            .iter()
            .position(|m| m == "Page.resetNavigationHistory");
        assert!(navigated.is_some() && reset > navigated, "{names:?}");
    }

    /// TAB-OPEN3 (#116): a page that adds history entries while it loads
    /// (`pushState`, as SPA routers do) keeps them: the history is left as
    /// it is (the reset would keep only the last entry), and 'back' never
    /// reaches the blank page (NAV-09).
    #[tokio::test]
    async fn open_tab_keeps_the_entries_the_page_pushes() {
        use crate::handler::cdp_domains::tests::{landed, spawn_recording_mock};
        // Given a tab whose page pushed an entry while it loaded
        let mock = spawn_recording_mock().await;
        let pushed = serde_json::json!({"frameId": "F1", "url": "http://127.0.0.1:8/page?step=2"});
        let mut events = landed("L1", "http://127.0.0.1:8/page");
        events.insert(1, ("Page.navigatedWithinDocument", pushed));
        mock.respond_with("Page.getNavigationHistory", |_| {
            let urls = [
                "about:blank",
                "http://127.0.0.1:8/page",
                "http://127.0.0.1:8/page?step=2",
            ];
            let entries: Vec<_> = (1..)
                .zip(urls)
                .map(|(id, url)| serde_json::json!({"id": id, "url": url}))
                .collect();
            serde_json::json!({"currentIndex": 2, "entries": entries})
        });
        let (_handler, session, _browser, tab_id) = tab_told(mock, events).await;
        // When open_tab navigates the tab to the URL
        let url = open_url(&session, &tab_id, "http://127.0.0.1:8/page", false).await;
        // Then the history is not reset
        assert_eq!(url.unwrap().url, "http://127.0.0.1:8/page?step=2");
        assert!(
            mock.commands_named("Page.resetNavigationHistory")
                .is_empty()
        );
    }

    /// #340: a tab opened in the background is created behind the one
    /// shown (`Target.createTarget` with `background`), and neither made
    /// the active tab nor brought to the front.
    #[tokio::test]
    async fn background_tabs_are_created_behind_the_shown_one() {
        use crate::handler::cdp_domains::tests::spawn_recording_mock;
        // Given a session whose tab is active
        let mock = spawn_recording_mock().await;
        let (_handler, session, browser, front) = loading_tab(mock).await;
        // When a tab is created in the background
        let tab = blank_tab(&browser, true, None).await.unwrap();
        // Then Chrome is asked for it in the background, attached, and the
        // tab active before stays so, in front
        let created = mock.commands_named("Target.createTarget");
        assert_eq!(
            created.last().unwrap().params,
            serde_json::json!({"url": "about:blank", "background": true})
        );
        let attached = mock.commands_named("Target.attachToTarget");
        assert_eq!(attached.last().unwrap().params["targetId"], tab.target_id());
        assert!(mock.commands_named("Target.activateTarget").is_empty());
        let registry = crate::util::sync::read(&session.tabs);
        assert_eq!(registry.active_tab_id.as_deref(), Some(front.as_str()));
    }

    /// #340: the reply says whether a tab asked for in the background is
    /// the active one (it is when no tab was active); without
    /// `background` it is as before.
    #[test]
    fn the_reply_of_a_background_tab_says_whether_it_is_active() {
        let args = |background: Option<bool>| OpenTabTool {
            instance_id: None,
            url: None,
            label: None,
            background,
            isolated: None,
        };
        let blank = NavigationOutcome::at(BLANK);
        let reply = |background, active| args(background).reply(("tab-2", "T2"), &blank, active);
        assert_eq!(reply(Some(true), false)["active"], false);
        assert_eq!(reply(Some(true), true)["active"], true);
        assert!(reply(None, true).get("active").is_none());
        assert_eq!(
            reply(Some(false), true),
            serde_json::json!({"tab_id": "tab-2", "target_id": "T2", "url": "about:blank", "label": null})
        );
    }

    /// #437: `open_tab` says of the page what `navigate` notes, here that the
    /// server answered an error (one that had not loaded after 30 s, too).
    #[tokio::test]
    async fn open_tab_notes_what_navigate_does() {
        use crate::handler::cdp_domains::tests::{committed_url, spawn_recording_mock};
        // Given a tab whose page tells that the server answered a 404
        let url = "http://127.0.0.1:8/page";
        let mock = spawn_recording_mock().await;
        committed_url(mock, url);
        let (_handler, session, _browser, tab_id) = loading_tab(mock).await;
        mock.respond_with("Runtime.evaluate", move |_| {
            serde_json::json!({"result": {"result": {"type": "object", "value": [url, 404]}}})
        });
        // When open_tab opens it
        let opened = open_url(&session, &tab_id, url, false).await.unwrap();
        // Then the reply notes it
        let args: OpenTabTool = serde_json::from_value(serde_json::json!({})).unwrap();
        let reply = args.reply((&tab_id, "T-page-1"), &opened, true);
        let notes = serde_json::json!(["the server answered HTTP 404"]);
        assert_eq!(reply["notes"], notes, "{reply}");
        assert_eq!(reply["url"], url);
    }

    /// #429: a page that opens a dialog as it loads fails `open_tab` at once,
    /// naming the dialog and the tab that stays open: it waited 30 s for the
    /// load, then answered as if the page had opened.
    #[tokio::test]
    async fn a_dialog_as_the_page_loads_fails_open_tab_at_once() {
        use crate::handler::cdp_domains::tests::{landed, spawn_recording_mock};
        // Given a tab whose page alerts before its `load`
        let url = "http://127.0.0.1:8/page";
        let mock = spawn_recording_mock().await;
        let alert = serde_json::json!({"url": url, "message": "hello", "type": "alert"});
        let events = vec![
            landed("L1", url).remove(0),
            ("Page.javascriptDialogOpening", alert),
        ];
        let (_handler, session, _browser, tab_id) = tab_told(mock, events).await;
        // When open_tab opens it
        let opening = open_url(&session, &tab_id, url, false);
        let wait = std::time::Duration::from_secs(5);
        let opened = tokio::time::timeout(wait, opening).await.unwrap();
        // Then it fails, naming both
        let error = opened.unwrap_err().to_string();
        assert!(
            error.contains("alert dialog (\"hello\") while running open_tab"),
            "{error}"
        );
        let tab = format!("to close it. The tab stays open as {tab_id} (close it with close_tab).");
        assert!(error.ends_with(&tab), "{error}");
    }

    /// NAV-04: open_tab to an unreachable host fails and names the tab.
    #[tokio::test]
    async fn open_tab_with_bad_url_fails_naming_the_tab() {
        use crate::handler::cdp_domains::tests::{mock_handler, spawn_recording_mock};
        // Given a tab open_tab created, on a Chrome that cannot resolve the host
        let mock = spawn_recording_mock().await;
        mock.respond_with("Page.navigate", |_| {
            serde_json::json!({"frameId": "F", "loaderId": "L", "errorText": "net::ERR_NAME_NOT_RESOLVED"})
        });
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let browser = cdp_browser_lite::BrowserClient::connect(
            &format!("127.0.0.1:{}", mock.http_port),
            std::time::Duration::from_secs(5),
        )
        .await
        .unwrap();
        let tab = browser.attach("T-page-1").await.unwrap();
        let info = super::super::tab_registry::NewTab::new(None, BLANK);
        let tab_id = crate::util::sync::write(&session.tabs)
            .register_tab(tab, info, false)
            .unwrap();
        // When it navigates the tab to the URL
        let error = open_url(&session, &tab_id, "http://nonexistent-host.invalid/", false)
            .await
            .unwrap_err()
            .to_string();
        // Then the network error is reported with the tab that stays open
        assert_eq!(
            error,
            format!(
                "Navigation failed: net::ERR_NAME_NOT_RESOLVED (http://nonexistent-host.invalid/). The tab stays open as {tab_id} (close it with close_tab)."
            )
        );
    }
}
