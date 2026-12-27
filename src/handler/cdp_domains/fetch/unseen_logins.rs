//! The login prompts of a headless Chrome the server launched, closed as
//! they come: nobody sees one to answer it. Left open, it held its request
//! for ever, a page's `fetch` as an image or a script of the page (Chrome
//! 158, without the server too), and until then loading that URL took 20 s
//! (#393). `backend::bidi::login_prompt` does it on Firefox.
//!
//! Chrome hands a login only to a session that pauses the request that
//! asks for it: `Fetch` is enabled for the whole browser, on a connection
//! of its own, and each paused request goes on at once. A page's own
//! navigation keeps Chrome's answer, which fails it at once and which
//! `navigate` explains; a proxy's 407 is `enable_proxy_auth`'s to answer.
//!
//! Chrome asks one session alone, and this one before a tab's: whoever
//! answers logins itself has it stand aside first ([`Aside`]). Its `Fetch`
//! stays enabled meanwhile, for requests nobody makes ([`Pausing`]): once
//! disabled, Chrome asks it no more for the documents open then, whatever
//! is enabled after, and their logins were held again until they were
//! loaded anew (#409).

use crate::handler::cdp_domains::event_pump::{Answering, ListenerHandles, error_kind};
use crate::handler::chrome_instance::tab_registry::TabRegistry;
use crate::util::sync::read;
use cdp_browser_lite::{BrowserClient, CdpError, CdpResult, NoParams, WsResponse};
use serde_json::{Value, json};
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio::sync::watch;
use tokio_stream::StreamExt;

/// How long [`UnseenLogins`] waits for Chrome to start or stop pausing.
const SWITCH_TIMEOUT: Duration = Duration::from_secs(2);

/// A URL no request has, for a `Fetch` that pauses none.
const NO_URL: &str = "browser-control-mcp:no-request";

/// Which requests Chrome pauses for [`UnseenLogins`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pausing {
    /// Every one, and it asks for their logins.
    Every,
    /// None, `Fetch` still enabled.
    NoneYet,
    /// None, `Fetch` disabled, which lets go on those it held.
    Off,
}

/// Closes the logins nobody sees, until dropped.
#[derive(Debug)]
pub(crate) struct UnseenLogins {
    /// How many answer logins themselves now.
    asides: watch::Sender<usize>,
    /// Whether Chrome pauses the requests for it.
    closing: watch::Receiver<bool>,
    _task: ListenerHandles,
}

/// The logins are left to another session while this lives.
#[derive(Debug)]
pub(crate) struct Aside(watch::Sender<usize>);

impl Drop for Aside {
    fn drop(&mut self) {
        self.0.send_modify(|asides| *asides -= 1);
    }
}

impl UnseenLogins {
    /// Closes the logins the pages of `client`'s browser ask for from now
    /// on; `tabs` tells a page's own navigation from a frame's.
    pub(crate) async fn close(client: BrowserClient, tabs: Arc<RwLock<TabRegistry>>) -> Self {
        let (asides, asked) = watch::channel(0);
        let (state, closing) = watch::channel(false);
        let mut task = ListenerHandles::default();
        task.push(tokio::spawn(run(client, tabs, asked, state)));
        let logins = Self {
            asides,
            closing,
            _task: task,
        };
        logins.wait_until(true).await;
        logins
    }

    /// Leaves the logins to the caller's own `Fetch`, enabled after this,
    /// until the guard is dropped.
    pub(crate) async fn stand_aside(&self) -> Aside {
        self.asides.send_modify(|asides| *asides += 1);
        let aside = Aside(self.asides.clone());
        self.wait_until(false).await;
        aside
    }

    /// Waits until Chrome pauses the requests for it, or not; best effort.
    async fn wait_until(&self, closing: bool) {
        let mut state = self.closing.clone();
        let reached = state.wait_for(|now| *now == closing);
        let _ = tokio::time::timeout(SWITCH_TIMEOUT, reached).await;
    }
}

/// Answers what Chrome pauses while nobody stands [`UnseenLogins`] aside.
async fn run(
    client: BrowserClient,
    tabs: Arc<RwLock<TabRegistry>>,
    mut asides: watch::Receiver<usize>,
    closing: watch::Sender<bool>,
) {
    // Subscribed before Fetch.enable: a request paused in between would
    // wait for nobody.
    let mut events = client.client().on_domain("Fetch");
    let answering = Answering::new();
    loop {
        let wanted = *asides.borrow_and_update() == 0;
        if wanted != *closing.borrow() {
            let pausing = if wanted {
                Pausing::Every
            } else {
                Pausing::NoneYet
            };
            pause(&client, pausing).await;
            closing.send_replace(wanted);
        }
        tokio::select! {
            changed = asides.changed() => if changed.is_err() { break },
            event = events.next() => match event {
                Some(event) => on_event(&client, &tabs, &answering, event).await,
                None => break,
            },
        }
    }
}

/// Queues the answer to a `Fetch` event; when events were lost, has Chrome
/// let go the requests it holds, some of which nobody would answer (the
/// documents open then lose their logins until they load again: see the
/// module).
async fn on_event(
    client: &BrowserClient,
    tabs: &RwLock<TabRegistry>,
    answering: &Answering,
    event: CdpResult<WsResponse>,
) {
    match event {
        Ok(event) => {
            if let Some((method, params)) = answer(&event, tabs) {
                let client = client.client().clone();
                answering.spawn(async move {
                    let _ = client.send_raw_command(method, params).await;
                });
            }
        }
        Err(CdpError::Lagged { skipped }) => {
            tracing::warn!(skipped, "unseen logins fell behind; paused requests let go");
            pause(client, Pausing::Off).await;
            pause(client, Pausing::Every).await;
        }
        Err(e) => tracing::warn!(error = error_kind(&e), "unseen logins: event error"),
    }
}

/// Has Chrome pause the requests of its pages as `pausing` says.
async fn pause(client: &BrowserClient, pausing: Pausing) {
    let client = client.client();
    let enable = |url: &str, logins: bool| {
        let patterns = json!([{"urlPattern": url, "requestStage": "Request"}]);
        let params = json!({"patterns": patterns, "handleAuthRequests": logins});
        client.send_raw_command("Fetch.enable", params)
    };
    let sent = match pausing {
        Pausing::Every => enable("*", true).await,
        Pausing::NoneYet => enable(NO_URL, false).await,
        Pausing::Off => client.send_raw_command("Fetch.disable", NoParams).await,
    };
    if let Err(e) = sent {
        tracing::warn!(
            error = error_kind(&e),
            ?pausing,
            "unseen logins: Chrome refused"
        );
    }
}

/// The command that answers the `Fetch` event: a paused request goes on,
/// and a site's login is closed, but that of a page's own navigation, which
/// Chrome fails by itself; `None` for another event.
fn answer(event: &WsResponse, tabs: &RwLock<TabRegistry>) -> Option<(&'static str, Value)> {
    let params = event.params.as_ref()?;
    let request = params["requestId"].as_str()?;
    match event.method.as_deref()? {
        "Fetch.requestPaused" => Some(("Fetch.continueRequest", json!({"requestId": request}))),
        "Fetch.authRequired" => {
            let page = params["resourceType"] == "Document" && is_tab(&params["frameId"], tabs);
            let of_site = params["authChallenge"]["source"] == "Server";
            let response = match of_site && !page {
                true => "CancelAuth",
                false => "Default",
            };
            let answer =
                json!({"requestId": request, "authChallengeResponse": {"response": response}});
            Some(("Fetch.continueWithAuth", answer))
        }
        _ => None,
    }
}

/// Whether `frame` is a tab's main frame, which has its target's id.
fn is_tab(frame: &Value, tabs: &RwLock<TabRegistry>) -> bool {
    let tabs = read(tabs);
    let mut open = tabs.tabs.values();
    open.any(|entry| frame.as_str() == Some(entry.tab.target_id()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::McpHandler;
    use crate::handler::cdp_domains::custom::send_cdp_command::SendCdpCommandTool;
    use crate::handler::cdp_domains::tests::{call, fire_events_after, spawn_recording_mock};
    use crate::handler::chrome_instance::MockChromeManager;
    use cdp_browser_lite::test_support::mock_devtools::MockDevTools;
    use tokio::sync::Mutex;

    /// A handler whose Chrome is `mock`, launched by the server headless
    /// when `unseen`, once its first tab registered.
    async fn handler(mock: &'static MockDevTools, unseen: bool) -> McpHandler {
        let page = json!({"targetId": "T-page-1", "type": "page", "url": "about:blank"});
        let announced = vec![("Target.targetCreated", json!({"targetInfo": page}))];
        fire_events_after(mock, "Target.setDiscoverTargets", announced);
        let mut handler = McpHandler::new_test();
        let mut manager = MockChromeManager::new(mock.http_port).with_browser_client();
        manager.set_unseen(unseen);
        Arc::get_mut(&mut handler.default_session)
            .unwrap()
            .chrome_manager = Arc::new(Mutex::new(manager));
        handler
            .session(None)
            .await
            .unwrap()
            .target(None)
            .await
            .unwrap();
        handler
    }

    /// What the browser-level `Fetch` commands `mock` got had Chrome pause,
    /// in order: the URLs, and whether it asks for the logins, or `off`.
    fn switches(mock: &MockDevTools) -> Vec<String> {
        let commands = mock.commands().into_iter();
        commands
            .filter(|c| c.session_id.is_none())
            .filter_map(|c| match c.method.as_str() {
                "Fetch.enable" => Some(format!(
                    "{} {}",
                    c.params["patterns"][0]["urlPattern"], c.params["handleAuthRequests"]
                )),
                "Fetch.disable" => Some("off".to_string()),
                _ => None,
            })
            .collect()
    }

    const EVERY: &str = r#""*" true"#;
    const NONE_YET: &str = r#""browser-control-mcp:no-request" false"#;

    /// Waits until `done`, at most 5 s.
    async fn eventually(done: impl Fn() -> bool) {
        for _ in 0..250 {
            if done() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("it did not happen in 5 s");
    }

    /// #393: a site's login is closed when a headless Chrome of the
    /// server's asks for it, for a page's own request or a frame's document;
    /// the tab's own navigation and a proxy's 407 are left to Chrome, and a
    /// request goes on.
    #[tokio::test]
    async fn a_sites_login_is_closed_and_the_rest_goes_on() {
        // Given a headless Chrome the server launched, with a tab
        let mock = spawn_recording_mock().await;
        let handler = handler(mock, true).await;
        let session = handler.session(None).await.unwrap();
        let tab = {
            let tabs = read(&session.tabs);
            let entry = tabs.tabs.values().next().unwrap();
            entry.tab.target_id().to_string()
        };
        assert_eq!(switches(mock), [EVERY]);
        // When requests pause, and ask for logins
        let asks = |id: &str, kind: &str, frame: &str, source: &str| {
            json!({"requestId": id, "resourceType": kind,
            "frameId": frame, "request": {"url": "http://a/"}, "authChallenge": {"source": source, "scheme": "basic"}})
        };
        mock.emit("Fetch.requestPaused", json!({"requestId": "P"}), None);
        for asked in [
            asks("fetch", "XHR", &tab, "Server"),
            asks("frame", "Document", "F-2", "Server"),
            asks("page", "Document", &tab, "Server"),
            asks("proxy", "XHR", &tab, "Proxy"),
        ] {
            mock.emit("Fetch.authRequired", asked, None);
        }
        // Then the request goes on, and each login gets its answer
        eventually(|| mock.commands_named("Fetch.continueWithAuth").len() == 4).await;
        let paused = &mock.commands_named("Fetch.continueRequest")[0].params;
        assert_eq!(*paused, json!({"requestId": "P"}));
        let mut answers: Vec<String> = mock
            .commands_named("Fetch.continueWithAuth")
            .iter()
            .map(|c| {
                format!(
                    "{} {}",
                    c.params["requestId"], c.params["authChallengeResponse"]["response"]
                )
            })
            .collect();
        answers.sort();
        assert_eq!(
            answers,
            [
                r#""fetch" "CancelAuth""#,
                r#""frame" "CancelAuth""#,
                r#""page" "Default""#,
                r#""proxy" "Default""#
            ]
        );
    }

    /// #393: a Chrome with a window, or one the server attached to, keeps
    /// its prompts: a person, or its other client, may answer them.
    #[tokio::test]
    async fn a_chrome_somebody_may_see_is_left_alone() {
        let mock = spawn_recording_mock().await;
        handler(mock, false).await;
        assert!(switches(mock).is_empty(), "{:?}", switches(mock));
    }

    /// #393: Chrome asks one session alone: the agent's own `Fetch` that
    /// handles logins has the server's stand aside, until it is disabled.
    /// #409: the server's stays enabled for no request meanwhile: once
    /// disabled, the open documents' logins would not come back to it.
    #[tokio::test]
    async fn the_agents_own_fetch_gets_the_logins() {
        // Given a headless Chrome whose unseen logins are closed
        let mock = spawn_recording_mock().await;
        let handler = handler(mock, true).await;
        let send = async |method: &str, params: &str| {
            let args = json!({"method": method, "params": params});
            SendCdpCommandTool::handle(call("send_cdp_command", args), &handler)
                .await
                .unwrap();
        };
        // When the agent pauses requests without their logins
        send("Fetch.enable", "{}").await;
        // Then they are still closed
        assert_eq!(switches(mock), [EVERY]);
        // When it asks for the logins, then stops
        send("Fetch.enable", r#"{"handleAuthRequests": true}"#).await;
        assert_eq!(switches(mock), [EVERY, NONE_YET]);
        send("Fetch.disable", "{}").await;
        // Then they are closed again
        eventually(|| switches(mock) == [EVERY, NONE_YET, EVERY]).await;
    }
}
