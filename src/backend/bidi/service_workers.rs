//! The console of a Firefox instance's service workers, listed in every tab
//! each one serves (#392).
//!
//! A service worker serves every tab of its scope, and each tab's watcher
//! announces it, under one `id`. Its console has room for one listener,
//! though: the last watcher that began to follow it hears it, and the others
//! nothing (Firefox 162, `setConsoleEventHandler`), so of two tabs of a site
//! only the newest listed its worker's messages. What any watcher hears is
//! given here to every tab whose watcher announced that worker: a watcher
//! that begins to follow it hears again what it logged before, which each
//! tab lists once ([`super::workers::WorkerConsole`]).
//!
//! A tab is not given what a worker logs while the tab is elsewhere (its
//! watcher keeps the workers of the sites it was at), nor the worker of
//! another visitor (an isolated tab's, #384), which Firefox announces to
//! every tab of the host: the origin of a worker's registration names its
//! container, `http://a.test^userContextId=6`.
//!
//! One task reads the connection every tab's debugger shares, so a tab
//! follows a worker before what the worker logs next is given out.

use super::session::FirefoxTab;
use super::workers::{Worker, WorkerConsole};
use crate::handler::cdp_domains::event_pump::ListenerHandles;
use crate::handler::cdp_domains::log::LogState;
use crate::util::bounded::BoundedMap;
use crate::util::json::str_field;
use bidi_browser_lite::Debugger;
use bidi_browser_lite::bidi_lite::rdp::client::RdpClient;
use bidi_browser_lite::bidi_lite::rdp::protocol::RdpPacket;
use bidi_browser_lite::bidi_lite::rdp::resources::{WorkerTarget, parse_resources};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex as StdMutex, PoisonError, Weak};
use std::time::Duration;
use tokio::sync::Mutex;
use tokio::sync::broadcast::{Receiver, error::RecvError};
use tokio_stream::StreamExt;

/// How many workers are remembered, of all tabs and of each one.
const WORKERS: usize = 256;

/// How long Firefox may take to say whose a worker is: the messages of the
/// others wait for it.
const LOOKUP: Duration = Duration::from_secs(2);

/// The container of the profile's own cookies, every tab's but an isolated
/// one's.
const OWN: u64 = 0;

/// The service workers of an instance and the tabs they serve.
#[derive(Default)]
pub(crate) struct ServiceWorkers {
    served: Arc<Mutex<Served>>,
    /// The task reading the debuggers' connection.
    reader: StdMutex<ListenerHandles>,
}

#[derive(Default)]
struct Served {
    tabs: Vec<ServedTab>,
    /// The workers announced, by target actor.
    workers: BoundedMap<String, Running, WORKERS>,
    /// The container of each worker Firefox was asked about, by its `id`.
    containers: BoundedMap<String, u64, WORKERS>,
    /// Whether the instance had an isolated tab: until then every worker is
    /// every tab's, and Firefox is not asked.
    isolated: bool,
    /// The console actor of Firefox's parent process, once asked for: each
    /// time makes a target that lasts as long as the connection.
    parent_console: Option<String>,
}

/// A worker under one of its target actors.
struct Running {
    id: String,
    origin: String,
}

/// A tab a service worker may serve.
struct ServedTab {
    /// The tab's debugger.
    debugger: Debugger,
    /// Its watcher actor, which announces the tab's workers and documents.
    watcher: String,
    /// Its BiDi context.
    context: String,
    /// Whether it is isolated, and its container once Firefox was asked.
    isolated: bool,
    container: Option<u64>,
    /// The origin of its document, once one was announced.
    origin: Option<String>,
    /// The workers it follows, by `id`.
    follows: BoundedMap<String, (), WORKERS>,
    /// Its buffers, which go with the tab.
    log: Weak<Mutex<LogState>>,
    workers: Weak<Mutex<WorkerConsole>>,
}

impl ServiceWorkers {
    /// Lists in `tab` what its service workers log, as `debugger`, attached
    /// to it, announces them: called before it watches them.
    pub(crate) async fn serve(&self, debugger: &Debugger, tab: &FirefoxTab) {
        self.admit(ServedTab::new(debugger, tab)).await;
    }

    async fn admit(&self, tab: ServedTab) {
        let client = tab.debugger.client().clone();
        {
            let mut served = self.served.lock().await;
            served.isolated |= tab.isolated;
            // Not twice, when its debugger was attached before.
            served.forget(std::slice::from_ref(&tab.context));
            served.tabs.push(tab);
        }
        let mut reader = self.reader.lock().unwrap_or_else(PoisonError::into_inner);
        if !reader.is_running() {
            let mut started = ListenerHandles::default();
            // Subscribed here: the watcher announces the workers right away.
            let packets = client.subscribe();
            let reading = read_packets(client, packets, self.served.clone());
            started.push(tokio::spawn(reading));
            *reader = started;
        }
    }

    /// Has the watcher of each tab follow its service workers again, now
    /// that the tabs of `closed`, BiDi contexts, are gone: one of them may
    /// have been the one that heard a worker. Unwatched first: a watch of
    /// workers already watched sends nothing. They are announced again, and
    /// what they send again is listed once.
    pub(crate) async fn follow_again(&self, closed: &[String]) {
        let others: Vec<Debugger> = {
            let mut served = self.served.lock().await;
            served.forget(closed);
            served.tabs.iter().map(|t| t.debugger.clone()).collect()
        };
        for debugger in others {
            let again = match debugger.unwatch_service_workers() {
                Ok(()) => debugger.watch_service_workers().await,
                Err(error) => Err(error),
            };
            if let Err(error) = again {
                tracing::debug!(%error, "watching the service workers again failed");
            }
        }
    }
}

impl ServedTab {
    fn new(debugger: &Debugger, tab: &FirefoxTab) -> Self {
        Self {
            debugger: debugger.clone(),
            watcher: debugger.watcher().to_string(),
            context: tab.tab.context_id().to_string(),
            isolated: tab.user_context.is_some(),
            container: tab.user_context.is_none().then_some(OWN),
            origin: None,
            follows: BoundedMap::default(),
            log: Arc::downgrade(&tab.log),
            workers: Arc::downgrade(&tab.workers),
        }
    }

    /// Whether what `worker` logs is this tab's: it follows it, and shows a
    /// document of its origin.
    fn lists(&self, worker: &Running) -> bool {
        self.follows.contains_key(&worker.id)
            && self.origin.as_ref().is_none_or(|own| *own == worker.origin)
    }

    /// Puts `resources`, console messages of `worker`, in the tab's log.
    async fn list(&self, worker: Worker<'_>, resources: &[Value]) {
        let (Some(log), Some(workers)) = (self.log.upgrade(), self.workers.upgrade()) else {
            return;
        };
        let messages: Vec<_> = {
            let mut workers = workers.lock().await;
            let listed = resources.iter().filter_map(|r| workers.message(worker, r));
            listed.collect()
        };
        let mut log = log.lock().await;
        for message in messages {
            log.push_deduplicated(message);
        }
    }
}

/// Reads every packet of the debuggers' connection, in order.
async fn read_packets(
    client: RdpClient,
    mut packets: Receiver<RdpPacket>,
    served: Arc<Mutex<Served>>,
) {
    loop {
        match packets.recv().await {
            Ok(packet) => served.lock().await.on_packet(&client, &packet).await,
            Err(RecvError::Lagged(skipped)) => {
                tracing::warn!(skipped, "service worker console events lost");
            }
            Err(RecvError::Closed) => break,
        }
    }
}

impl Served {
    /// Forgets the tabs showing `contexts`, and those closed since.
    fn forget(&mut self, contexts: &[String]) {
        self.tabs
            .retain(|tab| tab.log.strong_count() > 0 && !contexts.contains(&tab.context));
    }

    async fn on_packet(&mut self, client: &RdpClient, packet: &RdpPacket) {
        let Some(from) = packet.from.as_deref() else {
            return;
        };
        match packet.r#type.as_deref() {
            Some("target-available-form") => {
                if let Some(url) = super::watch::top_level_document(packet) {
                    let tabs = self.tabs.iter_mut().filter(|t| t.watcher == from);
                    tabs.for_each(|tab| tab.origin = Some(origin_of(url)));
                } else if let Some(worker) =
                    WorkerTarget::from_form(&packet.body).filter(WorkerTarget::is_service_worker)
                {
                    self.on_worker(client, from, worker).await;
                }
            }
            Some("resources-available-array") => self.on_console(from, packet).await,
            _ => {}
        }
    }

    /// The watcher `watcher` announces `worker`: its tab follows it, unless
    /// it is another visitor's. Whose it is when Firefox does not say, it is
    /// followed: its messages would be lost.
    async fn on_worker(&mut self, client: &RdpClient, watcher: &str, worker: WorkerTarget) {
        let id = worker.id.unwrap_or_else(|| worker.actor.clone());
        let origin = origin_of(worker.url.as_deref().unwrap_or_default());
        let running = Running {
            id: id.clone(),
            origin,
        };
        self.workers.insert(worker.actor, running);
        let container = match self.isolated {
            true => self.container_of(client, &id).await,
            false => None,
        };
        for tab in self.tabs.iter_mut().filter(|t| t.watcher == watcher) {
            let anothers = match container {
                Some(container) => {
                    let console = &mut self.parent_console;
                    tab.is_apart_from(client, console, container).await
                }
                None => false,
            };
            if !anothers {
                tab.follows.insert(id.clone(), ());
            }
        }
    }

    /// The console messages the service worker with target actor `actor`
    /// logged, or logged before, are every tab's that lists it.
    async fn on_console(&self, actor: &str, packet: &RdpPacket) {
        let Some(running) = self.workers.get(actor) else {
            return;
        };
        let resources = parse_resources(packet, super::watch::CONSOLE_MESSAGE);
        let worker = Worker {
            actor,
            id: &running.id,
            service: true,
        };
        for tab in self.tabs.iter().filter(|tab| tab.lists(running)) {
            tab.list(worker, &resources).await;
        }
    }

    /// The container of the worker `id`, asked of Firefox once.
    async fn container_of(&mut self, client: &RdpClient, id: &str) -> Option<u64> {
        if let Some(known) = self.containers.get(id) {
            return Some(*known);
        }
        let asked = client.request("root", "listServiceWorkerRegistrations", json!({}));
        let reply = tokio::time::timeout(LOOKUP, asked).await.ok()?.ok()?;
        let container = container_in(&reply.body, id)?;
        self.containers.insert(id.to_string(), container);
        Some(container)
    }
}

impl ServedTab {
    /// Whether the tab is not of `container`: another visitor's. Its own is
    /// asked for on `parent`, Firefox's parent process' console.
    async fn is_apart_from(
        &mut self,
        client: &RdpClient,
        parent: &mut Option<String>,
        container: u64,
    ) -> bool {
        if self.isolated && container == OWN {
            return true;
        }
        if self.container.is_none() {
            let asked = user_context_id(client, parent, &self.context);
            self.container = tokio::time::timeout(LOOKUP, asked).await.ok().flatten();
        }
        self.container.is_some_and(|own| own != container)
    }
}

/// The origin of `url` (of a script or a document).
fn origin_of(url: &str) -> String {
    url::Url::parse(url)
        .map(|url| url.origin().ascii_serialization())
        .unwrap_or_default()
}

/// The container of the worker `id` in a `listServiceWorkerRegistrations`
/// reply, whatever its state; `None` when it is not there.
fn container_in(reply: &Value, id: &str) -> Option<u64> {
    const STATES: [&str; 4] = [
        "activeWorker",
        "waitingWorker",
        "installingWorker",
        "evaluatingWorker",
    ];
    let registrations = reply["registrations"].as_array()?.iter();
    let mut workers = registrations.flat_map(|r| STATES.map(|state| &r[state]));
    let worker = workers.find(|worker| str_field(worker, "id") == Some(id))?;
    str_field(worker, "origin").map(container_of_origin)
}

/// The container an origin of Firefox's names in its suffix
/// (`http://a.test^userContextId=6&partitionKey=…`): [`OWN`] without one.
fn container_of_origin(origin: &str) -> u64 {
    let suffix = origin.split_once('^').map_or("", |(_, suffix)| suffix);
    let named = suffix
        .split('&')
        .find_map(|attribute| attribute.strip_prefix("userContextId="));
    named.and_then(|id| id.parse().ok()).unwrap_or(OWN)
}

/// Evaluated in Firefox's parent process, where its Remote Agent keeps the
/// BiDi contexts (as `Debugger::attach_to_context` finds a tab): the
/// container of the tab showing `CONTEXT`. BiDi names it by a UUID that RDP
/// never gives.
const USER_CONTEXT_ID: &str = r#"(() => {
  const { NavigableManager } = ChromeUtils.importESModule(
    "chrome://remote/content/shared/NavigableManager.sys.mjs");
  return NavigableManager.getBrowsingContextById(CONTEXT)?.originAttributes.userContextId ?? null;
})()"#;

/// The console actor of Firefox's parent process.
async fn parent_console(client: &RdpClient) -> Option<String> {
    let process = client.request("root", "getProcess", json!({"id": 0})).await;
    let process = process.ok()?.body;
    let descriptor = process["processDescriptor"]["actor"].as_str()?;
    let target = client.request(descriptor, "getTarget", json!({})).await;
    let target = target.ok()?.body;
    str_field(&target["process"], "consoleActor").map(str::to_string)
}

/// The container of the tab showing the BiDi `context`, asked on `parent`,
/// the console [`parent_console`] gives.
async fn user_context_id(
    client: &RdpClient,
    parent: &mut Option<String>,
    context: &str,
) -> Option<u64> {
    if parent.is_none() {
        *parent = parent_console(client).await;
    }
    let console = parent.as_deref()?;
    let text = USER_CONTEXT_ID.replace("CONTEXT", &json!(context).to_string());
    // Subscribed before it is sent: the result comes after the reply.
    let mut results = client.on_actor(console);
    let evaluate = client.request(console, "evaluateJSAsync", json!({"text": text}));
    let asked = evaluate.await.ok()?.body["resultID"].clone();
    while let Some(packet) = results.next().await {
        if let Ok(packet) = packet
            && packet.r#type.as_deref() == Some("evaluationResult")
            && packet.body["resultID"] == asked
        {
            return packet.body["result"].as_u64();
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::super::test_support as ts;
    use super::*;
    use bidi_browser_lite::test_support::MockFirefox;

    /// The logs and consoles a [`ServedTab`] holds weakly.
    type Buffers = (Arc<Mutex<LogState>>, Arc<Mutex<WorkerConsole>>);

    /// An instance's service workers, over a mock whose packets each test
    /// sends as a Firefox with one watcher per tab does.
    struct Instance {
        mock: MockFirefox,
        handler: crate::handler::McpHandler,
        workers: ServiceWorkers,
        debugger: Debugger,
    }

    impl Instance {
        async fn start() -> Self {
            let mock = ts::firefox_with_debugger().await;
            let handler = ts::handler(&mock);
            let session = handler.firefox(None).await.unwrap();
            let browser = session.browser().await.unwrap();
            let rdp = browser.rdp_client().await.unwrap();
            let debugger = Debugger::attach_to_context(&rdp, "ctx-0").await.unwrap();
            Self {
                mock,
                handler,
                workers: ServiceWorkers::default(),
                debugger,
            }
        }

        /// A tab followed by the watcher `watcher`, isolated or not.
        async fn tab(&self, watcher: &str, isolated: bool) -> Buffers {
            let log = Arc::new(Mutex::new(LogState::of_firefox()));
            let console = Arc::new(Mutex::new(WorkerConsole::default()));
            let tab = ServedTab {
                debugger: self.debugger.clone(),
                watcher: watcher.to_string(),
                context: format!("ctx-{watcher}"),
                isolated,
                container: (!isolated).then_some(OWN),
                origin: None,
                follows: BoundedMap::default(),
                log: Arc::downgrade(&log),
                workers: Arc::downgrade(&console),
            };
            self.workers.admit(tab).await;
            (log, console)
        }

        /// Firefox said before that the worker `id` is of `container`.
        async fn know(&self, id: &str, container: u64) {
            let mut served = self.workers.served.lock().await;
            served.containers.insert(id.to_string(), container);
        }

        fn emit(&self, packet: Value) {
            self.mock.rdp().unwrap().emit_packet(packet);
        }

        /// `watcher` announces the worker `id`; its target actor there.
        fn announce(&self, watcher: &str, id: &str) -> String {
            let actor = format!("{watcher}/{id}");
            self.emit(
                json!({"from": watcher, "type": "target-available-form", "target": {
                "actor": actor, "threadActor": "t", "consoleActor": "c", "id": id,
                "targetType": "service_worker", "url": "http://a.test/sw.js"}}),
            );
            actor
        }

        /// The worker `actor` logs `text`, its `stamp`th message.
        fn log(&self, actor: &str, text: &str, stamp: f64) {
            let message = json!({"level": "log", "arguments": [text], "timeStamp": stamp});
            let resources = json!([["console-message", [message]]]);
            self.emit(
                json!({"from": actor, "type": "resources-available-array", "array": resources}),
            );
        }

        /// The tab of `watcher` shows a document at `url`.
        fn shows(&self, watcher: &str, url: &str) {
            let target = json!({"actor": "doc", "isTopLevelTarget": true, "url": url});
            self.emit(json!({"from": watcher, "type": "target-available-form", "target": target}));
        }
    }

    /// What `log` lists, once it lists `last`.
    async fn listed(log: &Mutex<LogState>, last: &str) -> Vec<String> {
        let texts = async || -> Vec<String> {
            let log = log.lock().await;
            log.messages.iter().map(|m| m.text.clone()).collect()
        };
        let deadline = tokio::time::Instant::now() + ts::WAIT;
        while texts().await.last().map(String::as_str) != Some(last) {
            assert!(
                tokio::time::Instant::now() < deadline,
                "{:?}",
                texts().await
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        texts().await
    }

    /// #392: what a service worker logs is listed in every tab it serves,
    /// though only the watcher that followed it last hears it; what it
    /// logged before, sent again to that one, is listed once.
    #[tokio::test]
    async fn every_tab_a_worker_serves_lists_what_it_logs() {
        // Given two tabs whose watchers announced one worker, the second
        // later, hearing again what it logged
        let firefox = Instance::start().await;
        let (first, _console) = firefox.tab("w1", false).await;
        let heard = firefox.announce("w1", "worker");
        firefox.log(&heard, "one", 1.0);
        listed(&first, "one").await;
        let (second, _console) = firefox.tab("w2", false).await;
        let heard = firefox.announce("w2", "worker");
        firefox.log(&heard, "one", 1.0);
        // When the worker logs, heard by the second watcher alone
        firefox.log(&heard, "two", 2.0);
        // Then both list everything, once
        assert_eq!(listed(&first, "two").await, ["one", "two"]);
        assert_eq!(listed(&second, "two").await, ["one", "two"]);
        // And Firefox was not asked whose the worker is: no tab is isolated
        let asked = firefox.mock.rdp().unwrap().requests().into_iter();
        assert_eq!(asked.filter(|r| r.request_type == LIST).count(), 0);
        ts::stop(&firefox.handler).await;
    }

    /// #392: a tab that went to another origin lists nothing the worker of
    /// the one it left logs, though its watcher still hears it, until it is
    /// back; the tab that stays lists all of it.
    #[tokio::test]
    async fn a_tab_elsewhere_does_not_list_a_worker() {
        // Given two tabs of a worker's site, the second hearing it
        let firefox = Instance::start().await;
        let (stays, _console) = firefox.tab("w1", false).await;
        let (goes, _console) = firefox.tab("w2", false).await;
        firefox.announce("w1", "worker");
        let heard = firefox.announce("w2", "worker");
        // When the second goes to another origin and back, the worker
        // logging meanwhile
        firefox.shows("w1", "http://a.test/page");
        firefox.shows("w2", "http://b.test/");
        firefox.log(&heard, "away", 1.0);
        firefox.shows("w2", "http://a.test/other");
        firefox.log(&heard, "back", 2.0);
        // Then it lists what was logged once back
        assert_eq!(listed(&stays, "back").await, ["away", "back"]);
        assert_eq!(listed(&goes, "back").await, ["back"]);
        ts::stop(&firefox.handler).await;
    }

    /// The request that says whose each worker is.
    const LIST: &str = "listServiceWorkerRegistrations";

    /// #392: once a tab is isolated, Firefox is asked whose a worker is, and
    /// the tabs of the others do not list it.
    #[tokio::test]
    async fn firefox_says_whose_a_worker_is() {
        // Given a normal tab, an isolated one, a worker known to be of the
        // profile, and one Firefox says is of container 6
        let firefox = Instance::start().await;
        let (log, _console) = firefox.tab("w1", false).await;
        let _isolated = firefox.tab("w2", true).await;
        firefox.know("own", OWN).await;
        let theirs = json!({"id": "theirs", "origin": "http://a.test^userContextId=6"});
        let reply = json!({"from": "root", "registrations": [{"activeWorker": theirs}]});
        let rdp = firefox.mock.rdp().unwrap();
        rdp.emit_before_reply(LIST, reply);
        // When both are announced to the normal tab, and log
        let theirs = firefox.announce("w1", "theirs");
        let own = firefox.announce("w1", "own");
        firefox.log(&theirs, "of the visitor", 1.0);
        firefox.log(&own, "of the profile", 2.0);
        // Then it lists the profile's alone, Firefox asked once
        assert_eq!(listed(&log, "of the profile").await, ["of the profile"]);
        let asked = rdp.requests().into_iter();
        assert_eq!(asked.filter(|r| r.request_type == LIST).count(), 1);
        ts::stop(&firefox.handler).await;
    }

    /// #392: a worker of another visitor (another container), which Firefox
    /// announces to every tab of the host, is listed in that visitor's tab
    /// alone.
    #[tokio::test]
    async fn a_worker_is_listed_in_the_tabs_of_its_visitor() {
        // Given a normal tab and two isolated ones, in containers 6 and 7,
        // and a worker of the profile's own and one of container 6
        let firefox = Instance::start().await;
        let rdp = firefox.mock.rdp().unwrap();
        let mut tabs = Vec::new();
        for (watcher, container) in [("w1", None), ("w2", Some(6)), ("w3", Some(7))] {
            if let Some(container) = container {
                rdp.map_context(&format!("ctx-{watcher}"), container);
            }
            tabs.push(firefox.tab(watcher, container.is_some()).await);
        }
        firefox.know("own", OWN).await;
        firefox.know("theirs", 6).await;
        // When every watcher announces both, and each logs
        for watcher in ["w1", "w2", "w3"] {
            firefox.announce(watcher, "own");
            firefox.announce(watcher, "theirs");
        }
        firefox.log("w3/own", "of the profile", 1.0);
        firefox.log("w3/theirs", "of the visitor", 2.0);
        // Then each is listed in its visitor's tab alone
        assert_eq!(
            listed(&tabs[1].0, "of the visitor").await,
            ["of the visitor"]
        );
        assert_eq!(
            listed(&tabs[0].0, "of the profile").await,
            ["of the profile"]
        );
        assert!(tabs[2].0.lock().await.messages.is_empty());
        ts::stop(&firefox.handler).await;
    }

    /// #392: the container of a worker is the one its registration's
    /// origin names, whatever state the worker is in.
    #[test]
    fn a_registration_names_the_container_of_its_worker() {
        // Given registrations in several states
        let worker = |id: &str, origin: &str| json!({"id": id, "origin": origin});
        let reply = json!({"registrations": [
            {"activeWorker": worker("a", "http://a.test"), "waitingWorker": worker("b", "http://a.test")},
            {"activeWorker": null, "evaluatingWorker": worker("c", "http://a.test^userContextId=12")},
            {"installingWorker": worker("d", "http://a.test^partitionKey=%28http%2Cb.test%29&userContextId=3")},
        ]});
        // When each worker's container is read, Then it is its origin's
        for (id, container) in [("a", OWN), ("b", OWN), ("c", 12), ("d", 3)] {
            assert_eq!(container_in(&reply, id), Some(container), "{id}");
        }
        assert_eq!(container_in(&reply, "gone"), None);
    }
}
