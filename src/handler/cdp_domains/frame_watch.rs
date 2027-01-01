//! Console, network and debugger of a tab's frames of another origin on
//! Chrome (#36). Such a frame runs in another process, with a target of its
//! own: the tab's session sees neither its console messages, its requests
//! nor its scripts. Each tab auto-attaches to its frames' targets
//! (`Target.setAutoAttach`, each frame paused until released, so its first
//! messages and scripts are kept). For each iframe the server attaches a
//! session of its own, enables `Runtime`, `Log`, `Network`, `Debugger` and
//! `Audits` (its issues, ISSUE-60)
//! there, feeds the tab's buffers and debugger state from it (see
//! `debugger::frames`: its breakpoints set before it runs), has it pause
//! the requests of the tab's mocked routes (#199: the tab's `Fetch` does
//! not see them) and run the tab's init script (#382), and auto-attaches to
//! its own frames, then releases the frame. A dedicated worker reports its console and requests the same
//! way (ISSUE-75), and so does the tab's service worker (#211), released
//! before its domains are enabled. A frame is
//! released on every path, errors included: one left waiting would never
//! run.
//!
//! What a session emulates, Chrome keeps for its frame's whole renderer
//! process (the locale, the time zone, the media) or tab (the position),
//! and takes back as the session ends, whoever else set it. The server's
//! session of a frame would outlive it for seconds (a page kept in the
//! back-forward cache): the frame of the next page was refused its own
//! time zone meanwhile, and lost it then (#411). So it ends as soon as the
//! frame goes ([`OwnSession`]), and the tab and the frames left are sent
//! what the tab emulates again ([`emulate_again`]).

use crate::handler::cdp_domains::cdp_target::CdpTarget;
use crate::handler::cdp_domains::debugger;
use crate::handler::cdp_domains::event_pump::ListenerHandles;
use crate::handler::cdp_domains::log::LogState;
use crate::handler::cdp_domains::network::{FRAME_GONE, NAVIGATED_AWAY};
use crate::handler::cdp_domains::page::leaving;
use crate::handler::init_script::InitScript;
use crate::handler::routes::RouteState;
use crate::handler::{DebuggerState, NetworkState};
use cdp_browser_lite::{BrowserClient, NoParams, Tab, WsResponse};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, PoisonError};
use tokio::sync::{Mutex, Notify};
use tokio_stream::StreamExt;

/// Most frames of another origin watched per tab (ad pages rotate dozens);
/// past it a new frame is released without being watched.
pub(crate) const MAX_WATCHED: usize = 50;

/// The domains enabled on a watched frame's session: `Page` tells when
/// the frame navigates within its origin, keeping its target (#173), and
/// whether it is on its way to a page, when Chrome answers none of the others
/// (`page::leaving`): it goes first.
const FRAME_DOMAINS: [&str; 6] = ["Page", "Runtime", "Log", "Network", "Debugger", "Audits"];

/// The domains enabled on a watched worker's session: not `Log`, whose
/// worker messages the tab already reports (as `info` for `console.log`).
const WORKER_DOMAINS: [&str; 2] = ["Runtime", "Network"];

/// What an auto-attached target is watched as.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Watch {
    /// A frame of another origin: console, network, debugger, its frames.
    Frame,
    /// A dedicated worker: its console and requests (ISSUE-75), and the
    /// workers it starts (#207).
    Worker,
    /// The service worker of the tab's scope: its console and its own
    /// requests (#211). It serves every tab of its scope, each of which
    /// lists them; Chrome stops it when idle and starts it again in the same
    /// sessions, waiting to be let run (see [`release_on_restart`]).
    ServiceWorker,
    /// Not watched (another kind, or past [`MAX_WATCHED`]): only released.
    Released,
}

/// The auto-attach every watched session asks for.
fn auto_attach() -> Value {
    json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true})
}

/// Where a tab's frames report, and how many of them are watched.
#[derive(Clone)]
pub(crate) struct FrameSinks {
    pub(crate) log: Arc<Mutex<LogState>>,
    pub(crate) network: Arc<Mutex<NetworkState>>,
    pub(crate) debugger: Arc<Mutex<DebuggerState>>,
    /// The tab's mocked routes, which its frames answer too.
    pub(crate) routes: Arc<Mutex<RouteState>>,
    /// What the tab emulates, which its frames of another origin get too
    /// (#227: Chrome emulates each target apart).
    pub(crate) emulation: Arc<Mutex<crate::handler::cdp_domains::page::emulate::Emulation>>,
    /// The tab's init script, which its frames of another origin run too
    /// (#382: Chrome runs it in the target it was added to).
    init_script: Arc<Mutex<InitScript>>,
    /// Told as a frame's session ends, with what it emulated.
    frame_gone: Arc<Notify>,
    watched: Arc<AtomicUsize>,
    /// The targets of the watched frames the session lives in, outermost
    /// first (none for the tab): the frames its sockets go with (#167).
    frames: Vec<String>,
    /// Set once the session, a worker's, attached a worker of its own: its
    /// console listener then drops the errors it relays (#217, see
    /// `log::is_relayed`). None for a tab or a frame, which relay none.
    parent: Option<Arc<AtomicBool>>,
}

impl FrameSinks {
    /// The sinks of a tab whose buffers are `log` and `network`, whose
    /// debugger state is `debugger` and whose mocked routes are `routes`.
    pub(crate) fn new(
        log: Arc<Mutex<LogState>>,
        network: Arc<Mutex<NetworkState>>,
        debugger: Arc<Mutex<DebuggerState>>,
        routes: Arc<Mutex<RouteState>>,
    ) -> Self {
        Self {
            log,
            network,
            debugger,
            routes,
            emulation: Arc::default(),
            init_script: Arc::default(),
            frame_gone: Arc::default(),
            watched: Arc::default(),
            frames: Vec::new(),
            parent: None,
        }
    }

    /// These sinks, with the tab's emulation `emulation`.
    pub(crate) fn with_emulation(
        self,
        emulation: Arc<Mutex<crate::handler::cdp_domains::page::emulate::Emulation>>,
    ) -> Self {
        Self { emulation, ..self }
    }

    /// These sinks, with the tab's init script `init_script`.
    pub(crate) fn with_init_script(self, init_script: Arc<Mutex<InitScript>>) -> Self {
        Self {
            init_script,
            ..self
        }
    }

    /// The sinks of the frame `target_id`, nested in this session.
    fn within(&self, target_id: &str) -> Self {
        let mut nested = self.clone();
        nested.frames.push(target_id.to_string());
        nested.parent = None;
        nested
    }

    /// The sinks of a worker of this session, for the workers it starts:
    /// `parent` is set when one attaches.
    fn of_worker(&self, parent: Arc<AtomicBool>) -> Self {
        let mut nested = self.clone();
        nested.parent = Some(parent);
        nested
    }

    /// Takes a place among the [`MAX_WATCHED`] frames, if one is free.
    fn take_place(&self) -> bool {
        let free = |watched: usize| (watched < MAX_WATCHED).then_some(watched + 1);
        self.watched
            .try_update(Ordering::Relaxed, Ordering::Relaxed, free)
            .is_ok()
    }
}

/// Watches the frames of another origin of the tab `session`, feeding
/// `sinks`, and emulates again what one takes with it.
pub(crate) fn start_frame_watcher(session: &Tab, sinks: FrameSinks) -> tokio::task::JoinHandle<()> {
    let again = emulate_again(session.clone(), sinks.clone());
    let watching = watch_targets(session, sinks);
    tokio::spawn(async move {
        tokio::join!(watching, again);
    })
}

/// Watches the targets of `session` (a tab, or a watched frame or worker
/// for those nested in it), feeding `sinks`. The events are subscribed
/// before the auto-attach is asked for: it announces the frames already
/// there at once.
fn watch_targets(session: &Tab, sinks: FrameSinks) -> impl Future<Output = ()> + Send + 'static {
    let events = session.on_domain("Target");
    let session = session.clone();
    async move {
        let _ = session
            .send_raw_command("Target.setAutoAttach", auto_attach())
            .await;
        watch(session, events, sinks).await;
    }
}

/// Each time a frame goes, sends the tab `session` and its frames left what
/// the tab emulates again, which that frame's session took with it (see the
/// module). Without waiting for the replies: a page may be blocked, and
/// `emulate` waits meanwhile, so that what it changes is sent after.
async fn emulate_again(session: Tab, sinks: FrameSinks) {
    loop {
        sinks.frame_gone.notified().await;
        let emulation = sinks.emulation.lock().await;
        let mut commands = emulation.frame_commands();
        commands.retain(|(method, _)| method.starts_with("Emulation."));
        let frames = sinks.debugger.lock().await.debugged_frames();
        for tab in frames.iter().map(|frame| &frame.tab).chain([&session]) {
            for (method, params) in &commands {
                let _ = tab.send_raw_command_no_reply(method, params);
            }
        }
    }
}

/// Handles `session`'s target events: each attached target is set up in a
/// task of its own (the loop never waits, so no event is missed), kept
/// until it detaches, with whether it counts as watched (an iframe within
/// [`MAX_WATCHED`]): only those give their place back.
async fn watch(session: Tab, mut events: cdp_browser_lite::EventFilter, sinks: FrameSinks) {
    let mut frames: HashMap<String, Attached> = HashMap::new();
    while let Some(event) = events.next().await {
        let Ok(event) = event else { continue };
        let params = event.params.unwrap_or_default();
        let Some(auto) = params["sessionId"].as_str().map(str::to_string) else {
            continue;
        };
        match event.method.as_deref() {
            Some("Target.attachedToTarget") => {
                let attached = attach(&session, params, &sinks).await;
                frames.insert(auto, attached);
            }
            Some("Target.detachedFromTarget") => {
                let attached = frames.remove(&auto);
                detached(attached, params["targetId"].as_str(), &sinks).await;
                sinks.frame_gone.notify_one();
            }
            _ => {}
        }
    }
}

/// Forgets the target `target_id`, watched as `attached`, once it detached
/// from the tab, and closes its sockets.
async fn detached(attached: Option<Attached>, target_id: Option<&str>, sinks: &FrameSinks) {
    let mut gone = FRAME_GONE;
    if let Some(attached) = attached {
        // The page left its scope: the worker may go on (#436).
        if attached.kind == Watch::ServiceWorker {
            gone = NAVIGATED_AWAY;
        }
        attached.detach(sinks).await;
    }
    if let Some(target_id) = target_id {
        let frames = sinks.debugger.lock().await.forget_frame_target(target_id);
        for frame in frames {
            // Whoever waits for its page waits no more.
            frame.page.lock().await.leaves = None;
        }
        sinks.routes.lock().await.frames.remove(target_id);
        sinks.init_script.lock().await.ids.remove(target_id);
        let mut network = sinks.network.lock().await;
        network.close_ws_connections_in(target_id, gone);
    }
}

/// An auto-attached target: its setup task (aborted when it detaches),
/// what it is watched as, and its target id.
struct Attached {
    _setup: ListenerHandles,
    kind: Watch,
    target_id: String,
    own: Arc<OwnSession>,
}

/// The session the server attached to a frame, once it did: it ends with
/// the frame, or with what watches it (those of the frames nested in it).
#[derive(Default)]
struct OwnSession(std::sync::Mutex<Option<Tab>>);

impl OwnSession {
    fn session(&self) -> std::sync::MutexGuard<'_, Option<Tab>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Detaches it, without waiting for the reply: what is sent to another
    /// session after this reaches Chrome after it.
    fn end(&self) {
        if let Some(frame) = self.session().take() {
            let ended = json!({"sessionId": frame.session_id()});
            let client = frame.client();
            let _ = client.send_raw_command_no_reply("Target.detachFromTarget", ended);
        }
    }
}

impl Drop for OwnSession {
    fn drop(&mut self) {
        self.end();
    }
}

impl Attached {
    /// Ends the server's session on it, gives back its place and, for a
    /// worker, its console to the tab.
    async fn detach(self, sinks: &FrameSinks) {
        self.own.end();
        if self.kind == Watch::Released {
            return;
        }
        sinks.watched.fetch_sub(1, Ordering::Relaxed);
        if self.kind == Watch::Worker {
            sinks.log.lock().await.forget_worker(&self.target_id);
        }
    }
}

/// What the target `attached` (a `Target.attachedToTarget`) is watched as:
/// an iframe or a dedicated worker within [`MAX_WATCHED`], else released.
fn watch_kind(attached: &Value, sinks: &FrameSinks) -> Watch {
    let kind = match attached["targetInfo"]["type"].as_str() {
        Some("iframe") => Watch::Frame,
        Some("worker") => Watch::Worker,
        Some("service_worker") => Watch::ServiceWorker,
        _ => return Watch::Released,
    };
    match sinks.take_place() {
        true => kind,
        false => Watch::Released,
    }
}

/// Starts the setup of the target `attached` announces.
async fn attach(session: &Tab, attached: Value, sinks: &FrameSinks) -> Attached {
    let kind = watch_kind(&attached, sinks);
    let target_id = attached["targetInfo"]["targetId"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    if kind == Watch::Worker {
        // Before it runs: its first messages come in its session.
        sinks.log.lock().await.watch_worker(&target_id);
    }
    if let (Some("worker"), Some(parent)) = (attached["targetInfo"]["type"].as_str(), &sinks.parent)
    {
        // Watched or not: the session relays its errors from now on.
        parent.store(true, Ordering::Relaxed);
    }
    let mut setup = ListenerHandles::default();
    let own = Arc::new(OwnSession::default());
    let watched = (kind, own.clone());
    let task = frame_setup(session.clone(), attached, watched, sinks.clone());
    setup.push(tokio::spawn(task));
    Attached {
        _setup: setup,
        kind,
        target_id,
        own,
    }
}

/// Sets up the frame `attached` (a `Target.attachedToTarget` of `session`)
/// describes as `kind` says, releases it, then keeps its listeners until
/// aborted. Other targets (other kinds, past [`MAX_WATCHED`]) are only
/// released. A frame's session is kept in `own`.
async fn frame_setup(
    session: Tab,
    attached: Value,
    (kind, own): (Watch, Arc<OwnSession>),
    sinks: FrameSinks,
) {
    let auto = attached["sessionId"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let mut listeners = ListenerHandles::default();
    let mut released = false;
    if let Some(target_id) = attached["targetInfo"]["targetId"].as_str() {
        listeners = match kind {
            Watch::Frame => watch_frame(&session, target_id, sinks, &own).await,
            Watch::Worker => watch_worker(&session, target_id, sinks).await,
            Watch::ServiceWorker => {
                released = true;
                watch_service_worker(&session, target_id, sinks, &auto).await
            }
            Watch::Released => listeners,
        };
    }
    if !released {
        release(&session, &auto).await;
    }
    // Held until the frame detaches (the task is aborted then).
    let _listeners = listeners;
    std::future::pending::<()>().await;
}

/// Attaches a session of its own to frame `target_id`, enables its
/// domains and starts its listeners (console, network, debugger, nested
/// frames); its debugger is ready (pauses, breakpoints) before it runs.
/// The session is kept in `own`.
async fn watch_frame(
    session: &Tab,
    target_id: &str,
    sinks: FrameSinks,
    own: &OwnSession,
) -> ListenerHandles {
    let mut listeners = ListenerHandles::default();
    let browser = BrowserClient::from_client(session.client().clone());
    let Ok(frame) = browser.attach(target_id).await else {
        return listeners;
    };
    *own.session() = Some(frame.clone());
    let target = CdpTarget::tab(frame.clone());
    let sinks = sinks.within(target_id);
    // Subscribed before the domains are enabled: nothing is missed.
    listeners.absorb(crate::handler::cdp_domains::log::start_frame_log_listener(
        &target,
        sinks.log.clone(),
    ));
    listeners.push(
        crate::handler::cdp_domains::network::start_frame_network_listener(
            &target,
            sinks.network.clone(),
            frame.session_id().to_string(),
            sinks.frames.clone(),
        ),
    );
    let session = frame.session_id().to_string();
    let page = {
        let mut state = sinks.debugger.lock().await;
        state.register_frame(target_id, frame.clone()).page
    };
    listeners.push(leaving::watch_frame(&target, target_id, page));
    let state = sinks.debugger.clone();
    let watch = debugger::start_debugger_listener_in(&target, state, Some(session));
    listeners.push(watch);
    for domain in FRAME_DOMAINS {
        let _ = frame
            .send_raw_command(&format!("{domain}.enable"), NoParams)
            .await;
    }
    debugger::frames::prepare_frame(&frame, &sinks.debugger).await;
    // Held while sent: a call to emulate at once reaches the frame after.
    let emulation = sinks.emulation.lock().await;
    for (method, params) in emulation.frame_commands() {
        let _ = frame.send_raw_command(method, params).await;
    }
    drop(emulation);
    let init_script = crate::handler::cdp_domains::page::init_script::watch_frame;
    init_script(&sinks.init_script, target_id, &target).await;
    let routes = crate::handler::cdp_domains::fetch::mock_route::watch_frame;
    routes(&sinks.routes, target_id, target).await;
    listeners.push(tokio::spawn(watch_targets(&frame, sinks)));
    listeners
}

/// Attaches a session of its own to worker `target_id`, starts its console
/// and network listeners, then enables its domains (ISSUE-75: Chrome's tab
/// session sees neither its requests nor its console levels).
async fn watch_worker(session: &Tab, target_id: &str, sinks: FrameSinks) -> ListenerHandles {
    let mut listeners = ListenerHandles::default();
    let browser = BrowserClient::from_client(session.client().clone());
    let Ok(worker) = browser.attach(target_id).await else {
        return listeners;
    };
    let target = CdpTarget::tab(worker.clone());
    let parent = Arc::new(AtomicBool::new(false));
    let feed = crate::handler::cdp_domains::log::Feed::Worker(parent.clone());
    // Subscribed before the domains are enabled: nothing is missed.
    let log = crate::handler::cdp_domains::log::start_worker_log_listener;
    listeners.absorb(log(&target, sinks.log.clone(), feed));
    listeners.push(
        crate::handler::cdp_domains::network::start_frame_network_listener(
            &target,
            sinks.network.clone(),
            worker.session_id().to_string(),
            sinks.frames.clone(),
        ),
    );
    for domain in WORKER_DOMAINS {
        let _ = worker
            .send_raw_command(&format!("{domain}.enable"), NoParams)
            .await;
    }
    // The workers it starts: the tab's `Log` copies their messages under
    // its own id, dropped as its own (#207), so they report in their own
    // sessions (one past `MAX_WATCHED` is not heard).
    listeners.push(tokio::spawn(watch_targets(
        &worker,
        sinks.of_worker(parent),
    )));
    listeners
}

/// Attaches a session of its own to the service worker `target_id` and
/// starts its console and network listeners (#211: the tab's sessions see
/// neither). Its `Network` is enabled without waiting for the reply, then
/// it is let run (it waits in the tab's auto-attached session `auto`),
/// then its `Runtime` is enabled, which replays the messages it logged
/// meanwhile. Measured on Chrome 158: a service worker whose second session
/// had a command answered while it waited never ran, and one whose
/// `Network` was enabled after it ran had its first requests (its install
/// handler's) unseen. Released on every path.
async fn watch_service_worker(
    session: &Tab,
    target_id: &str,
    sinks: FrameSinks,
    auto: &str,
) -> ListenerHandles {
    let mut listeners = ListenerHandles::default();
    let browser = BrowserClient::from_client(session.client().clone());
    let Ok(worker) = browser.attach(target_id).await else {
        release(session, auto).await;
        return listeners;
    };
    let target = CdpTarget::tab(worker.clone());
    let log = crate::handler::cdp_domains::log::start_worker_log_listener;
    let feed = crate::handler::cdp_domains::log::Feed::ServiceWorker;
    listeners.absorb(log(&target, sinks.log.clone(), feed));
    let network = crate::handler::cdp_domains::network::start_service_worker_network_listener;
    let worker_session = worker.session_id().to_string();
    listeners.push(network(&target, sinks.network.clone(), worker_session));
    listeners.push(release_on_restart(&target, &worker));
    let _ = worker.send_raw_command_no_reply("Network.enable", NoParams);
    release(session, auto).await;
    let _ = worker.send_raw_command("Runtime.enable", NoParams).await;
    // The tab's routes answer its own requests too (the tab's `Fetch`
    // does not see them), from when it runs.
    let routes = crate::handler::cdp_domains::fetch::mock_route::watch_frame;
    routes(&sinks.routes, target_id, target).await;
    listeners
}

/// Lets the service worker of the session `worker` run each time Chrome
/// starts it again (#214). Chrome stops an idle service worker and starts
/// it for the next event, keeping its target and the sessions attached to
/// it: no `Target.attachedToTarget` comes, only
/// `Inspector.targetReloadedAfterCrash` in each session, and the worker
/// waits for the debugger again, as the tab's auto-attach asks of every
/// target. Left waiting, it answered none of the page's requests. Its
/// domains stay enabled across the restart.
fn release_on_restart(target: &CdpTarget, worker: &Tab) -> tokio::task::JoinHandle<()> {
    let worker = worker.clone();
    use crate::handler::cdp_domains::event_pump::spawn_domain_listener;
    spawn_domain_listener(target, "Inspector", move |event| {
        let worker = worker.clone();
        async move {
            if event.method.as_deref() == Some("Inspector.targetReloadedAfterCrash") {
                let run = "Runtime.runIfWaitingForDebugger";
                let _ = worker.send_raw_command(run, NoParams).await;
            }
        }
    })
}

/// Lets the frame of the auto-attached session `auto` run.
async fn release(session: &Tab, auto: &str) -> Option<WsResponse> {
    session
        .client()
        .send_raw_command_to_session(auto, "Runtime.runIfWaitingForDebugger", json!({}))
        .await
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::cdp_domains::tests::spawn_recording_mock;
    use cdp_browser_lite::test_support::mock_devtools::MockDevTools;

    /// The session id of the last command `method` the mock received.
    fn session_of(
        mock: &cdp_browser_lite::test_support::mock_devtools::MockDevTools,
        method: &str,
    ) -> Vec<Option<String>> {
        mock.commands_named(method)
            .into_iter()
            .map(|c| c.session_id)
            .collect()
    }

    /// Waits (at most 2 s) until `done` holds.
    async fn eventually(done: impl Fn() -> bool) {
        for _ in 0..200 {
            if done() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    /// A watched tab of the mock, its sinks and the attached tab session.
    struct Watched {
        mock: &'static cdp_browser_lite::test_support::mock_devtools::MockDevTools,
        tab: Tab,
        sinks: FrameSinks,
        _watcher: tokio::task::JoinHandle<()>,
    }

    /// A tab watching its frames, once it asked for the auto-attach.
    async fn watched_tab() -> Watched {
        let mock = spawn_recording_mock().await;
        let address = format!("127.0.0.1:{}", mock.http_port);
        let browser = BrowserClient::connect(&address, std::time::Duration::from_secs(2))
            .await
            .unwrap();
        let tab = browser.attach("T-tab-1").await.unwrap();
        let sinks = FrameSinks::new(
            Arc::default(),
            Arc::default(),
            Arc::default(),
            Arc::default(),
        );
        let _watcher = start_frame_watcher(&tab, sinks.clone());
        eventually(|| !mock.commands_named("Target.setAutoAttach").is_empty()).await;
        Watched {
            mock,
            tab,
            sinks,
            _watcher,
        }
    }

    /// Attaches an auto-attached target of `kind` to the watched tab.
    fn attach(watched: &Watched, auto: &str, kind: &str) {
        let info = json!({"targetId": format!("T-{kind}"), "type": kind, "url": "http://b/"});
        let params = json!({"sessionId": auto, "targetInfo": info, "waitingForDebugger": true});
        let tab = Some(watched.tab.session_id());
        watched.mock.emit("Target.attachedToTarget", params, tab);
    }

    /// The session the server attached to a watched iframe, once enabled.
    async fn frame_session(watched: &Watched) -> String {
        eventually(|| !watched.mock.commands_named("Network.enable").is_empty()).await;
        session_of(watched.mock, "Network.enable")
            .pop()
            .flatten()
            .unwrap()
    }

    /// ISSUE-36: a frame of another origin is attached, its domains are
    /// enabled, it is released, and its console messages reach the tab's
    /// buffer; a worker is watched too (ISSUE-75).
    #[tokio::test]
    async fn frames_of_another_origin_feed_the_tab() {
        // Given a tab watching its frames
        let watched = watched_tab().await;
        let (mock, sinks) = (watched.mock, &watched.sinks);
        let tab = watched.tab.session_id().to_string();
        assert_eq!(
            session_of(mock, "Target.setAutoAttach"),
            [Some(tab.clone())]
        );
        // When an iframe and a worker attach
        attach(&watched, "AUTO-F", "iframe");
        attach(&watched, "AUTO-W", "worker");
        eventually(|| mock.commands_named("Runtime.runIfWaitingForDebugger").len() == 2).await;
        // Then both are released and attached
        let released = session_of(mock, "Runtime.runIfWaitingForDebugger");
        assert!(released.contains(&Some("AUTO-F".into())), "{released:?}");
        assert!(released.contains(&Some("AUTO-W".into())), "{released:?}");
        let attached = mock.commands_named("Target.attachToTarget");
        assert_eq!(
            attached.len(),
            3,
            "the tab, the iframe and the worker: {attached:?}"
        );
        let frame = mock
            .commands_named("Debugger.enable")
            .into_iter()
            .find_map(|c| c.session_id)
            .unwrap();
        assert_ne!(frame, tab);
        // And the frame's console messages land in the tab's buffer
        let logged = json!({"type": "log", "args": [{"type": "string", "value": "inner log"}], "timestamp": 1.0});
        mock.emit("Runtime.consoleAPICalled", logged, Some(&frame));
        eventually(|| {
            sinks
                .log
                .try_lock()
                .is_ok_and(|log| log.messages.len() == 1)
        })
        .await;
        assert_eq!(sinks.log.lock().await.messages[0].text, "inner log");
        assert_eq!(sinks.watched.load(Ordering::Relaxed), 2);
        // When the worker detaches, then another iframe attaches
        let worker_gone = json!({"sessionId": "AUTO-W", "targetId": "T-worker"});
        mock.emit("Target.detachedFromTarget", worker_gone, Some(&tab));
        attach(&watched, "AUTO-G", "iframe");
        eventually(|| mock.commands_named("Runtime.runIfWaitingForDebugger").len() == 3).await;
        // Then both iframes are counted (the worker gave its place back)
        eventually(|| sinks.watched.load(Ordering::Relaxed) == 2).await;
        assert_eq!(sinks.watched.load(Ordering::Relaxed), 2);
        // When a frame detaches, it is no longer counted
        let gone = json!({"sessionId": "AUTO-F", "targetId": "T-iframe"});
        mock.emit("Target.detachedFromTarget", gone, Some(&tab));
        eventually(|| sinks.watched.load(Ordering::Relaxed) == 1).await;
        assert_eq!(sinks.watched.load(Ordering::Relaxed), 1);
    }

    /// #442: a frame of another origin tells in its own session that it is on
    /// its way to another page, from the first of its domains on; one that goes
    /// is on its way no more.
    #[tokio::test]
    async fn a_frame_tells_that_it_is_on_its_way() {
        // Given a watched frame
        let watched = watched_tab().await;
        attach(&watched, "AUTO-F", "iframe");
        let session = frame_session(&watched).await;
        let (mock, sinks) = (watched.mock, &watched.sinks);
        assert_eq!(session_of(mock, "Page.enable"), [Some(session.clone())]);
        let enabled = mock.commands().into_iter().map(|c| c.method);
        let enabled: Vec<String> = enabled.filter(|m| m.ends_with(".enable")).collect();
        assert_eq!(enabled[0], "Page.enable", "{enabled:?}");
        let page = sinks.debugger.lock().await.debugged_frames()[0]
            .page
            .clone();
        let note = || page.try_lock().ok()?.leaves.as_ref().map(|l| l.note());
        // When it leaves for a server, then its target goes
        let away = json!({"frameId": "T-iframe", "url": "http://pay.test/", "navigationType": "differentDocument"});
        mock.emit("Page.frameStartedNavigating", away, Some(&session));
        eventually(|| note().is_some()).await;
        let told = note().unwrap();
        let gone = json!({"sessionId": "AUTO-F", "targetId": "T-iframe"});
        let tab = Some(watched.tab.session_id());
        mock.emit("Target.detachedFromTarget", gone, tab);
        // Then both are known
        assert!(told.starts_with("The frame is on its way to http://pay.test/, which"));
        eventually(|| note().is_none()).await;
        assert_eq!(page.lock().await.leaves, None);
    }

    /// #227: a frame of another origin gets what the tab emulates (but
    /// its viewport) before it runs: Chrome emulates each target apart.
    #[tokio::test]
    async fn frames_of_another_origin_get_the_tabs_emulation() {
        // Given a tab emulating a user agent, watching its frames
        let watched = watched_tab().await;
        let (mock, sinks) = (watched.mock, &watched.sinks);
        let args =
            serde_json::from_value(json!({"user_agent": "QA-UA", "width": 400, "height": 300}));
        let args: crate::handler::cdp_domains::page::emulate::EmulateTool = args.unwrap();
        let emulated = sinks.emulation.lock().await.merged(&args);
        *sinks.emulation.lock().await = emulated;
        // When an iframe attaches
        attach(&watched, "AUTO-F", "iframe");
        let frame = frame_session(&watched).await;
        eventually(|| {
            !mock
                .commands_named("Runtime.runIfWaitingForDebugger")
                .is_empty()
        })
        .await;
        // Then it got the user agent in its session before it ran, not the viewport
        let order: Vec<(String, Option<String>)> = mock
            .commands()
            .into_iter()
            .filter(|c| {
                c.method.starts_with("Emulation.") || c.method == "Runtime.runIfWaitingForDebugger"
            })
            .map(|c| (c.method, c.session_id))
            .collect();
        let step = |method: &str, session: &str| (method.to_string(), Some(session.to_string()));
        assert_eq!(
            order,
            [
                step("Emulation.setUserAgentOverride", &frame),
                step("Runtime.runIfWaitingForDebugger", "AUTO-F"),
            ]
        );
    }

    /// The debugger commands the mock got in `frame`'s session, and the
    /// releases, in order.
    fn readied_in(mock: &MockDevTools, frame: &str) -> Vec<String> {
        let release = "Runtime.runIfWaitingForDebugger";
        mock.commands()
            .into_iter()
            .filter(|c| c.session_id.as_deref() == Some(frame) || c.method == release)
            .map(|c| c.method)
            .filter(|m| m.starts_with("Debugger.") || m == release)
            .collect()
    }

    /// A worker attached to the watched tab, once released: its session.
    async fn attached_worker(watched: &Watched) -> String {
        attach(watched, "AUTO-W", "worker");
        let mock = watched.mock;
        eventually(|| {
            !mock
                .commands_named("Runtime.runIfWaitingForDebugger")
                .is_empty()
        })
        .await;
        frame_session(watched).await
    }

    /// ISSUE-75: a dedicated worker is attached too: its `Runtime` and
    /// `Network` are enabled in its own session (not `Log`: the tab already
    /// reports its console there), it is released, and its console messages
    /// and requests reach the tab's buffers; the tab's log skips its copies.
    /// #207: it auto-attaches to the workers it starts, whose copies the
    /// tab's log names by its id.
    #[tokio::test]
    async fn workers_feed_the_tab() {
        // Given a tab watching its frames, When a worker attaches
        let watched = watched_tab().await;
        let worker = attached_worker(&watched).await;
        let (mock, sinks) = (watched.mock, &watched.sinks);
        // Then it was readied in its own session, watching its workers
        let readied = || -> Vec<String> {
            mock.commands()
                .into_iter()
                .filter(|c| c.session_id.as_deref() == Some(worker.as_str()))
                .map(|c| c.method)
                .collect()
        };
        eventually(|| readied().len() == 3).await;
        assert_eq!(
            readied(),
            ["Runtime.enable", "Network.enable", "Target.setAutoAttach"]
        );
        assert!(sinks.log.lock().await.watches_worker("T-worker"));
        // And its console messages and requests reach the tab's buffers
        let logged = json!({"type": "log", "args": [{"type": "string", "value": "worker log"}], "timestamp": 1.0});
        mock.emit("Runtime.consoleAPICalled", logged, Some(&worker));
        let sent = json!({"requestId": "W1", "request": {"url": "http://b/api", "method": "GET", "headers": {}}, "type": "Fetch"});
        mock.emit("Network.requestWillBeSent", sent, Some(&worker));
        eventually(|| {
            sinks
                .log
                .try_lock()
                .is_ok_and(|log| log.messages.len() == 1)
        })
        .await;
        let message = sinks.log.lock().await.messages[0].clone();
        assert_eq!(
            (message.level.as_str(), message.text.as_str()),
            ("log", "worker log")
        );
        eventually(|| {
            sinks
                .network
                .try_lock()
                .is_ok_and(|n| n.known_ids().contains("W1"))
        })
        .await;
        assert!(sinks.network.lock().await.known_ids().contains("W1"));
    }

    /// A service worker attached to the watched tab, once readied: its
    /// session.
    async fn attached_service_worker(watched: &Watched) -> String {
        attach(watched, "AUTO-S", "service_worker");
        let mock = watched.mock;
        eventually(|| !mock.commands_named("Runtime.enable").is_empty()).await;
        frame_session(watched).await
    }

    /// #211: the tab's service worker is attached in a session of its own,
    /// its `Network` enabled before it is released (its first requests are
    /// seen) and its `Runtime` after (a command answered while it waits
    /// kept it from running); it holds a place among the watched targets.
    #[tokio::test]
    async fn service_workers_are_readied_then_released() {
        // Given a tab watching its targets, When its service worker attaches
        let watched = watched_tab().await;
        let worker = attached_service_worker(&watched).await;
        // Then its network was enabled, it was released, then its runtime
        let order: Vec<(String, Option<String>)> = watched
            .mock
            .commands()
            .into_iter()
            .filter(|c| {
                c.method == "Runtime.runIfWaitingForDebugger"
                    || c.session_id.as_deref() == Some(worker.as_str())
            })
            .map(|c| (c.method, c.session_id))
            .collect();
        let step = |method: &str, session: &str| (method.to_string(), Some(session.to_string()));
        assert_eq!(
            order,
            [
                step("Network.enable", &worker),
                step("Runtime.runIfWaitingForDebugger", "AUTO-S"),
                step("Runtime.enable", &worker),
            ]
        );
        assert_eq!(watched.sinks.watched.load(Ordering::Relaxed), 1);
    }

    /// #214: a service worker Chrome starts again (its sessions kept, no
    /// new attach) waits for the debugger again: it is let run in its own
    /// session, each time.
    #[tokio::test]
    async fn a_restarted_service_worker_is_released() {
        // Given a tab watching its service worker
        let watched = watched_tab().await;
        let worker = attached_service_worker(&watched).await;
        let mock = watched.mock;
        let released = || {
            session_of(mock, "Runtime.runIfWaitingForDebugger")
                .into_iter()
                .filter(|session| session.as_deref() == Some(worker.as_str()))
                .count()
        };
        assert_eq!(released(), 0);
        // When Chrome stops it and starts it again, twice
        for restarts in 1..=2 {
            mock.emit("Inspector.targetCrashed", json!({}), Some(&worker));
            mock.emit(
                "Inspector.targetReloadedAfterCrash",
                json!({}),
                Some(&worker),
            );
            eventually(|| released() == restarts).await;
            // Then it is let run in its own session
            assert_eq!(released(), restarts);
        }
    }

    /// #217: a worker that started a worker of its own relays that
    /// worker's uncaught errors (an exception with no thrown value): the
    /// worker that threw lists them, the relay is dropped; the worker's
    /// own errors are kept, and so is its `throw null` while it has
    /// started none.
    #[tokio::test]
    async fn a_worker_does_not_list_the_errors_of_its_workers() {
        // Given a tab watching a worker
        let watched = watched_tab().await;
        let worker = attached_worker(&watched).await;
        let (mock, sinks) = (watched.mock, &watched.sinks);
        let thrown = |exception: Value, at: f64| {
            let details = json!({"text": "Uncaught", "url": "http://b/inner.js", "lineNumber": 0, "exception": exception});
            json!({"timestamp": at, "exceptionDetails": details})
        };
        let null = json!({"type": "object", "subtype": "null", "value": null});
        let texts = || {
            let log = sinks.log.try_lock().ok()?;
            Some(
                log.messages
                    .iter()
                    .map(|m| m.text.clone())
                    .collect::<Vec<_>>(),
            )
        };
        // When it throws null itself
        mock.emit(
            "Runtime.exceptionThrown",
            thrown(null.clone(), 1.0),
            Some(&worker),
        );
        eventually(|| texts().is_some_and(|texts| texts.len() == 1)).await;
        // And then starts a worker, whose error it relays, then throws its own
        let info = json!({"targetId": "T-inner", "type": "worker", "url": "http://b/inner.js"});
        let attached =
            json!({"sessionId": "AUTO-I", "targetInfo": info, "waitingForDebugger": true});
        mock.emit("Target.attachedToTarget", attached, Some(&worker));
        let released = || session_of(mock, "Runtime.runIfWaitingForDebugger");
        eventually(|| released().contains(&Some("AUTO-I".into()))).await;
        mock.emit("Runtime.exceptionThrown", thrown(null, 2.0), Some(&worker));
        let own = json!({"type": "object", "subtype": "error", "description": "Error: outer"});
        mock.emit("Runtime.exceptionThrown", thrown(own, 3.0), Some(&worker));
        eventually(|| texts().is_some_and(|texts| texts.len() == 2)).await;
        // Then only its own are listed
        assert_eq!(texts().unwrap(), ["null", "Error: outer"]);
    }

    /// #211: the service worker's console messages and its own requests
    /// reach the tab's buffers, marked as its, but not the request of its
    /// own script, which its session never sees answered.
    #[tokio::test]
    async fn service_workers_feed_the_tab() {
        // Given a tab watching its service worker
        let watched = watched_tab().await;
        let worker = attached_service_worker(&watched).await;
        let (mock, sinks) = (watched.mock, &watched.sinks);
        // When it logs, requests its script (its target id) and an API
        let logged = json!({"type": "error", "args": [{"type": "string", "value": "install failed"}], "timestamp": 1.0});
        mock.emit("Runtime.consoleAPICalled", logged, Some(&worker));
        let sent = |id: &str| json!({"requestId": id, "request": {"url": "http://b/x", "method": "GET", "headers": {}}, "type": "Other"});
        for id in ["T-service_worker", "S1"] {
            mock.emit("Network.requestWillBeSent", sent(id), Some(&worker));
        }
        // Then the message and the API request are the tab's, marked
        let ours = |kind: Option<&str>| kind == Some(crate::handler::SERVICE_WORKER);
        let message = |m: &crate::handler::cdp_domains::log::ConsoleMessage| {
            ours(m.target_type.as_deref()) && m.text == "install failed"
        };
        let marked = || {
            let log = sinks.log.try_lock();
            let log = log.is_ok_and(|log| log.messages.front().is_some_and(message));
            let mut network = sinks.network.try_lock();
            let request = network.as_mut().ok().and_then(|n| {
                let found = n.find_request_mut("S1")?;
                Some(ours(found.target_type.as_deref()))
            });
            log && request == Some(true)
        };
        eventually(marked).await;
        assert!(marked());
        // And its script's request is not listed
        let known = sinks.network.lock().await.known_ids();
        assert!(!known.contains("T-service_worker"), "{known:?}");
    }

    /// #436: the socket of the service worker is closed once the tab leaves
    /// the worker, which nothing tells of from then on, and not before.
    #[tokio::test]
    async fn a_service_workers_socket_is_closed_as_the_tab_leaves_it() {
        // Given a tab whose service worker has an open socket
        let watched = watched_tab().await;
        let worker = attached_service_worker(&watched).await;
        let (mock, sinks) = (watched.mock, &watched.sinks);
        let created = json!({"requestId": "WS1", "url": "ws://a/worker"});
        mock.emit("Network.webSocketCreated", created, Some(&worker));
        let reason = || {
            let network = sinks.network.try_lock().ok()?;
            let socket = network.ws_connections.get("WS1")?;
            Some(socket.close_reason.clone())
        };
        eventually(|| reason().is_some()).await;
        assert_eq!(reason(), Some(None));
        // When its target detaches from the tab
        let gone = json!({"sessionId": "AUTO-S", "targetId": "T-service_worker"});
        let tab = Some(watched.tab.session_id());
        mock.emit("Target.detachedFromTarget", gone, tab);
        // Then its socket is closed, as the page navigated away
        let left = || reason().flatten().as_deref() == Some(NAVIGATED_AWAY);
        eventually(left).await;
        assert!(left(), "{:?}", reason());
    }

    /// #199, #200: a frame of another origin pauses the requests the tab's
    /// routes match in its own session (the tab's does not see them),
    /// before it runs; a request it pauses is fulfilled there, and the
    /// frame is forgotten once it detaches.
    #[tokio::test]
    async fn frames_of_another_origin_answer_the_tabs_routes() {
        // Given a tab with a route, watching its frames
        let watched = watched_tab().await;
        let (mock, sinks) = (watched.mock, &watched.sinks);
        let response = crate::handler::routes::MockResponse {
            status: 200,
            headers: vec![],
            body: "MOCKED".into(),
        };
        sinks.routes.lock().await.add("*/api/*", response).unwrap();
        // When an iframe attaches
        attach(&watched, "AUTO-F", "iframe");
        let frame = frame_session(&watched).await;
        eventually(|| {
            !mock
                .commands_named("Runtime.runIfWaitingForDebugger")
                .is_empty()
        })
        .await;
        // Then its session pauses the route's requests before it runs
        let order: Vec<(String, Option<String>)> = mock
            .commands()
            .into_iter()
            .filter(|c| c.method == "Fetch.enable" || c.method == "Runtime.runIfWaitingForDebugger")
            .map(|c| (c.method, c.session_id))
            .collect();
        assert_eq!(
            order,
            [
                ("Fetch.enable".to_string(), Some(frame.clone())),
                (
                    "Runtime.runIfWaitingForDebugger".to_string(),
                    Some("AUTO-F".to_string())
                ),
            ]
        );
        let enabled = &mock.commands_named("Fetch.enable")[0].params;
        assert_eq!(
            enabled["patterns"],
            json!([{"urlPattern": "*/api/*", "requestStage": "Request"}])
        );
        // And a request it pauses is fulfilled in its session
        let paused = json!({"requestId": "F1", "request": {"url": "http://b/api/x", "method": "GET"},
            "resourceType": "Fetch"});
        mock.emit("Fetch.requestPaused", paused, Some(&frame));
        eventually(|| !mock.commands_named("Fetch.fulfillRequest").is_empty()).await;
        let fulfilled = mock.commands_named("Fetch.fulfillRequest");
        assert_eq!(fulfilled[0].session_id.as_deref(), Some(frame.as_str()));
        assert_eq!(fulfilled[0].params["requestId"], "F1");
        // When it detaches, it is forgotten
        let gone = json!({"sessionId": "AUTO-F", "targetId": "T-iframe"});
        mock.emit(
            "Target.detachedFromTarget",
            gone,
            Some(watched.tab.session_id()),
        );
        eventually(|| {
            sinks
                .routes
                .try_lock()
                .is_ok_and(|routes| routes.frames.is_empty())
        })
        .await;
        assert!(sinks.routes.lock().await.frames.is_empty());
    }

    /// #213 (found by the target matrix): the tab's service worker pauses
    /// the requests the tab's routes match in its own session (the tab's
    /// does not see its own requests), once it runs (a command answered
    /// while it waits kept it from running), and a request it pauses is
    /// fulfilled there.
    #[tokio::test]
    async fn the_service_worker_answers_the_tabs_routes() {
        // Given a tab with a route, watching its targets
        let watched = watched_tab().await;
        let (mock, sinks) = (watched.mock, &watched.sinks);
        let response = crate::handler::routes::MockResponse {
            status: 200,
            headers: vec![],
            body: "MOCKED".into(),
        };
        sinks.routes.lock().await.add("*/api/*", response).unwrap();
        // When its service worker attaches
        let worker = attached_service_worker(&watched).await;
        eventually(|| !mock.commands_named("Fetch.enable").is_empty()).await;
        // Then its session pauses the route's requests after it runs
        let order: Vec<(String, Option<String>)> = mock
            .commands()
            .into_iter()
            .filter(|c| c.method == "Fetch.enable" || c.method == "Runtime.runIfWaitingForDebugger")
            .map(|c| (c.method, c.session_id))
            .collect();
        let step = |method: &str, session: &str| (method.to_string(), Some(session.to_string()));
        assert_eq!(
            order,
            [
                step("Runtime.runIfWaitingForDebugger", "AUTO-S"),
                step("Fetch.enable", &worker),
            ]
        );
        // And a request it pauses is fulfilled in its session
        let paused = json!({"requestId": "S1", "request": {"url": "http://a/api/x", "method": "GET"},
            "resourceType": "Fetch"});
        mock.emit("Fetch.requestPaused", paused, Some(&worker));
        eventually(|| !mock.commands_named("Fetch.fulfillRequest").is_empty()).await;
        let fulfilled = mock.commands_named("Fetch.fulfillRequest");
        assert_eq!(fulfilled[0].session_id.as_deref(), Some(worker.as_str()));
    }

    /// ISSUE-75: once a worker detaches, the tab's log reports its URL's
    /// messages again, and its place is given back.
    #[tokio::test]
    async fn detached_workers_log_through_the_tab() {
        let watched = watched_tab().await;
        attached_worker(&watched).await;
        let sinks = &watched.sinks;
        let gone = json!({"sessionId": "AUTO-W", "targetId": "T-worker"});
        let tab = Some(watched.tab.session_id());
        watched.mock.emit("Target.detachedFromTarget", gone, tab);
        eventually(|| {
            sinks
                .log
                .try_lock()
                .is_ok_and(|log| !log.watches_worker("T-worker"))
        })
        .await;
        assert!(!sinks.log.lock().await.watches_worker("T-worker"));
        assert_eq!(sinks.watched.load(Ordering::Relaxed), 0);
    }

    /// ISSUE-36: a frame's debugger is ready before the frame runs: it is
    /// registered, enabled, told whether to skip pauses, and gets the tab's
    /// breakpoints by URL, all before its release.
    #[tokio::test]
    async fn frame_debuggers_are_ready_before_the_frame_runs() {
        use crate::handler::cdp_domains::debugger::frames::ChromeBreakpoint;
        // Given a tab with a breakpoint by URL
        let watched = watched_tab().await;
        let by_url = json!({"url": "http://b/inner.js", "lineNumber": 1});
        let breakpoint = ChromeBreakpoint {
            natives: vec![(None, "B0".into())],
            by_url: Some(by_url.clone()),
            ..Default::default()
        };
        watched
            .sinks
            .debugger
            .lock()
            .await
            .breakpoints
            .add(breakpoint);
        let answer = |_: &Value| json!({"breakpointId": "B1", "locations": []});
        watched
            .mock
            .respond_with("Debugger.setBreakpointByUrl", answer);
        // When an iframe attaches and is released
        attach(&watched, "AUTO-F", "iframe");
        let released = || {
            !watched
                .mock
                .commands_named("Runtime.runIfWaitingForDebugger")
                .is_empty()
        };
        eventually(released).await;
        // Then its debugger was readied in its session before the release
        let frame = frame_session(&watched).await;
        let expected = [
            "Debugger.enable",
            "Debugger.setBlackboxPatterns",
            "Debugger.setSkipAllPauses",
            "Debugger.setPauseOnExceptions",
            "Debugger.setAsyncCallStackDepth",
            "Debugger.setBreakpointByUrl",
            "Runtime.runIfWaitingForDebugger",
        ];
        assert_eq!(readied_in(watched.mock, &frame), expected);
        let sent = &watched.mock.commands_named("Debugger.setBreakpointByUrl")[0].params;
        assert_eq!(sent, &by_url);
        // And the breakpoint knows its id there, and the frame is debugged
        let mut state = watched.sinks.debugger.lock().await;
        assert_eq!(state.frame_number(&frame), Some(1));
        let (_, breakpoint) = state.breakpoints.iter_mut().next().unwrap();
        assert_eq!(
            breakpoint.natives[1],
            (Some(frame.clone()), "B1".to_string())
        );
    }

    /// #382: a frame of another origin runs the tab's init script, added in
    /// its session before it runs; its id goes with the frame. Without one,
    /// nothing is added.
    #[tokio::test]
    async fn frames_run_the_init_script_from_their_first_document() {
        let add = "Page.addScriptToEvaluateOnNewDocument";
        // Given a tab with an init script
        let watched = watched_tab().await;
        let mock = watched.mock;
        mock.respond_with(add, |_| json!({"identifier": "S1"}));
        let script = &watched.sinks.init_script;
        script.lock().await.source = Some("window.a = 1".into());
        // When an iframe attaches and is released
        attach(&watched, "AUTO-F", "iframe");
        let release = "Runtime.runIfWaitingForDebugger";
        eventually(|| !mock.commands_named(release).is_empty()).await;
        // Then the script was added there before
        let frame = frame_session(&watched).await;
        let order = mock.commands().into_iter();
        let order = order.filter(|c| c.method == add || c.method == release);
        let order: Vec<_> = order.map(|c| (c.method, c.session_id)).collect();
        assert_eq!(order[0], (add.to_string(), Some(frame)));
        assert_eq!(order[1].0, release);
        assert_eq!(script.lock().await.ids["T-iframe"], "S1");
        // When the frame goes, Then so does its script's id
        let gone = json!({"sessionId": "AUTO-F", "targetId": "T-iframe"});
        let tab = Some(watched.tab.session_id());
        mock.emit("Target.detachedFromTarget", gone, tab);
        let forgotten = || script.try_lock().is_ok_and(|s| s.ids.is_empty());
        eventually(forgotten).await;
        // When the tab has none, Then a frame gets none
        script.lock().await.source = None;
        mock.clear_commands();
        attach(&watched, "AUTO-F", "iframe");
        eventually(|| !mock.commands_named(release).is_empty()).await;
        assert!(mock.commands_named(add).is_empty());
    }

    /// A watched tab that emulates a time zone, with a frame `F-1`, the
    /// frame `F-2` nested in it, and a frame `F-3`, and what the mock got
    /// for them forgotten: the sessions the server attached to the first
    /// and the last.
    async fn zoned_tab() -> (Watched, [String; 2]) {
        let watched = watched_tab().await;
        let (mock, sinks) = (watched.mock, &watched.sinks);
        let args = serde_json::from_value(json!({"timezone": "Asia/Tokyo"}));
        let emulated = sinks.emulation.lock().await.merged(&args.unwrap());
        *sinks.emulation.lock().await = emulated;
        let tab = watched.tab.session_id().to_string();
        let mut own: Vec<String> = Vec::new();
        for (number, id) in ["F-1", "F-2", "F-3"].into_iter().enumerate() {
            let outer = (id == "F-2").then(|| own[0].as_str());
            let info = json!({"targetId": id, "type": "iframe", "url": "http://b/"});
            let attached = json!({"sessionId": format!("AUTO-{id}"), "targetInfo": info});
            mock.emit(
                "Target.attachedToTarget",
                attached,
                Some(outer.unwrap_or(&tab)),
            );
            let watching = || session_of(mock, "Target.setAutoAttach").len() == number + 2;
            eventually(watching).await;
            let zoned = session_of(mock, "Emulation.setTimezoneOverride");
            assert_eq!(zoned.len(), number + 1, "each frame gets it");
            own.push(zoned[number].clone().unwrap());
        }
        mock.clear_commands();
        let last = own.remove(2);
        (watched, [own.remove(0), last])
    }

    /// Has the frame `id` of the watched tab go.
    fn detach(watched: &Watched, id: &str) {
        let gone = json!({"sessionId": format!("AUTO-{id}"), "targetId": id});
        let tab = Some(watched.tab.session_id());
        watched.mock.emit("Target.detachedFromTarget", gone, tab);
    }

    /// #411: the server's session on a frame that goes ends at once, before
    /// anything is sent to another, and so do those of the frames in it;
    /// then the tab and the frames left are sent what the tab emulates
    /// again, which that session took with it.
    #[tokio::test]
    async fn what_a_gone_frame_emulated_is_emulated_again() {
        // Given a tab with a time zone and frames
        let (watched, [first, last]) = zoned_tab().await;
        let mock = watched.mock;
        let tab = Some(watched.tab.session_id().to_string());
        // When one that holds another goes
        detach(&watched, "F-1");
        let ended = || mock.commands_named("Target.detachFromTarget");
        let zones = || session_of(mock, "Emulation.setTimezoneOverride");
        eventually(|| ended().len() == 2 && zones().contains(&tab)).await;
        // Then the session on it ends, then the one on the frame in it
        assert_eq!(ended().len(), 2);
        let sent = mock.commands().remove(0);
        assert_eq!(sent.method, "Target.detachFromTarget");
        assert_eq!(sent.params, json!({"sessionId": first}));
        assert_eq!(sent.session_id, None);
        // And the time zone goes to the frame left and to the tab
        let zones = zones();
        assert!(zones.contains(&Some(last)), "{zones:?}");
        assert!(!zones.contains(&Some(first)), "{zones:?}");
    }

    /// #411: a tab that emulates nothing is sent nothing as a frame goes.
    #[tokio::test]
    async fn nothing_is_emulated_again_when_nothing_was() {
        let (watched, _) = zoned_tab().await;
        *watched.sinks.emulation.lock().await = Default::default();
        detach(&watched, "F-3");
        let commands = || watched.mock.commands();
        eventually(|| !commands().is_empty()).await;
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let methods: Vec<String> = commands().into_iter().map(|c| c.method).collect();
        assert_eq!(methods, ["Target.detachFromTarget"]);
    }

    /// ISSUE-36: a detached frame leaves its tab's debugger.
    #[tokio::test]
    async fn detached_frames_leave_the_debugger() {
        let watched = watched_tab().await;
        attach(&watched, "AUTO-F", "iframe");
        let frame = frame_session(&watched).await;
        let debugged = || {
            watched
                .sinks
                .debugger
                .try_lock()
                .is_ok_and(|s| s.frame_number(&frame).is_some())
        };
        eventually(debugged).await;
        let gone = json!({"sessionId": "AUTO-F", "targetId": "T-iframe"});
        watched.mock.emit(
            "Target.detachedFromTarget",
            gone,
            Some(watched.tab.session_id()),
        );
        let forgotten = || {
            watched
                .sinks
                .debugger
                .try_lock()
                .is_ok_and(|s| s.frames.is_empty())
        };
        eventually(forgotten).await;
        assert!(watched.sinks.debugger.lock().await.frames.is_empty());
    }

    /// ISSUE-36: a frame's requests reach the tab's buffer noting the
    /// frame's session, where their bodies are; so does the frame's own
    /// document, requested by the tab, once its response reaches the frame.
    #[tokio::test]
    async fn frame_requests_note_the_frame_session() {
        // Given a watched frame, and its document requested by the tab
        let watched = watched_tab().await;
        attach(&watched, "AUTO-F", "iframe");
        let frame = frame_session(&watched).await;
        let network = &watched.sinks.network;
        let sent = |id: &str| json!({"requestId": id, "request": {"url": "http://b/", "method": "GET", "headers": {}}, "type": "Document"});
        let document = cdp_browser_lite::WsResponse {
            method: Some("Network.requestWillBeSent".into()),
            params: Some(sent("DOC")),
            ..Default::default()
        };
        crate::handler::cdp_domains::network::process_network_event(&document, network).await;
        // When the frame sends a request, and gets its document's response
        watched
            .mock
            .emit("Network.requestWillBeSent", sent("F.1"), Some(&frame));
        let response = json!({"requestId": "DOC", "response": {"url": "http://b/", "status": 200, "statusText": "OK", "headers": {}}, "type": "Document"});
        watched
            .mock
            .emit("Network.responseReceived", response, Some(&frame));
        // Then both note the frame's session
        let session_of_request = |id: &str| {
            let mut network = network.try_lock().ok()?;
            network.find_request_mut(id)?.session.clone()
        };
        eventually(|| session_of_request("F.1").is_some() && session_of_request("DOC").is_some())
            .await;
        assert_eq!(session_of_request("F.1").as_deref(), Some(frame.as_str()));
        assert_eq!(session_of_request("DOC").as_deref(), Some(frame.as_str()));
    }

    /// #167: the sockets of a frame of another origin are closed when its
    /// target detaches (removed, navigated away, or its parent removed),
    /// Chrome reporting no close for them; the tab's sockets stay open.
    #[tokio::test]
    async fn sockets_of_a_frame_that_goes_are_closed() {
        // Given a watched frame with a socket, and a socket of the tab
        let watched = watched_tab().await;
        attach(&watched, "AUTO-F", "iframe");
        let frame = frame_session(&watched).await;
        let network = &watched.sinks.network;
        network
            .lock()
            .await
            .insert_ws_connection("WS0".into(), "ws://a/tab".into());
        let created = json!({"requestId": "WS1", "url": "ws://b/echo"});
        watched
            .mock
            .emit("Network.webSocketCreated", created, Some(&frame));
        let placed = || {
            network.try_lock().is_ok_and(|n| {
                n.ws_connections
                    .get("WS1")
                    .is_some_and(|c| !c.frames.is_empty())
            })
        };
        eventually(placed).await;
        // When the frame's target detaches
        let gone = json!({"sessionId": "AUTO-F", "targetId": "T-iframe"});
        let tab = Some(watched.tab.session_id());
        watched.mock.emit("Target.detachedFromTarget", gone, tab);
        let closed = || {
            network
                .try_lock()
                .is_ok_and(|n| n.ws_connections["WS1"].closed_at.is_some())
        };
        eventually(closed).await;
        // Then its socket is closed, saying why; the tab's is open
        let network = network.lock().await;
        let socket = &network.ws_connections["WS1"];
        assert_eq!(socket.close_reason.as_deref(), Some(FRAME_GONE));
        assert_eq!(socket.frames, ["T-iframe"]);
        assert!(network.ws_connections["WS0"].closed_at.is_none());
    }

    /// Whether the socket `id` noted the frames it lives in.
    fn is_placed(network: &Mutex<NetworkState>, id: &str) -> bool {
        let Ok(network) = network.try_lock() else {
            return false;
        };
        let socket = network.ws_connections.get(id);
        socket.is_some_and(|c| !c.frames.is_empty())
    }

    /// #173: a frame of another origin that navigates within its origin
    /// keeps its target, and Chrome reports no close for the old
    /// document's sockets: its new document closes them. A navigation of
    /// a frame inside it does not, nor are the new document's sockets
    /// closed.
    #[tokio::test]
    async fn sockets_of_a_frame_that_navigates_in_its_origin_are_closed() {
        // Given a watched frame with a socket
        let watched = watched_tab().await;
        attach(&watched, "AUTO-F", "iframe");
        let frame = frame_session(&watched).await;
        let network = &watched.sinks.network;
        let socket = |id: &str| json!({"requestId": id, "url": "ws://b/echo"});
        let mock = watched.mock;
        mock.emit("Network.webSocketCreated", socket("WS1"), Some(&frame));
        let placed = |id: &'static str| move || is_placed(network, id);
        eventually(placed("WS1")).await;
        // When a frame inside it navigates, then the frame itself
        let navigated = |id: &str| json!({"frame": {"id": id, "parentId": "P", "url": "http://b/basic.html"}, "type": "Navigation"});
        mock.emit("Page.frameNavigated", navigated("INNER"), Some(&frame));
        mock.emit("Page.frameNavigated", navigated("T-iframe"), Some(&frame));
        mock.emit("Network.webSocketCreated", socket("WS2"), Some(&frame));
        eventually(placed("WS2")).await;
        // Then the old document's socket is closed, saying why
        let network = network.lock().await;
        let old = &network.ws_connections["WS1"];
        assert_eq!(old.close_reason.as_deref(), Some(FRAME_GONE));
        // And the new document's socket is open
        assert!(network.ws_connections["WS2"].closed_at.is_none());
        // And Page was enabled on the frame's session
        assert!(session_of(mock, "Page.enable").contains(&Some(frame.clone())));
    }
}
