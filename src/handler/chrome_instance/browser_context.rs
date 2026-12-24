//! The browser contexts of isolated tabs (`open_tab` with `isolated`,
//! #384): as an incognito window each, with cookies, storage, cache and
//! service workers of its own, which the pages the tab opens share.

use super::tab_registry::{TabEntry, TabRegistry};
use crate::handler::BrowserSession;
use crate::util::json::str_field;
use crate::util::sync::{read, write};
use cdp_browser_lite::{BrowserClient, CdpClient};
use rust_mcp_sdk::schema::CallToolError;
use serde_json::json;
use std::sync::RwLock;

/// How long a closed tab, or a session about to end, waits for Chrome to
/// discard what they had.
const DISCARD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// The id of the browser's own context, every other tab's; `None` when
/// Chrome does not say it (an older one).
pub(crate) async fn own(browser: &BrowserClient) -> Option<String> {
    let asked = browser
        .client()
        .send_raw_command("Target.getBrowserContexts", json!({}));
    let reply = asked.await.ok()?.result?;
    str_field(&reply, "defaultBrowserContextId").map(str::to_string)
}

/// Creates one, for the tab `open_tab` is about to open in it. Chrome
/// discards it at the latest with the connection that created it
/// (`disposeOnDetach`), so a server that dies leaves none in a browser it
/// attached to.
pub(crate) async fn create(
    session: &BrowserSession,
    browser: &BrowserClient,
) -> Result<String, CallToolError> {
    let created = browser.client().send_raw_command(
        "Target.createBrowserContext",
        json!({"disposeOnDetach": true}),
    );
    let failed = |why: String| {
        CallToolError::from_message(format!("Chrome could not isolate the tab: {why}"))
    };
    let reply = created.await.map_err(|e| failed(e.to_string()))?.result;
    let context = reply
        .as_ref()
        .and_then(|reply| str_field(reply, "browserContextId"))
        .ok_or_else(|| failed("it named no browser context".into()))?;
    write(&session.tabs).contexts.add(context);
    Ok(context.to_string())
}

/// Has Chrome discard `context`, created here, with its cookies, storage
/// and cache; its pages, if any is left, close. Once, and best effort.
pub(crate) async fn discard(client: &CdpClient, tabs: &RwLock<TabRegistry>, context: &str) {
    if !write(tabs).contexts.forget(context) {
        return;
    }
    let discarded = client.send_raw_command(
        "Target.disposeBrowserContext",
        json!({"browserContextId": context}),
    );
    let discarded = tokio::time::timeout(DISCARD_TIMEOUT, discarded).await;
    if !matches!(discarded, Ok(Ok(_))) {
        tracing::debug!("Chrome kept the context of a closed tab");
    }
}

/// Has Chrome discard every context created here, as the server leaves a
/// browser it attached to (`stop_browser`, `close_instance`): that one goes
/// on, and Chrome sees the connection closed only as the server ends. One
/// it launched goes with its contexts.
pub(crate) async fn discard_all(session: &BrowserSession) {
    let created = read(&session.tabs).contexts.created();
    if created.is_empty() || !session.chrome_manager.lock().await.is_attached().await {
        return;
    }
    let discarded = async {
        // `.ok()` first: the error type is not `Send` across the next await.
        let Some(browser) = session.browser_client().await.ok() else {
            return;
        };
        for context in created {
            discard(browser.client(), &session.tabs, &context).await;
        }
    };
    let _ = tokio::time::timeout(DISCARD_TIMEOUT, discarded).await;
}

/// Discards the context of `closed`, a tab just forgotten, when no page is
/// left in it: no tab, nor a page that is none yet (a popup being
/// registered) or never will be (past the tab limit).
pub(crate) async fn tab_closed(tabs: &RwLock<TabRegistry>, closed: &TabEntry) {
    let Some(context) = read(tabs).left_empty(closed) else {
        return;
    };
    let client = closed.tab.client();
    if !holds_pages(client, &context, closed.tab.target_id()).await {
        discard(client, tabs, &context).await;
    }
}

/// Whether Chrome has a page in `context` other than `closed`; also when it
/// does not say: discarding the context would close the page.
async fn holds_pages(client: &CdpClient, context: &str, closed: &str) -> bool {
    let listed = client.send_raw_command("Target.getTargets", json!({}));
    let listed = tokio::time::timeout(DISCARD_TIMEOUT, listed).await;
    let targets = listed.ok().and_then(|reply| reply.ok()?.result);
    let targets = targets.as_ref().and_then(|t| t["targetInfos"].as_array());
    targets.is_none_or(|targets| {
        targets.iter().any(|target| {
            target["type"] == "page"
                && target["browserContextId"] == context
                && target["targetId"] != closed
        })
    })
}

/// Has Chrome save and report the downloads of tab `tab_id`, if it is
/// isolated, as its instance's: once the session is connected, which is
/// when it knows where they go.
pub(crate) async fn set_up_downloads(session: &BrowserSession, tab_id: &str) {
    let context = read(&session.tabs)
        .tabs
        .get(tab_id)
        .and_then(|tab| tab.context.clone());
    let Some(context) = context else {
        return;
    };
    // `.ok()` first: the error type is not `Send` across the next await.
    let browser = session.browser_client().await.ok();
    if let Some(browser) = browser {
        super::downloads::set_up_context(&browser, &session.downloads, &context).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::McpHandler;
    use crate::handler::cdp_domains::tests::{
        call, fire_events_after, reply_text, spawn_recording_mock,
    };
    use crate::handler::chrome_instance::MockChromeManager;
    use crate::handler::chrome_instance::close_instance::CloseInstanceTool;
    use crate::handler::chrome_instance::close_tab::CloseTabTool;
    use crate::handler::chrome_instance::list_tabs::ListTabsTool;
    use crate::handler::chrome_instance::open_tab::OpenTabTool;
    use crate::handler::chrome_instance::stop_chrome::StopChromeTool;
    use crate::handler::downloads::DownloadState;
    use cdp_browser_lite::test_support::mock_devtools::MockDevTools;
    use serde_json::Value;
    use std::sync::Arc;
    use tokio::sync::Mutex;

    /// A mock Chrome showing its start page, whose next browser context is
    /// C1.
    async fn chrome() -> &'static MockDevTools {
        let mock = spawn_recording_mock().await;
        let page = json!({"targetId": "T-page-1", "type": "page", "url": "about:blank", "browserContextId": "own"});
        // The mock's other page is closed: nothing waits for it.
        let announced = vec![
            ("Target.targetCreated", json!({"targetInfo": page})),
            ("Target.targetDestroyed", json!({"targetId": "T-devtools"})),
        ];
        fire_events_after(mock, "Target.setDiscoverTargets", announced);
        mock.respond_with(
            "Target.createBrowserContext",
            |_| json!({"browserContextId": "C1"}),
        );
        mock.respond_with(
            "Target.getBrowserContexts",
            |_| json!({"browserContextIds": [], "defaultBrowserContextId": "own"}),
        );
        mock
    }

    /// A handler whose default instance is `mock`, tabs included, launched
    /// by the server, and the directory it saves downloads in.
    fn handler(mock: &MockDevTools) -> (McpHandler, tempfile::TempDir) {
        handler_on(mock, false)
    }

    /// [`handler`], on a browser it attached to when `attached`.
    fn handler_on(mock: &MockDevTools, attached: bool) -> (McpHandler, tempfile::TempDir) {
        let mut handler = McpHandler::new_test();
        let mut manager = MockChromeManager::new(mock.http_port).with_browser_client();
        manager.set_attached(attached);
        let downloads = tempfile::tempdir().unwrap();
        let state = DownloadState::with_root(Some(downloads.path().into()));
        let session = Arc::get_mut(&mut handler.default_session).unwrap();
        session.chrome_manager = Arc::new(Mutex::new(manager));
        session.downloads = Arc::new(Mutex::new(state));
        (handler, downloads)
    }

    /// The JSON `open_tab` with `args` answers.
    async fn open(handler: &McpHandler, args: Value) -> Result<Value, CallToolError> {
        let reply = OpenTabTool::handle(call("open_tab", args), handler).await?;
        Ok(serde_json::from_str(&reply_text(&reply)).unwrap())
    }

    async fn close(handler: &McpHandler, tab: &Value) {
        let args = json!({"tab_id": tab});
        CloseTabTool::handle(call("close_tab", args), handler)
            .await
            .unwrap();
    }

    /// The contexts Chrome was told to discard.
    fn discarded(mock: &MockDevTools) -> Vec<Value> {
        let sent = mock.commands_named("Target.disposeBrowserContext");
        sent.into_iter().map(|c| c.params).collect()
    }

    /// #384 (Chrome): an isolated tab is created in a browser context of
    /// its own, whose downloads are saved as the instance's, is the one
    /// `list_tabs` marks, and takes the context with it.
    #[tokio::test]
    async fn an_isolated_tab_has_a_context_of_its_own() {
        // Given an instance with a tab
        let mock = chrome().await;
        let (handler, _downloads) = handler(mock);
        let normal = open(&handler, json!({"label": "normal"})).await.unwrap();
        // When one is opened isolated
        let isolated = open(&handler, json!({"isolated": true})).await.unwrap();
        // Then Chrome created it in a context of its own, discarded at the
        // latest with the connection
        let created = mock.commands_named("Target.createBrowserContext");
        assert_eq!(created.len(), 1);
        assert_eq!(created[0].params, json!({"disposeOnDetach": true}));
        let targets = mock.commands_named("Target.createTarget");
        assert_eq!(
            targets.last().unwrap().params,
            json!({"url": "about:blank", "browserContextId": "C1"})
        );
        // And told to save its downloads where the instance's go
        let downloads = mock.commands_named("Browser.setDownloadBehavior");
        let (first, last) = (&downloads[0].params, &downloads.last().unwrap().params);
        assert_eq!(last["browserContextId"], "C1");
        assert!(first.get("browserContextId").is_none());
        assert_eq!(first["downloadPath"], last["downloadPath"]);
        // And it alone is marked
        assert_eq!(isolated["isolated"], true);
        assert!(normal.get("isolated").is_none());
        let listed = ListTabsTool::handle(call("list_tabs", json!({})), &handler).await;
        let listed: Value = serde_json::from_str(&reply_text(&listed.unwrap())).unwrap();
        for tab in listed["tabs"].as_array().unwrap() {
            let marked = tab.get("isolated").is_some();
            assert_eq!(marked, tab["tab_id"] == isolated["tab_id"], "{tab}");
        }
        // When the normal tab closes, Then the context stays
        close(&handler, &normal["tab_id"]).await;
        assert!(discarded(mock).is_empty());
        // When the isolated one does, Then it goes
        close(&handler, &isolated["tab_id"]).await;
        assert_eq!(discarded(mock), [json!({"browserContextId": "C1"})]);
    }

    /// #384 (Chrome): a context with a page left in it is kept, also when
    /// that page is no tab (a popup past the tab limit), or when Chrome does
    /// not say which pages are left.
    #[tokio::test]
    async fn a_context_with_a_page_left_is_kept() {
        let popup = json!({"targetId": "T-popup", "type": "page", "url": "http://a/", "title": "", "attached": false, "browserContextId": "C1"});
        let refusal = json!({"error": {"code": -32000, "message": "no"}});
        for left in [json!({"targetInfos": [popup]}), refusal] {
            // Given an isolated tab whose page opened another
            let mock = chrome().await;
            let (handler, _downloads) = handler(mock);
            let isolated = open(&handler, json!({"isolated": true})).await.unwrap();
            mock.respond_with("Target.getTargets", move |_| left.clone());
            // When the tab closes, Then the context is not discarded
            close(&handler, &isolated["tab_id"]).await;
            assert!(discarded(mock).is_empty());
        }
    }

    /// #384 (Chrome): a browser the server attached to goes on without what
    /// isolated tabs had, whichever tool leaves it: Chrome sees the
    /// connection closed only once the server ends. One it launched goes
    /// with them.
    #[tokio::test]
    async fn a_browser_left_running_keeps_no_context() {
        for (tool, attached) in [
            ("stop_browser", true),
            ("close_instance", true),
            ("stop_browser", false),
        ] {
            // Given an isolated tab
            let mock = chrome().await;
            let (handler, _downloads) = handler_on(mock, attached);
            open(&handler, json!({"isolated": true})).await.unwrap();
            // When the server leaves the browser, or stops it
            let params = call(tool, json!({"instance_id": "default"}));
            let left = match tool {
                "stop_browser" => StopChromeTool::handle(params, &handler).await,
                _ => CloseInstanceTool::handle(params, &handler).await,
            };
            left.unwrap();
            // Then its context went first, if the browser goes on
            let expected = attached.then(|| json!({"browserContextId": "C1"}));
            let expected: Vec<Value> = expected.into_iter().collect();
            assert_eq!(discarded(mock), expected, "{tool}, attached: {attached}");
        }
    }

    /// #384 (Chrome): a tab Chrome does not open leaves no context behind.
    #[tokio::test]
    async fn a_tab_that_does_not_open_leaves_no_context() {
        // Given a Chrome that opens no tab
        let mock = chrome().await;
        let (handler, _downloads) = handler(mock);
        open(&handler, json!({})).await.unwrap();
        mock.respond_with("Target.createTarget", |_| json!({}));
        // When one is asked for isolated, Then it fails, its context gone
        let error = open(&handler, json!({"isolated": true})).await.unwrap_err();
        assert!(error.to_string().starts_with("Failed to create new tab"));
        assert_eq!(discarded(mock), [json!({"browserContextId": "C1"})]);
    }

    /// #384 (Chrome): when Chrome creates no context, no tab is opened with
    /// the others' cookies instead.
    #[tokio::test]
    async fn no_tab_is_opened_without_its_context() {
        // Given a Chrome that creates no context
        let mock = spawn_recording_mock().await;
        let (handler, _downloads) = handler(mock);
        // When an isolated tab is asked for
        let error = open(&handler, json!({"isolated": true})).await.unwrap_err();
        // Then it fails saying so, and none was created
        let error = error.to_string();
        assert!(
            error.starts_with("Chrome could not isolate the tab"),
            "{error}"
        );
        assert!(mock.commands_named("Target.createTarget").is_empty());
    }
}
