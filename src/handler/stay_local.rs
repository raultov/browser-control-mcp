//! `--local` once a call has answered (#432).
//!
//! The calls that load a page fail when it ends on an address that is not
//! local (`navigation::LEFT_LOCAL`). A page may go on after their reply, from
//! its `load` handler, a timer or a `<meta http-equiv="refresh">`, and the
//! next calls read the page it went to. So each call on a tab they loaded a
//! page in asks the browser where the tab is, before it runs and after: a page
//! that is not local is sent back to about:blank, and the reply says so. What a
//! call read of it meanwhile is not given.
//!
//! The tab is asked, not watched: a task that sent it back on its own would
//! cancel the navigation the agent starts next.
//!
//! An input action may lead anywhere (a link, a form): from it until the next
//! page a call loads, the tab is not followed. Nor are the tabs a page opens,
//! nor those of a browser the server attached to, which a person may use.

use crate::backend::BrowserKind;
use crate::backend::bidi::debugger::{Replacing, blank_unblocked};
use crate::backend::bidi::page;
use crate::backend::bidi::session::FirefoxSession;
use crate::handler::cdp_domains::cdp_target::CdpTarget;
use crate::handler::cdp_domains::page::navigate;
use crate::handler::dialogs::DialogState;
use crate::handler::registry::{INPUT_TOOLS, ToolFuture};
use crate::handler::{BrowserSession, McpHandler, TargetArgs, navigation};
use crate::util::sync::read;
use rust_mcp_sdk::schema::{CallToolError, CallToolResult, ContentBlock, TextContent};
use serde_json::value::{RawValue, to_raw_value};
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio::sync::Mutex;

/// The tools that load a page in the tab they address, and check where it
/// ends. `open_tab` and `handle_dialog` have the tab followed themselves.
const LOADS: [&str; 3] = ["navigate", "reload", "lighthouse_report"];

/// Those that leave the page the tab is on, wherever that is: a move back in
/// the history starts from there.
const LEAVES: [&str; 3] = ["navigate", "lighthouse_report", "close_tab"];

/// Whether the tool `name` may lead the page anywhere, as a person does.
fn is_input(name: &str) -> bool {
    INPUT_TOOLS.contains(&name) || name == "upload_file"
}

/// Whether a call loaded the page a tab shows, and no input action came since.
/// The lock is held while the tab is asked and sent back: of the calls sent at
/// once, one does it.
#[derive(Clone, Default)]
pub(crate) struct Followed(Arc<Mutex<bool>>);

impl Followed {
    /// A call loaded the page the tab shows.
    async fn begin(&self) {
        *self.0.lock().await = true;
    }

    /// What comes next is a call's doing; whether the tab was followed.
    async fn end(&self) -> bool {
        std::mem::take(&mut *self.0.lock().await)
    }

    /// Whether the tab is followed.
    #[cfg(test)]
    pub(crate) async fn is_on(&self) -> bool {
        *self.0.lock().await
    }
}

/// The page of a tab, on either browser.
enum Page {
    Chrome(Arc<BrowserSession>, CdpTarget),
    Firefox(Arc<FirefoxSession>, bidi_browser_lite::Tab),
}

impl BrowserSession {
    /// Has the tab `tab_id` (`None`: the active one) followed: a call loaded
    /// the page it shows.
    pub(crate) async fn follow(&self, tab_id: Option<&str>) {
        let id = self.tab_id_of(tab_id);
        let followed = id.and_then(|id| {
            let tabs = read(&self.tabs);
            tabs.tabs.get(&id).map(|entry| entry.followed.clone())
        });
        if let Some(followed) = followed {
            followed.begin().await;
        }
    }
}

impl FirefoxSession {
    /// Has the tab `tab_id` followed: a call loaded the page it shows.
    pub(crate) async fn follow(&self, tab_id: &str) {
        let entry = read(&self.tabs).get(Some(tab_id));
        if let Ok((_, tab)) = entry {
            tab.followed.begin().await;
        }
    }
}

/// The tab a call addresses.
struct Addressed {
    id: String,
    followed: Followed,
    dialog: Arc<Mutex<DialogState>>,
    page: Page,
}

impl Addressed {
    /// The tab `ids` address, if the instance has it: no browser is started.
    fn by(handler: &McpHandler, browser: BrowserKind, ids: &TargetArgs) -> Option<Self> {
        let instance = ids.instance_id.as_deref().unwrap_or("default");
        match browser {
            BrowserKind::Chrome => {
                let session = handler.registry.get_session(instance)?;
                let id = session.tab_id_of(ids.tab_id.as_deref())?;
                let target = session.registered_target(Some(id.clone())).ok()??;
                let tabs = read(&session.tabs);
                let entry = tabs.tabs.get(&id)?;
                let (followed, dialog) = (entry.followed.clone(), entry.dialog_state.clone());
                drop(tabs);
                Some(Self {
                    id,
                    followed,
                    dialog,
                    page: Page::Chrome(session, target),
                })
            }
            BrowserKind::Firefox => {
                let session = handler.registry.get_firefox(instance)?;
                let (id, tab) = read(&session.tabs).get(ids.tab_id.as_deref()).ok()?;
                Some(Self {
                    id,
                    followed: tab.followed,
                    dialog: tab.dialog,
                    page: Page::Firefox(session, tab.tab),
                })
            }
        }
    }

    /// Whether the tab is on a page that is not local, in a browser the server
    /// launched. A page that asks before it is left (`beforeunload`) is on
    /// the tab still, though Chrome's history gives the one it goes to.
    async fn is_away(&self) -> bool {
        let attached = match &self.page {
            Page::Chrome(session, _) => session.chrome_manager.lock().await.is_attached().await,
            Page::Firefox(session, _) => session.is_attached().await,
        };
        let dialog = self.dialog.lock().await.open.clone();
        if attached || dialog.is_some_and(|dialog| dialog.kind == "beforeunload") {
            return false;
        }
        let url = match &self.page {
            Page::Chrome(_, target) => navigate::committed_url(target).await,
            Page::Firefox(_, tab) => page::url_now(tab).await,
        };
        url.is_some_and(|url| navigation::left_local(true, &url))
    }

    /// Sends the tab back to about:blank when it is followed and on a page
    /// that is not local: what to say of it, an error when the tab may still
    /// be there.
    async fn sent_back(&self) -> Option<Result<String, String>> {
        let followed = self.followed.0.lock().await;
        if !*followed || !self.is_away().await {
            return None;
        }
        let blanked = match &self.page {
            Page::Chrome(_, target) => navigate::blank(target).await,
            Page::Firefox(session, tab) => {
                let on = Replacing {
                    id: &self.id,
                    tab,
                    local: true,
                };
                blank_unblocked(session, on).await
            }
        };
        let said = navigation::went_on(&self.id, blanked);
        Some(if blanked { Ok(said) } else { Err(said) })
    }
}

/// Runs `call`, of the tool `name` on the tab `ids` address, for a server with
/// `--local`: it reads no page that is not local but where an input action led.
pub(crate) async fn following(
    handler: &McpHandler,
    browser: BrowserKind,
    (name, ids): (&str, &TargetArgs),
    call: ToolFuture<'_>,
) -> Result<CallToolResult, CallToolError> {
    let find = |tab_id: Option<&str>| {
        let tab_id = tab_id.or(ids.tab_id.as_deref()).map(str::to_string);
        let instance_id = ids.instance_id.clone();
        let ids = TargetArgs {
            instance_id,
            tab_id,
        };
        Addressed::by(handler, browser, &ids)
    };
    let before = find(None);
    let told = match &before {
        Some(tab) if !LEAVES.contains(&name) => tab.sent_back().await.transpose(),
        _ => Ok(None),
    };
    let told = told.map_err(CallToolError::from_message)?;
    let outcome = match before {
        before if LOADS.contains(&name) => loading(before, find, call).await,
        Some(tab) => reading(&tab, name, call).await,
        None => return call.await,
    };
    noted(outcome, told).map_err(CallToolError::from_message)
}

/// The outcome of `call`, of the tool `name` on `tab`. An input action may
/// lead anywhere; another tool is not to read a page that is not local.
async fn reading(
    tab: &Addressed,
    name: &str,
    call: ToolFuture<'_>,
) -> Result<CallToolResult, String> {
    if is_input(name) {
        tab.followed.end().await;
    }
    // The error as text: the tool error type is not `Send`.
    let outcome = call.await.map_err(|e| e.to_string());
    match tab.sent_back().await {
        Some(Ok(said) | Err(said)) => Err(format!(
            "{said} {name} ran meanwhile: its answer is left out, as it may be of that page."
        )),
        None => outcome,
    }
}

/// The outcome of `call`, which loads a page in the tab `before` and checks
/// itself where it ends: the tab is followed from then on. One that failed may
/// have left it where an input action led. `find` gives the tab of an id, or
/// the one the call addresses.
async fn loading(
    before: Option<Addressed>,
    find: impl Fn(Option<&str>) -> Option<Addressed>,
    call: ToolFuture<'_>,
) -> Result<CallToolResult, String> {
    let followed = match &before {
        Some(tab) => tab.followed.end().await,
        None => false,
    };
    let outcome = call.await.map_err(|e| e.to_string());
    let tab = match before {
        // Another may be the active one by now. Gone, it was of a browser that
        // ended, and the page is in a tab of the one the call launched.
        Some(tab) => find(Some(&tab.id)).or_else(|| find(None).filter(|_| outcome.is_ok())),
        None => find(None),
    };
    let Some(tab) = tab else { return outcome };
    if outcome.is_ok() || followed || !tab.is_away().await {
        tab.followed.begin().await;
    }
    match tab.sent_back().await {
        Some(Ok(said) | Err(said)) => Err(said),
        None => outcome,
    }
}

/// `outcome`, saying `told` too.
fn noted(
    outcome: Result<CallToolResult, String>,
    told: Option<String>,
) -> Result<CallToolResult, String> {
    let Some(told) = told else { return outcome };
    let mut result = outcome.map_err(|error| format!("{error}\n{told}"))?;
    let first_text = result.content.iter_mut().find_map(|block| match block {
        ContentBlock::TextContent(text) => Some(text),
        _ => None,
    });
    match first_text {
        Some(text) => text.text = with_note(&text.text, &told),
        None => result.content.push(TextContent::from(told).into()),
    }
    Ok(result)
}

/// `reply` with `note`: among the `notes` of a JSON one, else on a line of its
/// own. The JSON's values are kept as they are, however deep (#270).
fn with_note(reply: &str, note: &str) -> String {
    let in_json = || {
        let mut body: BTreeMap<String, Box<RawValue>> = serde_json::from_str(reply).ok()?;
        let notes = body.get("notes").map_or("[]", |notes| notes.get());
        let mut notes: Vec<Box<RawValue>> = serde_json::from_str(notes).ok()?;
        notes.push(to_raw_value(note).ok()?);
        body.insert("notes".to_string(), to_raw_value(&notes).ok()?);
        serde_json::to_string_pretty(&body).ok()
    };
    in_json().unwrap_or_else(|| format!("{reply}\n{note}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::bidi::test_support as ts;
    use crate::handler::cdp_domains::tests::{call, fire_events_after, landed};
    use crate::handler::cdp_domains::tests::{reply_text, spawn_recording_mock};
    use crate::handler::chrome_instance::MockChromeManager;
    use crate::handler::chrome_instance::tab_registry::NewTab;
    use crate::handler::registry;
    use bidi_browser_lite::test_support::MockFirefox;
    use cdp_browser_lite::test_support::mock_devtools::MockDevTools;
    use serde_json::{Value, json};

    const LOCAL: &str = "http://127.0.0.1:8/page";
    const REMOTE: &str = "http://remote.test/there?token=1";

    /// The URL a mock browser's tab is at.
    type At = Arc<std::sync::Mutex<String>>;

    enum Mock {
        Chrome(&'static MockDevTools),
        Firefox(Arc<MockFirefox>),
    }

    /// A server with `--local` and a tab of a mock browser, at [`LOCAL`],
    /// whose scripts answer the URL it is at.
    struct Shown {
        handler: McpHandler,
        browser: BrowserKind,
        at: At,
        mock: Mock,
    }

    /// Of a Chrome the server launched, or `attached` to.
    async fn chrome(attached: bool) -> Shown {
        let mock = spawn_recording_mock().await;
        let at: At = Arc::new(std::sync::Mutex::new(LOCAL.into()));
        let (now, read, moved) = (at.clone(), at.clone(), at.clone());
        mock.respond_with("Page.getNavigationHistory", move |_| {
            let url = now.lock().unwrap().clone();
            json!({"currentIndex": 0, "entries": [{"id": 1, "url": url}]})
        });
        mock.respond_with("Runtime.evaluate", move |_| {
            let url = read.lock().unwrap().clone();
            json!({"result": {"result": {"type": "string", "value": url}}})
        });
        mock.respond_with("Page.navigate", move |params| {
            *moved.lock().unwrap() = params["url"].as_str().unwrap().into();
            json!({"frameId": "F1"})
        });
        let mut manager = MockChromeManager::new(mock.http_port).with_browser_client();
        manager.set_attached(attached);
        manager.set_running(true);
        let mut handler = McpHandler::new_test();
        handler.flags.local = true;
        let session = Arc::get_mut(&mut handler.default_session).unwrap();
        session.chrome_manager = Arc::new(Mutex::new(manager));
        let session = handler.session(None).await.unwrap();
        let address = format!("127.0.0.1:{}", mock.http_port);
        let limit = std::time::Duration::from_secs(5);
        let browser = cdp_browser_lite::BrowserClient::connect(&address, limit);
        let browser = browser.await.unwrap();
        let tab = browser.attach("T-page-1").await.unwrap();
        crate::util::sync::write(&session.tabs)
            .register_tab(tab, NewTab::new(None, LOCAL), true)
            .unwrap();
        Shown {
            handler,
            browser: BrowserKind::Chrome,
            at,
            mock: Mock::Chrome(mock),
        }
    }

    /// Of a Firefox the server launched, or `attached` to.
    async fn firefox(attached: bool) -> Shown {
        let mock = Arc::new(MockFirefox::start(false).await.unwrap());
        let at: At = Arc::new(std::sync::Mutex::new(LOCAL.into()));
        let (now, read, moved) = (at.clone(), at.clone(), at.clone());
        let bidi = mock.bidi();
        bidi.respond_with("browsingContext.getTree", move |_| {
            let url = now.lock().unwrap().clone();
            json!({"contexts": [{"context": "ctx-0", "url": url, "children": null}]})
        });
        bidi.respond_with("script.evaluate", move |_| {
            let url = read.lock().unwrap().clone();
            ts::evaluate_success(json!({"type": "string", "value": url}))
        });
        bidi.respond_with("browsingContext.handleUserPrompt", |_| json!({}));
        bidi.respond_with("browsingContext.navigate", move |params| {
            *moved.lock().unwrap() = params["url"].as_str().unwrap().into();
            json!({"navigation": "n1", "url": params["url"]})
        });
        let mut handler = ts::handler(&mock);
        handler.flags.local = true;
        let session = handler.firefox(None).await.unwrap();
        session.tab(None).await.unwrap();
        if !attached {
            // The mock is connected to as one that runs: launched, from now on.
            session.spec.lock().await.firefox.firefox_port = None;
        }
        Shown {
            handler,
            browser: BrowserKind::Firefox,
            at,
            mock: Mock::Firefox(mock),
        }
    }

    impl Shown {
        fn move_to(&self, url: &str) {
            *self.at.lock().unwrap() = url.into();
        }

        fn url(&self) -> String {
            self.at.lock().unwrap().clone()
        }

        fn tab(&self) -> Addressed {
            Addressed::by(&self.handler, self.browser, &TargetArgs::default()).unwrap()
        }

        /// How many times the tab was sent to about:blank.
        fn blanked(&self) -> usize {
            match &self.mock {
                Mock::Chrome(mock) => mock.commands_named("Page.navigate").len(),
                Mock::Firefox(mock) => mock.bidi().count("browsingContext.navigate"),
            }
        }

        /// The dialog a page that asks before it is left has open, whose
        /// leave goes to [`LOCAL`].
        async fn asks_before_it_is_left(&self) {
            let ask = json!({"type": "beforeunload", "message": ""});
            let ask = crate::handler::dialogs::OpenDialog::from_chrome(&ask);
            self.tab().dialog.lock().await.open = Some(ask);
            match &self.mock {
                Mock::Chrome(mock) => {
                    let left = landed("L2", LOCAL);
                    fire_events_after(mock, "Page.handleJavaScriptDialog", left);
                }
                Mock::Firefox(mock) => {
                    let mock = mock.clone();
                    let left = json!({"context": "ctx-0", "navigation": "n9", "timestamp": 1, "url": LOCAL});
                    let left = vec![("browsingContext.navigationCommitted", left)];
                    tokio::spawn(async move {
                        ts::tell_during(&mock, "browsingContext.handleUserPrompt", left).await;
                    });
                }
            }
        }

        /// The reply of the server to a call of the tool `name`.
        async fn reply(&self, name: &str, args: Value) -> Value {
            let reply = registry::call(&self.handler, call(name, args)).await;
            let text = reply_text(&reply.unwrap());
            serde_json::from_str(&text).unwrap_or(json!(text))
        }

        /// Calls the tool `name`, during which the tab goes to `url` unless
        /// `None`: it answers with the URL it met.
        async fn call(&self, name: &str, url: Option<&str>) -> Result<String, String> {
            let run = async {
                let met = json!({"value": self.url()}).to_string();
                if let Some(url) = url {
                    self.move_to(url);
                }
                Ok(CallToolResult::text_content(vec![met.into()]))
            };
            let on = (name, &TargetArgs::default());
            let reply = following(&self.handler, self.browser, on, Box::pin(run)).await;
            reply
                .map(|reply| reply_text(&reply))
                .map_err(|error| error.to_string())
        }
    }

    /// #432: a page that goes on, after the reply of the call that loaded it,
    /// to one that is not local is sent back before the next call runs, which
    /// says so.
    #[tokio::test]
    async fn a_page_that_goes_on_after_the_reply_is_sent_back() {
        for shown in [chrome(false).await, firefox(false).await] {
            // Given a page a call loaded, which then goes on
            shown.call("navigate", Some(LOCAL)).await.unwrap();
            shown.move_to(REMOTE);
            // When a tool reads the page
            let reply = shown.call("snapshot", None).await.unwrap();
            // Then it met about:blank, and the reply says why
            let reply: Value = serde_json::from_str(&reply).unwrap();
            assert_eq!(reply["value"], "about:blank");
            let note = reply["notes"][0].as_str().unwrap();
            assert!(note.contains("tab-1") && note.contains("--local"), "{note}");
            assert!(!note.contains("remote.test"), "{note}");
            // And the next one has nothing to say
            let reply = shown.call("snapshot", None).await.unwrap();
            assert_eq!(reply, json!({"value": "about:blank"}).to_string());
            assert_eq!(shown.blanked(), 1);
        }
    }

    /// #432: a reload asks nothing of the server the page went on to, while a
    /// move back in the history starts there, and closing the tab needs no
    /// other page in it.
    #[tokio::test]
    async fn a_call_that_leaves_the_page_starts_from_it() {
        for shown in [chrome(false).await, firefox(false).await] {
            shown.call("navigate", Some(LOCAL)).await.unwrap();
            let calls = [("reload", "about:blank"), ("navigate", REMOTE)];
            for (name, met) in calls.into_iter().chain([("close_tab", REMOTE)]) {
                // Given a page that went on
                shown.move_to(REMOTE);
                // When a call leaves it for a local one, Then it met this
                let reply = shown.call(name, Some(LOCAL)).await.unwrap();
                let reply: Value = serde_json::from_str(&reply).unwrap();
                assert_eq!(reply["value"], met, "{name}");
            }
        }
    }

    /// #432: what a call read of a page the tab went on to while it ran is not
    /// given, nor is the reply of a load that met it already gone.
    #[tokio::test]
    async fn what_a_call_read_of_a_page_that_goes_on_is_not_given() {
        for shown in [chrome(false).await, firefox(false).await] {
            shown.call("navigate", Some(LOCAL)).await.unwrap();
            for name in ["wait_for", "reload", "navigate"] {
                // Given a page that goes on while a call runs
                let left = shown.call(name, Some(REMOTE)).await;
                // Then the call fails, saying so, and the tab was sent back
                let error = left.unwrap_err();
                assert!(error.contains("--local"), "{error}");
                assert!(!error.contains("value"), "{error}");
                assert_eq!(shown.url(), "about:blank");
            }
        }
    }

    /// #432: where an input action leads is not checked, nor what follows
    /// from there, until a call loads a page again.
    #[tokio::test]
    async fn an_input_action_may_lead_anywhere() {
        for shown in [chrome(false).await, firefox(false).await] {
            for name in ["click_element", "upload_file"] {
                // Given a page a call loaded, and a click on a link in it
                shown.call("navigate", Some(LOCAL)).await.unwrap();
                shown.call(name, Some(REMOTE)).await.unwrap();
                // When a tool reads the page it led to, Then it does
                let reply = shown.call("snapshot", None).await.unwrap();
                assert_eq!(reply, json!({"value": REMOTE}).to_string());
            }
            // And a load that fails leaves it as it was
            let failing = async { Err(CallToolError::from_message("refused")) };
            let on = ("navigate", &TargetArgs::default());
            let failed = following(&shown.handler, shown.browser, on, Box::pin(failing)).await;
            assert_eq!(failed.unwrap_err().to_string(), "refused");
            shown.call("snapshot", None).await.unwrap();
            assert_eq!(shown.url(), REMOTE);
            // And one that loads a page has it followed
            shown.call("navigate", Some(LOCAL)).await.unwrap();
            shown.move_to(REMOTE);
            shown.call("snapshot", None).await.unwrap();
            assert_eq!(shown.url(), "about:blank");
        }
    }

    /// #432: a tab of a browser the server attached to is left where it is: a
    /// person may use it.
    #[tokio::test]
    async fn a_browser_the_server_attached_to_is_left_alone() {
        for shown in [chrome(true).await, firefox(true).await] {
            shown.call("navigate", Some(LOCAL)).await.unwrap();
            shown.move_to(REMOTE);
            let reply = shown.call("snapshot", None).await.unwrap();
            assert_eq!(reply, json!({"value": REMOTE}).to_string());
        }
    }

    /// #432: a page that asks before it is left is not away yet, though
    /// Chrome's history already gives the one it goes to.
    #[tokio::test]
    async fn a_page_that_asks_before_it_is_left_stays() {
        let shown = chrome(false).await;
        shown.call("navigate", Some(LOCAL)).await.unwrap();
        shown.asks_before_it_is_left().await;
        shown.move_to(REMOTE);
        shown.call("list_routes", None).await.unwrap();
        assert_eq!(shown.url(), REMOTE);
    }

    /// #432: of the calls sent at once on a page that went on, one sends the
    /// tab back.
    #[tokio::test]
    async fn calls_sent_at_once_send_the_tab_back_once() {
        for shown in [chrome(false).await, firefox(false).await] {
            shown.call("navigate", Some(LOCAL)).await.unwrap();
            shown.move_to(REMOTE);
            let call = || shown.call("snapshot", None);
            let replies: [Result<String, String>; 3] = tokio::join!(call(), call(), call()).into();
            let told = replies.iter().flatten().filter(|r| r.contains("--local"));
            assert_eq!(told.count(), 1, "{replies:?}");
            assert_eq!(shown.blanked(), 1);
        }
    }

    /// #432: each tool that takes a tab has it followed, with `--local` only.
    #[tokio::test]
    async fn the_tools_on_a_tab_follow_it() {
        for mut shown in [chrome(false).await, firefox(false).await] {
            // Given a tab a call loaded a page in, which went on
            shown.tab().followed.begin().await;
            shown.move_to(REMOTE);
            // When a server without --local, or a tool of no tab, runs
            let read = json!({"expression": "location.href"});
            shown.handler.flags.local = false;
            let reply = shown.reply("evaluate_js", read.clone()).await;
            assert_eq!(reply["value"], REMOTE, "{reply}");
            shown.handler.flags.local = true;
            shown.reply("list_instances", json!({})).await;
            // Then the tab stays
            assert_eq!(shown.url(), REMOTE);
            // When a tool reads it, Then it is sent back first, and says so
            let reply = shown.reply("evaluate_js", read).await;
            assert_eq!(reply["value"], "about:blank", "{reply}");
            let note = reply["notes"][0].as_str().unwrap();
            assert!(note.contains("--local"), "{note}");
        }
    }

    /// #432: the tab `open_tab` opens is followed, and the one that goes on to
    /// what a call asked for once `handle_dialog` let its page be left.
    #[tokio::test]
    async fn the_page_a_call_asked_for_is_followed() {
        for shown in [chrome(false).await, firefox(false).await] {
            // Given a tab an input action moved
            assert!(!shown.tab().followed.is_on().await);
            // When the page it leaves for a call's asks first, and is let go
            shown.asks_before_it_is_left().await;
            shown.reply("handle_dialog", json!({"accept": true})).await;
            // Then it is followed
            assert!(shown.tab().followed.is_on().await);
            // And so is a tab open_tab opens
            shown.reply("open_tab", json!({})).await;
            assert_eq!(shown.tab().id, "tab-2");
            assert!(shown.tab().followed.is_on().await);
        }
    }

    /// #432: the tab a call loaded a page in is followed, also when another
    /// call made another tab the active one meanwhile.
    #[tokio::test]
    async fn the_tab_a_call_loaded_is_followed_whichever_is_active() {
        for shown in [chrome(false).await, firefox(false).await] {
            // Given a call that loads a page in the active tab
            let loads = async {
                // When a tab opens in front before it ends
                shown.reply("open_tab", json!({})).await;
                Ok(CallToolResult::text_content(vec![]))
            };
            let on = ("navigate", &TargetArgs::default());
            let loaded = following(&shown.handler, shown.browser, on, Box::pin(loads)).await;
            loaded.unwrap();
            // Then the tab it loaded the page in is followed
            let first = TargetArgs {
                tab_id: Some("tab-1".to_string()),
                ..Default::default()
            };
            let first = Addressed::by(&shown.handler, shown.browser, &first).unwrap();
            assert!(first.followed.is_on().await);
        }
    }

    /// #432: the note is among those of a JSON reply, whose values stay as
    /// they are however deep, on a line of its own after text or an error, and
    /// alone beside an image.
    #[test]
    fn the_note_is_part_of_the_reply() {
        let deep = format!("{}{}", "[".repeat(500), "]".repeat(500));
        let reply = with_note(&format!("{{\"type\": \"object\", \"value\": {deep}}}"), "N");
        assert_eq!(
            reply,
            format!("{{\n  \"notes\": [\"N\"],\n  \"type\": \"object\",\n  \"value\": {deep}\n}}")
        );
        let reply = with_note(r#"{"notes": ["A"]}"#, "N");
        let reply: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(reply["notes"], json!(["A", "N"]));
        assert_eq!(with_note(r#"{"notes": "A"}"#, "N"), "{\"notes\": \"A\"}\nN");
        assert_eq!(with_note("- button \"Go\"", "N"), "- button \"Go\"\nN");
        assert_eq!(with_note("[1]", "N"), "[1]\nN");
        let failed = noted(Err("refused".into()), Some("N".into()));
        assert_eq!(failed.unwrap_err(), "refused\nN");
        let image =
            rust_mcp_sdk::schema::ImageContent::new("".into(), "image/png".into(), None, None);
        let image = CallToolResult::from_content(vec![image.into()]);
        let reply = noted(Ok(image), Some("N".into())).unwrap();
        assert_eq!(reply.content[1].as_text_content().unwrap().text, "N");
    }
}
