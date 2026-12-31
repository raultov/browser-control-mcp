//! Stopping every browser on every shutdown path (specs D26).

use super::BrowserSession;
use super::chrome_instance::registry::{AnySession, Registry};
use std::sync::Arc;
use std::time::Duration;

/// How long a browser being launched is waited for, before the time it has to
/// stop: a slow machine takes seconds to start one, and one left to start by
/// itself outlives the server (#457).
const LAUNCH_ENDS: Duration = Duration::from_secs(15);

/// Stops the browsers of a handler after the handler itself was handed to
/// the MCP runtime.
pub(crate) struct ShutdownHook {
    pub(crate) registry: Arc<Registry>,
}

impl ShutdownHook {
    /// Stops every running instance concurrently, waiting at most `timeout` for
    /// each, and those still being launched, each once its launch ends (at most
    /// [`LAUNCH_ENDS`]). Returns `(instance id, reason)` for each failure; never
    /// panics. Logs ids only.
    pub(crate) async fn stop_all(&self, timeout: Duration) -> Vec<(String, String)> {
        // First, so a call still in flight cannot launch a browser afterwards.
        self.registry.close();
        let mut tasks = tokio::task::JoinSet::new();
        for (id, session) in self.registry.all_sessions() {
            tasks.spawn(async move {
                let _ = tokio::time::timeout(LAUNCH_ENDS, launched(&session)).await;
                let stopped = tokio::time::timeout(timeout, stop_one(session)).await;
                let stopped =
                    stopped.unwrap_or_else(|_| Err(format!("did not stop within {timeout:?}")));
                stopped.err().map(|e| (id, e))
            });
        }
        let mut failures = Vec::new();
        while let Some(joined) = tasks.join_next().await {
            match joined {
                Ok(Some(failure)) => failures.push(failure),
                Ok(None) => {}
                Err(_) => failures.push(("<unknown>".into(), "stop task failed".into())),
            }
        }
        for (id, _) in &failures {
            tracing::warn!(instance = %id, "instance did not stop cleanly");
        }
        failures
    }
}

/// Waits for the launch of the browser of `session` to end, when one is under
/// way: it holds the browser's lock.
async fn launched(session: &AnySession) {
    match session {
        AnySession::Chrome(session) => drop(session.chrome_manager.lock().await),
        AnySession::Firefox(session) => session.launched().await,
    }
}

/// Stops the browser of `session`.
async fn stop_one(session: AnySession) -> Result<(), String> {
    match session {
        AnySession::Chrome(session) => stop_chrome(&session).await,
        AnySession::Firefox(session) => session.stop().await.map_err(|e| e.to_string()),
    }
}

async fn stop_chrome(session: &BrowserSession) -> Result<(), String> {
    let mut manager = session.chrome_manager.lock().await;
    if manager.is_running().await {
        manager.stop_instance().await.map_err(|e| e.to_string())
    } else {
        // A crashed or never-launched browser can still hold a seeded
        // profile (a copy of the user's cookies): drop it.
        manager.set_seed_profile(None);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::cdp_domains::webmcp::WebmcpAvailability;
    use crate::handler::chrome_instance::launch::ChromeFeature;
    use crate::handler::chrome_instance::registry::InstanceDescriptor;
    use crate::handler::chrome_instance::{ChromeManager, MockChromeManager};
    use tokio::sync::Mutex;

    /// A manager whose stop never returns (or fails), for the unhappy paths.
    struct StuckManager {
        fail: bool,
    }

    #[async_trait::async_trait]
    impl ChromeManager for StuckManager {
        async fn ensure_instance(&mut self) -> crate::handler::chrome_instance::ManagerResult<()> {
            Ok(())
        }
        async fn stop_instance(&mut self) -> crate::handler::chrome_instance::ManagerResult<()> {
            if self.fail {
                return Err(crate::handler::chrome_instance::manager_error!("boom"));
            }
            std::future::pending().await
        }
        async fn client(
            &self,
        ) -> crate::handler::chrome_instance::ManagerResult<cdp_browser_lite::CdpClient> {
            Err(crate::handler::chrome_instance::manager_error!("no client"))
        }
        async fn browser_client(
            &self,
        ) -> crate::handler::chrome_instance::ManagerResult<cdp_browser_lite::BrowserClient>
        {
            Err(crate::handler::chrome_instance::manager_error!("no client"))
        }
        fn get_port(&self) -> u16 {
            0
        }
        fn set_proxy(&mut self, _proxy: Option<String>) {}
        fn set_features(&mut self, _features: Vec<ChromeFeature>) {}
        fn features(&self) -> &[ChromeFeature] {
            &[]
        }
        async fn is_running(&self) -> bool {
            true
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    fn add(
        registry: &Registry,
        id: &str,
        manager: Arc<Mutex<dyn ChromeManager>>,
    ) -> Arc<BrowserSession> {
        let session = Arc::new(BrowserSession::new(
            manager,
            WebmcpAvailability::NotRequested,
            false,
        ));
        let mut desc = InstanceDescriptor::default_instance(0, vec![]);
        (desc.id, desc.label) = (id.into(), Some(id.into()));
        registry.add_session(desc, session.clone()).unwrap();
        session
    }

    async fn mock(running: bool) -> Arc<Mutex<dyn ChromeManager>> {
        let mut manager = MockChromeManager::new(0);
        manager.set_running(running);
        Arc::new(Mutex::new(manager))
    }

    async fn is_running(session: &BrowserSession) -> bool {
        let manager = session.chrome_manager.lock().await;
        manager
            .as_any()
            .downcast_ref::<MockChromeManager>()
            .unwrap()
            .is_running_mock()
    }

    /// SHT-01: shutdown_all stops every running instance.
    #[tokio::test]
    async fn shutdown_stops_every_running_instance() {
        // Given three instances on mocks, two running
        let registry = Arc::new(Registry::new(8));
        let a = add(&registry, "a", mock(true).await);
        let b = add(&registry, "b", mock(true).await);
        let c = add(&registry, "c", mock(false).await);
        // When the shutdown hook runs
        let hook = ShutdownHook { registry };
        let failures = hook.stop_all(Duration::from_secs(1)).await;
        // Then nothing failed and nothing is left running
        assert!(failures.is_empty(), "{failures:?}");
        for session in [a, b, c] {
            assert!(!is_running(&session).await);
        }
    }

    /// #457: an instance `open_instance` is launching when the server shuts
    /// down is stopped too, once its browser has started; it was in no list
    /// yet, and its Firefox outlived the server. A slow start takes none of the
    /// time the browser has to stop.
    #[tokio::test]
    async fn shutdown_stops_an_instance_being_launched() {
        // Given an instance whose launch, which holds its manager, goes on
        let registry = Arc::new(Registry::new(8));
        let session = Arc::new(BrowserSession::new(
            mock(false).await,
            WebmcpAvailability::NotRequested,
            false,
        ));
        let chrome = crate::backend::BrowserKind::Chrome;
        let planned = registry.plan(Some("new"), chrome).unwrap();
        planned.track(AnySession::Chrome(session.clone())).unwrap();
        let launch = session.chrome_manager.clone().lock_owned().await;
        let hook = ShutdownHook {
            registry: registry.clone(),
        };
        let stop = hook.stop_all(Duration::from_millis(200));
        let start = async move {
            let mut launch = launch;
            tokio::time::sleep(Duration::from_millis(400)).await;
            launch.ensure_instance().await.unwrap();
        };
        // When the server shuts down
        let (failures, ()) = tokio::join!(stop, start);
        // Then the browser that started meanwhile is stopped
        assert!(failures.is_empty(), "{failures:?}");
        assert!(!is_running(&session).await);
        // And no other is launched from then on
        let refused = planned.track(AnySession::Chrome(session));
        assert!(refused.is_err_and(|e| e.contains("shutting down")));
    }

    /// AUD-LC-01: the seed of an instance that is no longer running (Chrome
    /// crashed, or never launched) is deleted at shutdown too.
    #[tokio::test]
    async fn shutdown_deletes_the_seed_of_a_stopped_instance() {
        // Given a seeded instance whose browser is not running
        let registry = Arc::new(Registry::new(8));
        let seed = crate::handler::chrome_instance::cookie_seed::test_seed();
        let dir = seed.dir.clone();
        let mut manager = MockChromeManager::new(0);
        manager.set_seed_profile(Some(seed));
        add(&registry, "seeded", Arc::new(Mutex::new(manager)));
        // When the shutdown hook runs
        let failures = ShutdownHook { registry }
            .stop_all(Duration::from_secs(1))
            .await;
        // Then the copy of the cookies is gone
        assert!(failures.is_empty(), "{failures:?}");
        assert!(!dir.exists());
    }

    /// SHT-02: A hung backend does not block shutdown.
    #[tokio::test]
    async fn hung_backend_does_not_block_shutdown() {
        // Given a backend whose stop never returns and a healthy one
        let registry = Arc::new(Registry::new(8));
        add(
            &registry,
            "stuck",
            Arc::new(Mutex::new(StuckManager { fail: false })),
        );
        let healthy = add(&registry, "ok", mock(true).await);
        // When shutdown runs with a 100 ms limit
        let hook = ShutdownHook { registry };
        let started = std::time::Instant::now();
        let failures = hook.stop_all(Duration::from_millis(100)).await;
        // Then it returns quickly, reports the stuck one and stopped the healthy one
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].0, "stuck");
        assert!(!is_running(&healthy).await);
    }

    /// SHT-04: A shutdown error is reported with the instance id, never a panic.
    #[tokio::test]
    async fn shutdown_failure_is_reported() {
        let registry = Arc::new(Registry::new(8));
        add(
            &registry,
            "broken",
            Arc::new(Mutex::new(StuckManager { fail: true })),
        );
        let failures = ShutdownHook { registry }
            .stop_all(Duration::from_secs(1))
            .await;
        assert_eq!(failures, vec![("broken".to_string(), "boom".to_string())]);
    }
}
