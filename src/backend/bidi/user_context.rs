//! The user contexts (Firefox's containers) of isolated tabs (`open_tab`
//! with `isolated`, #384): cookies, storage, cache and service workers of
//! their own, which the pages the tab opens share.

use super::session::{FirefoxTab, FirefoxTabs};
use crate::backend::BrowserKind;
use crate::backend::error::BackendError;
use crate::util::json::str_field;
use crate::util::sync::{read, write};
use bidi_browser_lite::BidiClient;
use serde_json::json;
use std::sync::RwLock;

/// The user context of the profile's own cookies, every other tab's.
pub(crate) const OWN: &str = "default";

/// How long a closed tab, or a session about to end, waits for Firefox to
/// remove what they had.
const REMOVE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// Creates one, for the tab `open_tab` is about to open in it.
pub(crate) async fn create(
    client: &BidiClient,
    tabs: &RwLock<FirefoxTabs>,
) -> Result<String, BackendError> {
    let method = "browser.createUserContext";
    let created = client.send_raw_command(method, json!({})).await;
    let created = created.map_err(|e| super::protocol_error(method, &e))?;
    let context = created
        .result
        .as_ref()
        .and_then(|reply| str_field(reply, "userContext"))
        .ok_or_else(|| BackendError::Protocol {
            browser: BrowserKind::Firefox,
            method: method.into(),
            message: "it named no user context".into(),
        })?;
    write(tabs).contexts.add(context);
    Ok(context.to_string())
}

/// Has Firefox remove `context`, created here, with its cookies, storage
/// and cache; its tabs, if any is left, close. Once, and best effort.
pub(crate) async fn remove(client: &BidiClient, tabs: &RwLock<FirefoxTabs>, context: &str) {
    if !write(tabs).contexts.forget(context) {
        return;
    }
    let params = json!({"userContext": context});
    if let Err(error) = client
        .send_raw_command("browser.removeUserContext", params)
        .await
    {
        tracing::debug!(%error, "Firefox kept the user context of a closed tab");
    }
}

/// Removes every one created here, before the session ends: Firefox keeps
/// them after it, their tabs open, in a browser that keeps running or a
/// profile that is not the server's.
pub(crate) async fn remove_all(client: &BidiClient, tabs: &RwLock<FirefoxTabs>) {
    let created = read(tabs).contexts.created();
    let removed = async {
        for context in created {
            remove(client, tabs, &context).await;
        }
    };
    let _ = tokio::time::timeout(REMOVE_TIMEOUT, removed).await;
}

/// Removes the user context of `closed`, a tab just forgotten, when no tab
/// is left in it, nor one that is not registered yet (a popup) or never
/// will be (past the tab limit).
pub(crate) async fn tab_closed(tabs: &RwLock<FirefoxTabs>, closed: &FirefoxTab) {
    let Some(context) = read(tabs).left_empty(closed) else {
        return;
    };
    let browser = bidi_browser_lite::BrowserClient::from_client(closed.tab.client().clone());
    let removed = async {
        // When Firefox does not say, one may be left: removing the context
        // would close it.
        let Ok(open) = browser.list_tabs().await else {
            return;
        };
        let holds_tabs = open.iter().any(|tab| {
            tab.user_context.as_deref() == Some(&context) && tab.context != closed.tab.context_id()
        });
        if !holds_tabs {
            remove(browser.client(), tabs, &context).await;
        }
    };
    let _ = tokio::time::timeout(REMOVE_TIMEOUT, removed).await;
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{self as ts, call};
    use super::super::tools;
    use super::*;
    use crate::handler::McpHandler;
    use bidi_browser_lite::test_support::MockFirefox;
    use serde_json::Value;

    /// A mock Firefox whose next user context is U1, and a handler on it.
    async fn firefox() -> (MockFirefox, McpHandler) {
        let mock = MockFirefox::start(false).await.unwrap();
        mock.bidi().respond_with(
            "browser.createUserContext",
            |_| json!({"userContext": "U1"}),
        );
        let handler = ts::handler(&mock);
        handler
            .firefox(None)
            .await
            .unwrap()
            .browser()
            .await
            .unwrap();
        (mock, handler)
    }

    /// The JSON `open_tab` with `isolated` answers.
    async fn open_isolated(handler: &McpHandler) -> Value {
        let args = json!({"isolated": true});
        let reply = tools::open_tab(call("open_tab", args), handler).await;
        ts::json_of(&reply.unwrap())
    }

    async fn close(handler: &McpHandler, tab: &str) {
        let args = json!({"tab_id": tab});
        tools::close_tab(call("close_tab", args), handler)
            .await
            .unwrap();
    }

    /// The user contexts Firefox was told to remove.
    fn removed(mock: &MockFirefox) -> Vec<Value> {
        let sent = mock.bidi().commands_named("browser.removeUserContext");
        sent.into_iter().map(|c| c.params).collect()
    }

    /// The ids `list_tabs` marks as isolated.
    async fn marked(handler: &McpHandler) -> Vec<String> {
        let reply = tools::list_tabs(call("list_tabs", json!({})), handler).await;
        let listed = ts::json_of(&reply.unwrap());
        let tabs = listed["tabs"].as_array().unwrap().iter();
        tabs.filter(|tab| tab["isolated"] == true)
            .map(|tab| tab["tab_id"].as_str().unwrap().to_string())
            .collect()
    }

    /// #384 (Firefox): an isolated tab is created in a user context of its
    /// own, is the one `list_tabs` marks, and takes the context with it.
    #[tokio::test]
    async fn an_isolated_tab_has_a_user_context_of_its_own() {
        // Given a Firefox with its start tab, still blank
        let (mock, handler) = firefox().await;
        // When a tab is opened isolated
        let isolated = open_isolated(&handler).await;
        // Then it is not the start tab, but one in a user context of its own
        let created = mock.bidi().commands_named("browsingContext.create");
        assert_eq!(created.len(), 1);
        assert_eq!(
            created[0].params,
            json!({"type": "tab", "background": false, "userContext": "U1"})
        );
        assert_eq!(isolated["tab_id"], "tab-2");
        assert_eq!(isolated["isolated"], true);
        assert_eq!(marked(&handler).await, ["tab-2"]);
        // When the start tab closes, Then the user context stays
        close(&handler, "tab-1").await;
        assert!(removed(&mock).is_empty());
        // When the isolated one does, Then it goes
        close(&handler, "tab-2").await;
        assert_eq!(removed(&mock), [json!({"userContext": "U1"})]);
        ts::stop(&handler).await;
    }

    /// #384 (Firefox): a tab the isolated tab's page opens is in its user
    /// context, which goes once it closes too.
    #[tokio::test]
    async fn a_user_context_stays_for_the_tabs_its_page_opened() {
        // Given an isolated tab, whose page opens another
        let (mock, handler) = firefox().await;
        open_isolated(&handler).await;
        let context = |id: &str| json!({"context": id, "url": "about:blank", "children": null, "userContext": "U1"});
        let popup = context("ctx-9");
        let tree = json!({"contexts": [popup.clone()]});
        mock.bidi()
            .respond_with("browsingContext.getTree", move |_| tree.clone());
        mock.bidi().emit("browsingContext.contextCreated", popup);
        for _ in 0..200 {
            if marked(&handler).await.len() == 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        // Then it is marked too
        assert_eq!(marked(&handler).await, ["tab-2", "tab-3"]);
        // When the first closes, Then the user context stays
        close(&handler, "tab-2").await;
        assert!(removed(&mock).is_empty());
        // When Firefox says the other one closed, Then it goes
        mock.bidi()
            .emit("browsingContext.contextDestroyed", context("ctx-9"));
        let gone = mock
            .bidi()
            .wait_for_command("browser.removeUserContext", ts::WAIT)
            .await;
        assert_eq!(gone.unwrap().params, json!({"userContext": "U1"}));
        ts::stop(&handler).await;
    }

    /// #384 (Firefox): when Firefox does not say which tabs are left, the
    /// user context of a closed one stays: removing it would close them.
    #[tokio::test]
    async fn a_user_context_stays_when_its_tabs_are_not_told() {
        // Given an isolated tab, and a Firefox that lists no tabs
        let (mock, handler) = firefox().await;
        open_isolated(&handler).await;
        let refusal = json!({"type": "error", "error": "unknown error", "message": "no window"});
        mock.bidi()
            .respond_with("browsingContext.getTree", move |_| refusal.clone());
        // When it closes, Then the user context stays
        close(&handler, "tab-2").await;
        assert!(removed(&mock).is_empty());
        ts::stop(&handler).await;
    }

    /// #384 (Firefox): what an isolated tab left open is removed before the
    /// session ends, which Firefox keeps it after.
    #[tokio::test]
    async fn the_user_contexts_go_before_the_session_ends() {
        // Given an isolated tab, open
        let (mock, handler) = firefox().await;
        open_isolated(&handler).await;
        // When the browser is stopped
        ts::stop(&handler).await;
        // Then its user context went first
        let sent: Vec<String> = mock
            .bidi()
            .commands()
            .into_iter()
            .map(|c| c.method)
            .collect();
        let at = |method: &str| sent.iter().position(|sent| sent == method);
        let removed = at("browser.removeUserContext");
        assert!(removed.is_some() && removed < at("session.end"), "{sent:?}");
    }

    /// #384 (Firefox): a session that lost its connection finds the
    /// isolated tab again, still marked, and removes its user context when
    /// it closes.
    #[tokio::test]
    async fn an_isolated_tab_outlives_a_lost_connection() {
        // Given an isolated tab, and a connection that drops
        let (mock, handler) = firefox().await;
        open_isolated(&handler).await;
        let context =
            json!({"context": "ctx-1", "url": "http://a/", "children": null, "userContext": "U1"});
        mock.bidi().respond_with(
            "browsingContext.getTree",
            move |_| json!({"contexts": [context.clone()]}),
        );
        let session = handler.firefox(None).await.unwrap();
        mock.bidi().drop_connections();
        mock.bidi().release_session();
        while session.connected() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        // When its tabs are listed on a new one, Then it is marked
        assert_eq!(marked(&handler).await, ["tab-3"]);
        // And once it closes, its user context goes
        close(&handler, "tab-3").await;
        assert_eq!(removed(&mock), [json!({"userContext": "U1"})]);
        ts::stop(&handler).await;
    }

    /// #384 (Firefox): a tab Firefox does not open leaves no user context
    /// behind.
    #[tokio::test]
    async fn a_tab_that_does_not_open_leaves_no_user_context() {
        // Given a Firefox that opens no tab
        let (mock, handler) = firefox().await;
        mock.bidi().respond_with(
            "browsingContext.create",
            |_| json!({"type": "error", "error": "unknown error", "message": "no window"}),
        );
        // When one is asked for isolated, Then it fails, its context gone
        let args = json!({"isolated": true});
        let error = tools::open_tab(call("open_tab", args), &handler).await;
        let error = error.unwrap_err().to_string();
        assert!(error.contains("no window"), "{error}");
        assert_eq!(removed(&mock), [json!({"userContext": "U1"})]);
        ts::stop(&handler).await;
    }
}
