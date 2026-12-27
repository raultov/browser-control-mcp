use cdp_browser_lite::{CdpError, CdpResult, WsResponse};
use tokio_stream::{Stream, StreamExt};

/// Drives a CDP event stream, invoking `process` for every event it yields.
///
/// Delegates to [`pump_events_with_recovery`] with a no-op lag recovery.
pub(crate) async fn pump_events<S, F, Fut>(events: S, domain: &'static str, process: F)
where
    S: Stream<Item = CdpResult<WsResponse>> + Unpin,
    F: FnMut(WsResponse) -> Fut,
    Fut: Future<Output = ()>,
{
    pump_events_with_recovery(events, domain, process, |_| async {}).await
}

/// Drives a CDP event stream, invoking `process` for every event it yields and
/// `recover` whenever the channel reports a lag.
///
/// The stream yields `Err` when the underlying broadcast channel lags behind:
/// some events were dropped, but the stream itself stays usable. Treating that
/// as the end of the stream would silently kill the listener task and freeze
/// the domain's state cache for the rest of the session, so errors are reported
/// and the loop continues. Only stream exhaustion ends it.
///
/// `recover(skipped)` runs before the loop resumes. A lag drops an unknown mix
/// of events, so a cache maintained by `process` cannot be patched
/// incrementally — `recover` is where the listener rebuilds it from the source
/// (for the WebMCP tool cache, by re-sending `WebMCP.enable`). Non-lag errors
/// never trigger it: they must not wipe a cache that is still valid.
///
/// Reporting goes to stderr on purpose: stdout carries the MCP JSON-RPC
/// protocol, and this crate pulls in no logging facade.
pub(crate) async fn pump_events_with_recovery<S, F, Fut, R, RFut>(
    mut events: S,
    domain: &'static str,
    mut process: F,
    mut recover: R,
) where
    S: Stream<Item = CdpResult<WsResponse>> + Unpin,
    F: FnMut(WsResponse) -> Fut,
    Fut: Future<Output = ()>,
    R: FnMut(u64) -> RFut,
    RFut: Future<Output = ()>,
{
    while let Some(item) = events.next().await {
        match item {
            Ok(event) => process(event).await,
            Err(CdpError::Lagged { skipped }) => {
                tracing::warn!(domain, skipped, "event stream lagged; resynchronising");
                recover(skipped).await;
            }
            Err(e) => {
                tracing::warn!(
                    domain,
                    error = error_kind(&e),
                    "event stream error; continuing"
                );
            }
        }
    }
}

/// Aborts its listener tasks when dropped, so closing a tab or reconnecting the
/// client leaves no orphan event pumps holding on to domain state.
///
/// This is needed because `EventFilter` reads from the broadcast channel of the
/// shared browser connection: that sender outlives any individual tab, so the
/// stream never ends on its own and the task would stay alive forever.
#[derive(Default, Debug)]
pub(crate) struct ListenerHandles(Vec<tokio::task::JoinHandle<()>>);

impl ListenerHandles {
    pub(crate) fn push(&mut self, handle: tokio::task::JoinHandle<()>) {
        self.0.push(handle);
    }

    /// Handles that can abort or observe the tasks without owning them.
    #[cfg(test)]
    pub(crate) fn abort_handles(&self) -> Vec<tokio::task::AbortHandle> {
        self.0
            .iter()
            .map(tokio::task::JoinHandle::abort_handle)
            .collect()
    }

    pub(crate) fn absorb(&mut self, mut other: ListenerHandles) {
        let handles = std::mem::take(&mut other.0);
        self.0.extend(handles);
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether a task is still running.
    pub(crate) fn is_running(&self) -> bool {
        self.0.iter().any(|task| !task.is_finished())
    }

    /// Forgets the tasks that finished, so a long-lived owner of
    /// short-lived tasks does not grow.
    pub(crate) fn retain_running(&mut self) {
        self.0.retain(|task| !task.is_finished());
    }

    /// Whether no task is owned.
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl Drop for ListenerHandles {
    fn drop(&mut self) {
        for handle in &self.0 {
            handle.abort();
        }
    }
}

/// Most answers [`Answering`] runs at once; the others wait their turn.
const MAX_ANSWERING: usize = 128;

/// An answer to a request a browser holds.
type Answer = std::pin::Pin<Box<dyn Future<Output = ()> + Send>>;

/// The answers a task gives to the requests a browser holds (paused or
/// blocked requests, proxy challenges): queued without waiting, and run
/// by a task of their own, [`MAX_ANSWERING`] at a time. A task that waited
/// for each answer before reading the next event fell behind a burst: the
/// event channel, shared with every other event of the connection, dropped
/// events it had not read, and the requests they announced stayed held for
/// ever (2000 fetches at once to a mocked route). One task per answer
/// still fell behind at 10 000: the reading task waited its turn among
/// them. The queue holds no more than the requests the browser holds.
/// Owned by the reading task: the answers end with it.
#[derive(Debug)]
pub(crate) struct Answering {
    queue: tokio::sync::mpsc::UnboundedSender<Answer>,
    _answerer: ListenerHandles,
}

impl Answering {
    /// An empty queue, and the task that runs it.
    pub(crate) fn new() -> Self {
        let (queue, answers) = tokio::sync::mpsc::unbounded_channel();
        let mut answerer = ListenerHandles::default();
        answerer.push(tokio::spawn(answer_all(answers)));
        Self {
            queue,
            _answerer: answerer,
        }
    }

    /// Queues `answer`, at once.
    pub(crate) fn spawn(&self, answer: impl Future<Output = ()> + Send + 'static) {
        // The answerer ends only once this queue is dropped.
        let _ = self.queue.send(Box::pin(answer));
    }
}

/// Runs the queued `answers`, at most [`MAX_ANSWERING`] at once, until the
/// queue is dropped and they have all ended.
async fn answer_all(mut answers: tokio::sync::mpsc::UnboundedReceiver<Answer>) {
    let mut running = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            Some(answer) = answers.recv(), if running.len() < MAX_ANSWERING => {
                running.spawn(answer);
            }
            Some(_) = running.join_next(), if !running.is_empty() => {}
            else => break,
        }
    }
}

/// Spawns a background task that pumps CDP events for a given domain.
pub(crate) fn spawn_domain_listener<F, Fut>(
    target: &crate::handler::cdp_domains::cdp_target::CdpTarget,
    domain: &'static str,
    process: F,
) -> tokio::task::JoinHandle<()>
where
    F: Fn(WsResponse) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    spawn_pump(target, domain, move |events| {
        pump_events(events, domain, process)
    })
}

/// [`spawn_domain_listener`] for the common case: every event of `domain`
/// is handed, with a clone of `state`, to `process`.
pub(crate) fn spawn_state_listener<S, F, Fut>(
    target: &crate::handler::cdp_domains::cdp_target::CdpTarget,
    domain: &'static str,
    state: std::sync::Arc<tokio::sync::Mutex<S>>,
    process: F,
) -> tokio::task::JoinHandle<()>
where
    S: Send + 'static,
    F: Fn(WsResponse, std::sync::Arc<tokio::sync::Mutex<S>>) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    spawn_domain_listener(target, domain, move |event| process(event, state.clone()))
}

/// Like [`spawn_domain_listener`], with a `recover` hook that runs whenever the
/// domain's event stream lags. See [`pump_events_with_recovery`].
pub(crate) fn spawn_domain_listener_with_recovery<F, Fut, R, RFut>(
    target: &crate::handler::cdp_domains::cdp_target::CdpTarget,
    domain: &'static str,
    process: F,
    recover: R,
) -> tokio::task::JoinHandle<()>
where
    F: Fn(WsResponse) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
    R: Fn(u64) -> RFut + Send + 'static,
    RFut: Future<Output = ()> + Send + 'static,
{
    spawn_pump(target, domain, move |events| {
        pump_events_with_recovery(events, domain, process, recover)
    })
}

/// Subscribes to the domain's events and runs `drive` over the resulting
/// stream on a background task. Shared by both `spawn_*` entry points so the
/// subscription happens synchronously, before the caller can enable anything.
fn spawn_pump<Fut>(
    target: &crate::handler::cdp_domains::cdp_target::CdpTarget,
    domain: &'static str,
    drive: impl FnOnce(cdp_browser_lite::EventFilter) -> Fut + Send + 'static,
) -> tokio::task::JoinHandle<()>
where
    Fut: Future<Output = ()> + Send + 'static,
{
    tokio::spawn(drive(target.on_domain(domain)))
}

/// A loggable name for a CDP error. The `Display` of some variants embeds
/// protocol text (a JSON parse error quotes the offending value), so logs only
/// ever get the kind.
pub(crate) fn error_kind(error: &CdpError) -> &'static str {
    match error {
        CdpError::Network(_) => "network",
        CdpError::Ws(_) => "websocket",
        CdpError::Json(_) => "invalid json",
        CdpError::NotFound => "target not found",
        CdpError::Timeout { .. } => "timeout",
        CdpError::NoPageTargetFound(_) => "no page target",
        CdpError::InternalError(_) => "internal",
        CdpError::ProtocolError { .. } => "protocol error",
        CdpError::Disconnected => "disconnected",
        CdpError::Lagged { .. } => "lagged",
        CdpError::UnreadableReply { .. } => "unreadable reply",
        _ => "other",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cdp_browser_lite::CdpError;
    use std::sync::Arc;
    use tokio::sync::Mutex;

    fn event(method: &str) -> WsResponse {
        WsResponse {
            method: Some(method.to_string()),
            ..Default::default()
        }
    }

    /// An answer waiting for the browser does not hold up the next one: a
    /// burst of 2000 requests to a mocked route left those of the events
    /// the answering task fell behind on held for ever.
    #[tokio::test]
    async fn an_answer_does_not_hold_up_the_next() {
        // Given an answer that never ends
        let answering = Answering::new();
        answering.spawn(std::future::pending());
        // When another is queued
        let (given, answered) = tokio::sync::oneshot::channel();
        answering.spawn(async move {
            let _ = given.send(());
        });
        // Then it runs
        let answered = tokio::time::timeout(std::time::Duration::from_secs(1), answered);
        assert!(matches!(answered.await, Ok(Ok(()))));
    }

    /// Past MAX_ANSWERING answers running at once, the next waits for one
    /// to end, then runs.
    #[tokio::test]
    async fn answers_past_the_most_at_once_wait_their_turn() {
        // Given MAX_ANSWERING answers running, one of which can be ended
        let answering = Answering::new();
        let (end, ended) = tokio::sync::oneshot::channel::<()>();
        answering.spawn(async move {
            let _ = ended.await;
        });
        for _ in 1..MAX_ANSWERING {
            answering.spawn(std::future::pending());
        }
        // When one more is queued
        let (given, mut answered) = tokio::sync::oneshot::channel();
        answering.spawn(async move {
            let _ = given.send(());
        });
        // Then it waits, and runs once an earlier one ended
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(answered.try_recv().is_err(), "ran past the limit");
        let _ = end.send(());
        let answered = tokio::time::timeout(std::time::Duration::from_secs(1), answered);
        assert!(matches!(answered.await, Ok(Ok(()))));
    }

    /// The answers still running end with their owner.
    #[tokio::test]
    async fn answers_end_with_their_owner() {
        // Given an answer that runs until it is dropped
        let answering = Answering::new();
        let (started, running) = tokio::sync::oneshot::channel::<()>();
        let (alive, gone) = tokio::sync::oneshot::channel::<()>();
        answering.spawn(async move {
            let _alive = alive;
            let _ = started.send(());
            std::future::pending::<()>().await;
        });
        running.await.unwrap();
        // When its owner is dropped
        drop(answering);
        // Then it ends
        let gone = tokio::time::timeout(std::time::Duration::from_secs(1), gone);
        assert!(matches!(gone.await, Ok(Err(_))), "the answer still runs");
    }

    /// Mirrors what `EventFilter` emits when the broadcast channel lags.
    fn lag() -> CdpError {
        CdpError::Lagged { skipped: 3 }
    }

    /// Mirrors an error that has nothing to do with a lagging channel.
    fn other_error() -> CdpError {
        CdpError::Disconnected
    }

    async fn pump_and_collect(items: Vec<CdpResult<WsResponse>>) -> Vec<String> {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = seen.clone();
        pump_events(
            tokio_stream::iter(items),
            "Test",
            move |event: WsResponse| {
                let sink = sink.clone();
                async move {
                    sink.lock()
                        .await
                        .push(event.method.clone().unwrap_or_default());
                }
            },
        )
        .await;
        seen.lock().await.clone()
    }

    /// Runs a stream through `pump_events_with_recovery`, recording what was
    /// processed and which lag recoveries fired.
    async fn pump_with_recovery(items: Vec<CdpResult<WsResponse>>) -> (Vec<String>, Vec<u64>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let recovered = Arc::new(Mutex::new(Vec::new()));
        let sink = seen.clone();
        let sink_lag = recovered.clone();
        pump_events_with_recovery(
            tokio_stream::iter(items),
            "Test",
            move |event: WsResponse| {
                let sink = sink.clone();
                async move {
                    sink.lock()
                        .await
                        .push(event.method.clone().unwrap_or_default());
                }
            },
            move |skipped| {
                let sink = sink_lag.clone();
                async move {
                    sink.lock().await.push(skipped);
                }
            },
        )
        .await;
        (seen.lock().await.clone(), recovered.lock().await.clone())
    }

    #[tokio::test]
    async fn given_lagged_error_when_pumping_then_continues_with_next_event() {
        let seen = pump_and_collect(vec![
            Ok(event("Network.requestWillBeSent")),
            Err(lag()),
            Ok(event("Network.responseReceived")),
        ])
        .await;

        assert_eq!(
            seen,
            vec!["Network.requestWillBeSent", "Network.responseReceived"],
            "a lagging broadcast channel must not kill the listener task"
        );
    }

    #[tokio::test]
    async fn given_consecutive_errors_when_pumping_then_still_processes_later_events() {
        let seen =
            pump_and_collect(vec![Err(lag()), Err(lag()), Ok(event("Log.entryAdded"))]).await;

        assert_eq!(seen, vec!["Log.entryAdded"]);
    }

    #[tokio::test]
    async fn given_only_errors_when_pumping_then_processes_nothing_and_returns() {
        let seen = pump_and_collect(vec![Err(lag()), Err(lag())]).await;
        assert!(seen.is_empty());
    }

    #[tokio::test]
    async fn given_all_ok_events_when_pumping_then_processes_all_in_order() {
        let seen = pump_and_collect(vec![
            Ok(event("A.one")),
            Ok(event("A.two")),
            Ok(event("A.three")),
        ])
        .await;

        assert_eq!(seen, vec!["A.one", "A.two", "A.three"]);
    }

    #[tokio::test]
    async fn given_empty_stream_when_pumping_then_returns_immediately() {
        let seen = pump_and_collect(vec![]).await;
        assert!(seen.is_empty());
    }

    #[tokio::test]
    async fn given_listener_handles_when_dropped_then_aborts_tasks() {
        let handle = tokio::spawn(async {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        });
        let mut handles = ListenerHandles::default();
        handles.push(handle);
        assert_eq!(handles.len(), 1);

        drop(handles);
        tokio::task::yield_now().await;
        // Task must be aborted
    }

    #[tokio::test]
    async fn given_listener_handles_when_absorbed_then_transfers_without_aborting() {
        let handle = tokio::spawn(async {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        });
        let mut h1 = ListenerHandles::default();
        h1.push(handle);

        let mut h2 = ListenerHandles::default();
        h2.absorb(h1);
        assert_eq!(h2.len(), 1);
    }

    // --- lag recovery contract ---

    #[tokio::test]
    async fn given_lagged_error_then_recovery_runs_with_the_dropped_count() {
        let (seen, recovered) = pump_with_recovery(vec![
            Ok(event("Network.requestWillBeSent")),
            Err(lag()),
            Ok(event("Network.responseReceived")),
        ])
        .await;

        assert_eq!(
            seen,
            vec!["Network.requestWillBeSent", "Network.responseReceived"],
            "processing must continue past a lag"
        );
        assert_eq!(
            recovered,
            vec![3],
            "a lag must trigger exactly one recovery carrying the dropped count"
        );
    }

    #[tokio::test]
    async fn given_consecutive_lags_then_recovery_runs_once_per_lag() {
        let (seen, recovered) =
            pump_with_recovery(vec![Err(lag()), Err(lag()), Ok(event("Log.entryAdded"))]).await;

        assert_eq!(seen, vec!["Log.entryAdded"]);
        assert_eq!(
            recovered,
            vec![3, 3],
            "each lag must be resynchronised independently: {recovered:?}"
        );
    }

    #[tokio::test]
    async fn given_non_lag_error_then_recovery_does_not_run() {
        // A transport or protocol error says nothing about dropped events.
        // Recovering there would wipe a cache that is still perfectly valid.
        let (seen, recovered) = pump_with_recovery(vec![
            Ok(event("Network.requestWillBeSent")),
            Err(other_error()),
            Ok(event("Network.responseReceived")),
        ])
        .await;

        assert_eq!(
            seen,
            vec!["Network.requestWillBeSent", "Network.responseReceived"],
            "a non-lag error must not stop the stream either"
        );
        assert!(
            recovered.is_empty(),
            "no lag means nothing to resynchronise, got: {recovered:?}"
        );
    }

    #[tokio::test]
    async fn given_all_ok_events_then_recovery_never_runs() {
        let (seen, recovered) = pump_with_recovery(vec![
            Ok(event("A.one")),
            Ok(event("A.two")),
            Ok(event("A.three")),
        ])
        .await;

        assert_eq!(seen, vec!["A.one", "A.two", "A.three"]);
        assert!(recovered.is_empty());
    }

    #[tokio::test]
    async fn given_empty_stream_then_recovery_never_runs() {
        let (seen, recovered) = pump_with_recovery(vec![]).await;
        assert!(seen.is_empty());
        assert!(recovered.is_empty());
    }
}
