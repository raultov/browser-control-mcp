//! `--idle-timeout` (#260): the browsers the server launched are closed
//! once no tool call came for that long, and launched again when a call
//! needs one.
//!
//! Every tool call holds a shared [`Turn`] for its whole run and marks the
//! clock when it ends. The reaper stops browsers only with the gate to
//! itself, taken without waiting: a call in flight keeps every browser,
//! and a call that comes while the reaper stops them waits for it, then
//! launches a new browser. It stops only a browser launched headless on a
//! fresh profile (`ChromeManager::idle_stoppable`,
//! `FirefoxSession::idle_stoppable`), and none still downloading. The
//! first call to reach an instance it stopped carries a note saying so.

use super::BrowserSession;
use super::chrome_instance::registry::Registry;
use crate::backend::bidi::session::FirefoxSession;
use crate::util::sync::{read, write};
use rust_mcp_sdk::schema::{CallToolError, CallToolResult, TextContent};
use std::collections::BTreeSet;
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::Instant;

/// How long one browser may take to stop before the reaper gives up on
/// it, as at shutdown.
const STOP_LIMIT: Duration = Duration::from_secs(5);

/// How often the reaper looks again at an instance it kept because a
/// download was running.
const DOWNLOAD_RECHECK: Duration = Duration::from_secs(10);

/// A server's idle timeout, the gate tool calls and the reaper share, and
/// the notes owed to the instances the reaper stopped.
pub(crate) struct Idle {
    /// `None`: browsers are never closed for being idle.
    timeout: Option<Duration>,
    /// Shared by tool calls, taken whole by the reaper.
    gate: tokio::sync::RwLock<()>,
    /// When the last tool call ended (the server's start before the first).
    last: watch::Sender<Instant>,
    /// The instances whose browser the reaper stopped, until a call
    /// reaches them.
    stopped: RwLock<BTreeSet<String>>,
}

impl Default for Idle {
    fn default() -> Self {
        Self::new(Duration::ZERO)
    }
}

/// A tool call's share of the gate (see [`Idle::turn`]).
pub(crate) struct Turn<'a> {
    idle: &'a Idle,
    _shared: tokio::sync::RwLockReadGuard<'a, ()>,
}

impl Drop for Turn<'_> {
    /// Marks the clock before the share is released, so the reaper never
    /// finds the gate free with the clock of the call not marked yet.
    fn drop(&mut self) {
        self.idle.last.send_replace(Instant::now());
    }
}

/// What a pass of the reaper found.
#[derive(Debug, PartialEq, Eq)]
enum Pass {
    /// A call held the gate, or one ended since the clock was read.
    Busy,
    /// Every browser it may stop was stopped, if there was any.
    Done,
    /// A browser was kept for its downloads.
    Postponed,
    /// The server is shutting down: the reaper ends.
    Closing,
}

impl Idle {
    /// The idle state of a server that closes its browsers after `timeout`
    /// with no tool call; zero never closes them.
    pub(crate) fn new(timeout: Duration) -> Self {
        Self {
            timeout: (!timeout.is_zero()).then_some(timeout),
            gate: tokio::sync::RwLock::new(()),
            last: watch::Sender::new(Instant::now()),
            stopped: RwLock::default(),
        }
    }

    /// The turn a tool call holds for its whole run: while any is held,
    /// no browser is closed for being idle; while the reaper stops one, a
    /// new call waits for it. Waiting is cancellation safe.
    pub(crate) async fn turn(&self) -> Turn<'_> {
        Turn {
            idle: self,
            _shared: self.gate.read().await,
        }
    }

    /// Whether a note is owed to an instance (see [`Self::noted`]).
    pub(crate) fn owes_notes(&self) -> bool {
        !read(&self.stopped).is_empty()
    }

    /// `outcome`, with a block of its own saying that the reaper stopped
    /// the browser of `reached`, the instance the call reached, when it
    /// did since the last call there (once). An error keeps its text as
    /// the first block, as the client gets it without the note.
    pub(crate) fn noted(
        &self,
        reached: Option<&str>,
        outcome: Result<CallToolResult, CallToolError>,
    ) -> Result<CallToolResult, CallToolError> {
        let (Some(timeout), Some(id)) = (self.timeout, reached) else {
            return outcome;
        };
        if !write(&self.stopped).remove(id) {
            return outcome;
        }
        let mut result = outcome.unwrap_or_else(CallToolResult::from);
        result
            .content
            .push(TextContent::from(note(id, timeout)).into());
        Ok(result)
    }

    /// The task that stops idle browsers for as long as the server runs,
    /// or `None` without a timeout. It ends when the server shuts down,
    /// which aborts it first anyway.
    pub(crate) fn reaper(
        self: Arc<Self>,
        registry: Arc<Registry>,
    ) -> Option<impl Future<Output = ()> + Send + 'static> {
        let timeout = self.timeout?;
        Some(async move { self.reap(&registry, timeout).await })
    }

    /// Waits for `timeout` with no tool call, stops the idle browsers, then
    /// waits for the next call (or, while a download runs, looks again).
    async fn reap(&self, registry: &Registry, timeout: Duration) {
        let mut activity = self.last.subscribe();
        loop {
            let deadline = *activity.borrow_and_update() + timeout;
            let until = if Instant::now() < deadline {
                Some(deadline)
            } else {
                match self.pass(registry, timeout).await {
                    Pass::Closing => return,
                    Pass::Postponed => Some(Instant::now() + DOWNLOAD_RECHECK),
                    // A call held the gate: its end marks the clock.
                    Pass::Busy | Pass::Done => None,
                }
            };
            if !call_or(&mut activity, until).await {
                return;
            }
        }
    }

    /// One pass, with the gate to itself: stops at once every browser it
    /// may stop, each within [`STOP_LIMIT`].
    async fn pass(&self, registry: &Registry, timeout: Duration) -> Pass {
        let Ok(_whole) = self.gate.try_write() else {
            return Pass::Busy;
        };
        if registry.is_closing() {
            return Pass::Closing;
        }
        if self.last.borrow().elapsed() < timeout {
            return Pass::Busy;
        }
        let mut postponed = false;
        let mut stops = tokio::task::JoinSet::new();
        for (id, instance) in Instance::all(registry) {
            match instance.verdict().await {
                Verdict::Keep => {}
                Verdict::Postpone => postponed = true,
                Verdict::Stop => {
                    stops.spawn(async move { (instance.stop().await, id) });
                }
            }
        }
        while let Some(joined) = stops.join_next().await {
            if let Ok((stopped, id)) = joined {
                self.record_stop(registry, &id, stopped);
            }
        }
        if postponed {
            Pass::Postponed
        } else {
            Pass::Done
        }
    }

    /// Records that the browser of `id` was stopped (or failed to stop,
    /// its tabs and connections forgotten all the same): its descriptor
    /// loses the port and profile it ran with, and a note is owed to it.
    /// Logs the instance id only.
    fn record_stop(&self, registry: &Registry, id: &str, stopped: Result<u16, String>) {
        match stopped {
            Ok(port) => {
                tracing::info!(instance = %id, "idle timeout: browser closed");
                registry.update_descriptor(id, |d| (d.port, d.profile_dir) = (port, None));
            }
            Err(_) => {
                tracing::warn!(instance = %id, "idle timeout: browser did not stop cleanly");
                registry.update_descriptor(id, |d| d.profile_dir = None);
            }
        }
        write(&self.stopped).insert(id.to_string());
    }
}

/// Waits until a tool call ends, or `until` when given; `false` once no
/// call can end any more.
async fn call_or(activity: &mut watch::Receiver<Instant>, until: Option<Instant>) -> bool {
    let Some(until) = until else {
        return activity.changed().await.is_ok();
    };
    tokio::select! {
        () = tokio::time::sleep_until(until) => true,
        changed = activity.changed() => changed.is_ok(),
    }
}

/// What the reaper does with an instance's browser.
enum Verdict {
    /// Not one it may stop.
    Keep,
    /// One it may stop, once its downloads end.
    Postpone,
    Stop,
}

/// An instance whose browser the reaper may stop.
enum Instance {
    Chrome(Arc<BrowserSession>),
    Firefox(Arc<FirefoxSession>),
}

impl Instance {
    /// Every registered instance with its id.
    fn all(registry: &Registry) -> Vec<(String, Self)> {
        let chrome = registry.sessions().into_iter();
        let firefox = registry.firefox_sessions().into_iter();
        chrome
            .map(|(id, session)| (id, Self::Chrome(session)))
            .chain(firefox.map(|(id, session)| (id, Self::Firefox(session))))
            .collect()
    }

    /// What the reaper does with its browser, within [`STOP_LIMIT`]: a
    /// lock held elsewhere must not keep the calls waiting at the gate.
    async fn verdict(&self) -> Verdict {
        let verdict = async {
            if !self.stoppable().await {
                Verdict::Keep
            } else if self.downloading().await {
                Verdict::Postpone
            } else {
                Verdict::Stop
            }
        };
        tokio::time::timeout(STOP_LIMIT, verdict)
            .await
            .unwrap_or(Verdict::Keep)
    }

    /// Whether its browser is one the reaper may stop.
    async fn stoppable(&self) -> bool {
        match self {
            Self::Chrome(session) => session.chrome_manager.lock().await.idle_stoppable().await,
            Self::Firefox(session) => session.idle_stoppable().await,
        }
    }

    /// Whether a download of its browser is still running.
    async fn downloading(&self) -> bool {
        match self {
            Self::Chrome(session) => session.downloads.lock().await.in_progress(),
            Self::Firefox(session) => session.downloads.lock().await.in_progress(),
        }
    }

    /// Stops its browser as `stop_browser` does, within [`STOP_LIMIT`]:
    /// the port the instance has until a browser is launched again.
    async fn stop(&self) -> Result<u16, String> {
        let stop = async {
            match self {
                Self::Chrome(session) => {
                    super::chrome_instance::stop_chrome::stop(session)
                        .await
                        .map_err(|e| e.to_string())?;
                    Ok(session.chrome_manager.lock().await.get_port())
                }
                Self::Firefox(session) => {
                    session.stop().await.map(|()| 0).map_err(|e| e.to_string())
                }
            }
        };
        tokio::time::timeout(STOP_LIMIT, stop)
            .await
            .unwrap_or_else(|_| Err(format!("did not stop within {STOP_LIMIT:?}")))
    }
}

/// The note a call reaching instance `id` gets once its browser was
/// closed after `timeout` with no tool call.
fn note(id: &str, timeout: Duration) -> String {
    format!(
        "[Note] The browser of instance '{id}' was closed after {} with no tool call (--idle-timeout) and is launched again when a call needs it: its tabs and their ids, refs, logs, mocks, emulation, breakpoints, cookies and the downloads saved in its profile were reset.",
        spoken(timeout)
    )
}

/// `timeout` in the largest whole unit: `30 minutes`, `90 seconds`, `1 hour`.
fn spoken(timeout: Duration) -> String {
    let seconds = timeout.as_secs();
    let (count, unit) = match seconds {
        s if s % 3600 == 0 => (s / 3600, "hour"),
        s if s % 60 == 0 => (s / 60, "minute"),
        s => (s, "second"),
    };
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {unit}{plural}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::McpHandler;
    use crate::handler::chrome_instance::MockChromeManager;
    use crate::handler::downloads::{Download, DownloadStatus};
    use serde_json::json;

    const TIMEOUT: Duration = Duration::from_secs(60);

    /// A handler with `--idle-timeout 60s` whose default Chrome instance
    /// runs on `manager`, and its reaper.
    async fn idle_handler(manager: MockChromeManager) -> (McpHandler, tokio::task::JoinHandle<()>) {
        let mut handler = McpHandler::new_test();
        handler.idle = Arc::new(Idle::new(TIMEOUT));
        let session = Arc::get_mut(&mut handler.default_session).unwrap();
        session.chrome_manager = Arc::new(tokio::sync::Mutex::new(manager));
        let session = handler.session(None).await.unwrap();
        session
            .chrome_manager
            .lock()
            .await
            .ensure_instance()
            .await
            .unwrap();
        let reaper = tokio::spawn(handler.idle_reaper().unwrap());
        (handler, reaper)
    }

    async fn running(handler: &McpHandler) -> bool {
        let manager = handler.default_session.chrome_manager.lock().await;
        let mock = manager.as_any().downcast_ref::<MockChromeManager>();
        mock.unwrap().is_running_mock()
    }

    /// The text blocks of a call's reply (or of its error).
    async fn reply(handler: &McpHandler, name: &str, arguments: serde_json::Value) -> Vec<String> {
        let params = serde_json::from_value(json!({"name": name, "arguments": arguments}));
        let outcome = crate::handler::registry::call(handler, params.unwrap()).await;
        let result = outcome.unwrap_or_else(CallToolResult::from);
        let texts = result
            .content
            .iter()
            .filter_map(|c| c.as_text_content().ok());
        texts.map(|t| t.text.clone()).collect()
    }

    async fn sleep(seconds: u64) {
        tokio::time::sleep(Duration::from_secs(seconds)).await;
    }

    /// IDLE-04 (#260): a browser the server launched is closed once no
    /// tool call came for the timeout, and the first call to reach its
    /// instance says so, once, in a block of its own.
    #[tokio::test(start_paused = true)]
    async fn an_idle_browser_is_closed_and_the_next_call_told_once() {
        // Given a running default instance and a 60 s timeout
        let (handler, _reaper) = idle_handler(MockChromeManager::new(9999)).await;
        // When 59 s pass, then 2 more
        sleep(59).await;
        assert!(running(&handler).await, "closed before the timeout");
        sleep(2).await;
        // Then its browser is closed
        assert!(!running(&handler).await, "still running after the timeout");
        // And a call that reaches no instance gets no note
        let listed = reply(&handler, "list_instances", json!({})).await;
        assert_eq!(listed.len(), 1, "{listed:?}");
        // And the first call to reach it gets its reply, then the note
        let stopped = reply(&handler, "stop_browser", json!({})).await;
        assert_eq!(stopped.len(), 2, "{stopped:?}");
        assert!(stopped[0].contains("stopped successfully"), "{stopped:?}");
        let note = &stopped[1];
        assert!(
            note.contains("instance 'default' was closed after 1 minute with no tool call"),
            "{note}"
        );
        assert!(note.contains("tabs and their ids"), "{note}");
        // And the next one does not
        let again = reply(&handler, "stop_browser", json!({"instance_id": "default"})).await;
        assert_eq!(again.len(), 1, "{again:?}");
    }

    /// IDLE-05 (#260): nothing is closed while a call runs, however long,
    /// and the clock starts again when it ends.
    #[tokio::test(start_paused = true)]
    async fn no_browser_is_closed_while_a_call_runs() {
        // Given a running default instance and a call in flight
        let (handler, _reaper) = idle_handler(MockChromeManager::new(9999)).await;
        let turn = handler.idle.turn().await;
        // When it runs for twice the timeout
        sleep(120).await;
        // Then the browser runs
        assert!(running(&handler).await);
        // And when it ends, the timeout counts from its end
        drop(turn);
        sleep(59).await;
        assert!(running(&handler).await, "closed before the timeout");
        sleep(2).await;
        assert!(!running(&handler).await, "still running after the timeout");
    }

    /// IDLE-06 (#260): a call that comes while the browser is being closed
    /// waits for the stop, then runs on a stopped browser (which a tool
    /// launches again): it never uses one in the middle of its stop.
    #[tokio::test(start_paused = true)]
    async fn a_call_during_the_stop_runs_after_it() {
        // Given a browser that takes 3 s to stop
        let mut manager = MockChromeManager::new(9999);
        manager.set_stop_delay(Duration::from_secs(3));
        let (handler, _reaper) = idle_handler(manager).await;
        let start = Instant::now();
        // When a call comes 1 s into the stop
        sleep(61).await;
        let turn = handler.idle.turn().await;
        // Then it was let in once the stop ended, on a stopped browser
        assert!(
            start.elapsed() >= Duration::from_secs(63),
            "{:?}",
            start.elapsed()
        );
        assert!(!running(&handler).await);
        drop(turn);
    }

    /// IDLE-07 (#260): a browser with a download in progress is kept
    /// until the download ends.
    #[tokio::test(start_paused = true)]
    async fn a_running_download_keeps_its_browser() {
        // Given a running default instance downloading a file
        let (handler, _reaper) = idle_handler(MockChromeManager::new(9999)).await;
        let downloads = handler.default_session.downloads.clone();
        let file = Download::begun("d1", "http://127.0.0.1/f.zip", "f.zip", None);
        downloads.lock().await.begin(file);
        // When the timeout passes, twice
        sleep(121).await;
        // Then the browser runs
        assert!(running(&handler).await, "closed during a download");
        // And once the download ended, it is closed
        downloads.lock().await.get_mut("d1").unwrap().state = DownloadStatus::Completed;
        sleep(DOWNLOAD_RECHECK.as_secs() + 1).await;
        assert!(!running(&handler).await, "kept after the download ended");
    }

    /// IDLE-08 (#260): the reaper ends when the server shuts down,
    /// leaving the browsers to the shutdown.
    #[tokio::test(start_paused = true)]
    async fn the_reaper_ends_at_shutdown() {
        // Given a running default instance and a server shutting down
        let (handler, reaper) = idle_handler(MockChromeManager::new(9999)).await;
        handler.registry.close();
        // When the timeout passes
        sleep(61).await;
        // Then the reaper ended without stopping anything
        assert!(
            tokio::time::timeout(Duration::from_secs(1), reaper)
                .await
                .is_ok()
        );
        assert!(running(&handler).await);
    }

    /// IDLE-09 (#260): the note comes once, to the instance the reaper
    /// stopped, as a block after the reply; an error keeps its text first.
    #[test]
    fn the_note_follows_an_error_once() {
        // Given an instance 'a' whose browser was closed after 90 s
        let idle = Idle::new(Duration::from_secs(90));
        write(&idle.stopped).insert("a".into());
        let refused = || Err(CallToolError::from_message("Tab 'tab-1' not found"));
        // When calls reach no instance, or another one
        assert!(idle.noted(None, refused()).is_err());
        assert!(idle.noted(Some("b"), refused()).is_err());
        // Then 'a' is still owed its note, which a refused call gets
        assert!(idle.owes_notes());
        let result = idle.noted(Some("a"), refused()).unwrap();
        assert_eq!(result.is_error, Some(true));
        let texts: Vec<_> = result
            .content
            .iter()
            .filter_map(|c| c.as_text_content().ok())
            .collect();
        assert_eq!(texts[0].text, "Tab 'tab-1' not found");
        assert!(
            texts[1].text.contains("'a' was closed after 90 seconds"),
            "{}",
            texts[1].text
        );
        // And only once
        assert!(idle.noted(Some("a"), refused()).is_err());
        assert!(!idle.owes_notes());
    }

    /// IDLE-09: the timeout is spoken in its largest whole unit.
    #[test]
    fn timeouts_are_spoken_in_whole_units() {
        assert_eq!(spoken(Duration::from_secs(3600)), "1 hour");
        assert_eq!(spoken(Duration::from_secs(1800)), "30 minutes");
        assert_eq!(spoken(Duration::from_secs(60)), "1 minute");
        assert_eq!(spoken(Duration::from_secs(90)), "90 seconds");
    }
}
