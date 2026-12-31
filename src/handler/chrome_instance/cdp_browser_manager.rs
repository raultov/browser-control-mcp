use async_trait::async_trait;
use cdp_browser_lite::{BrowserClient, BrowserConfig, CdpClient};

use crate::handler::chrome_instance::cookie_seed::SeedReport;
use crate::handler::chrome_instance::launch::{LAUNCHED_HOST, LaunchParams, LaunchPlan};

pub(crate) struct CdpBrowserManager {
    pub(crate) params: LaunchParams,
    pub(crate) launcher: Box<dyn BrowserLauncher>,
    pub(crate) browser: Option<Box<dyn ManagedBrowser>>,
    /// Where that browser is reached.
    host: String,
    pub(crate) resolved_port: u16,
    pub(crate) seed_report: Option<SeedReport>,
}

/// The command timeout of [`ChromeManager::own_browser_client`]'s
/// connections, as the shared one's.
///
/// [`ChromeManager::own_browser_client`]: crate::handler::chrome_instance::ChromeManager::own_browser_client
const OWN_CONNECTION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// How long a program on the port the operator named may take to accept a
/// connection.
const PORT_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(500);

impl CdpBrowserManager {
    pub(crate) fn new(params: LaunchParams, launcher: Box<dyn BrowserLauncher>) -> Self {
        let resolved_port = params.configured_port();
        Self {
            host: params.host().to_string(),
            params,
            launcher,
            browser: None,
            resolved_port,
            seed_report: None,
        }
    }

    /// Where the Chrome of the next launch is reached: at the operator's host
    /// when something listens there on the port they named, which is attached
    /// to, or on another machine; else where a Chrome launched here listens.
    async fn next_host(&self) -> String {
        let given = self.params.host();
        let launched = match self.params.asked_port() {
            Some(port) => !self.launcher.is_listening(given, port).await,
            None => false,
        };
        if launched { LAUNCHED_HOST } else { given }.to_string()
    }
}

#[async_trait]
impl crate::handler::chrome_instance::ChromeManager for CdpBrowserManager {
    async fn ensure_instance(&mut self) -> crate::handler::chrome_instance::ManagerResult<()> {
        if let Some(browser) = self.browser.as_ref() {
            if browser.is_alive().await {
                return Ok(());
            }
            // Relaunching here would hand every tab, listener and cached
            // connection a browser they do not belong to: the agent restarts.
            return Err(crate::handler::chrome_instance::manager_error!(
                "{}",
                crate::handler::BROWSER_GONE
            ));
        }
        let host = self.next_host().await;
        if let Some(port) = self.params.asked_port()
            && self.launcher.held_by_another(&host, port).await
        {
            // Launched on another port instead, whoever looks for the
            // browser on this one never finds it (#397).
            return Err(crate::handler::chrome_instance::manager_error!(
                "port {port}, which the server was started with (--port), is in use by a program that is not a Chrome with remote debugging: stop that program, or start the server with another --port (or none: Chrome then picks a free one)"
            ));
        }
        let plan: LaunchPlan = self.params.plan();
        let config = self.params.to_config(&plan, &host);
        let browser = self.launcher.launch(config).await?;
        self.host = host;
        self.resolved_port = browser.resolved_port().await;
        self.browser = Some(browser);
        Ok(())
    }

    async fn stop_instance(&mut self) -> crate::handler::chrome_instance::ManagerResult<()> {
        let stopped = match self.browser.take() {
            Some(browser) => browser.stop().await,
            None => Ok(()),
        };
        // The copy of the user's cookies goes whether or not the browser
        // stopped cleanly (dropping the report deletes it).
        if self.seed_report.take().is_some() {
            self.params.set_seed_profile(None);
        }
        self.resolved_port = self.params.configured_port();
        stopped
    }

    async fn client(&self) -> crate::handler::chrome_instance::ManagerResult<CdpClient> {
        let browser = self.browser.as_ref().ok_or_else(|| {
            crate::handler::chrome_instance::manager_error!(
                "Chrome instance has not been ensured yet"
            )
        })?;
        browser.client().await
    }

    async fn browser_client(
        &self,
    ) -> crate::handler::chrome_instance::ManagerResult<BrowserClient> {
        let browser = self.browser.as_ref().ok_or_else(|| {
            crate::handler::chrome_instance::manager_error!(
                "Chrome instance has not been ensured yet"
            )
        })?;
        browser.browser_client().await
    }

    async fn own_browser_client(
        &self,
    ) -> crate::handler::chrome_instance::ManagerResult<BrowserClient> {
        if self.browser.is_none() {
            return Err(crate::handler::chrome_instance::manager_error!(
                "Chrome instance has not been ensured yet"
            ));
        }
        let address = format!("{}:{}", self.host, self.resolved_port);
        BrowserClient::connect(&address, OWN_CONNECTION_TIMEOUT)
            .await
            .map_err(Into::into)
    }

    async fn profile_dir(&self) -> Option<std::path::PathBuf> {
        let browser = self.browser.as_ref()?;
        browser.profile_dir().await
    }

    fn get_port(&self) -> u16 {
        self.resolved_port
    }

    fn set_proxy(&mut self, proxy: Option<String>) {
        self.params.set_proxy(proxy);
    }

    fn proxy(&self) -> Option<&str> {
        self.params.proxy()
    }

    fn set_features(
        &mut self,
        features: Vec<crate::handler::chrome_instance::launch::ChromeFeature>,
    ) {
        self.params.set_features(features);
    }

    fn features(&self) -> &[crate::handler::chrome_instance::launch::ChromeFeature] {
        self.params.features()
    }

    async fn is_attached(&self) -> bool {
        match self.browser.as_ref() {
            Some(browser) => !browser.is_managed().await,
            None => false,
        }
    }

    async fn is_running(&self) -> bool {
        if let Some(browser) = self.browser.as_ref() {
            browser.is_alive().await
        } else {
            false
        }
    }

    async fn crashed(&self) -> bool {
        match self.browser.as_ref() {
            Some(browser) => !browser.is_alive().await,
            None => false,
        }
    }

    async fn idle_stoppable(&self) -> bool {
        let browser = &self.params.browser;
        let fresh = browser.headless && !browser.user_profile && self.seed_report.is_none();
        match self.browser.as_ref() {
            Some(running) if fresh => running.is_alive().await && running.is_managed().await,
            _ => false,
        }
    }

    async fn unseen(&self) -> bool {
        match self.browser.as_ref() {
            Some(browser) if self.params.browser.headless => browser.is_managed().await,
            _ => false,
        }
    }

    fn set_seed_profile(&mut self, seed: Option<SeedReport>) {
        if let Some(ref s) = seed {
            self.params.set_seed_profile(Some(s.dir.clone()));
        } else {
            self.params.set_seed_profile(None);
        }
        self.seed_report = seed;
    }

    #[cfg(test)]
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[async_trait]
pub(crate) trait ManagedBrowser: Send + Sync {
    async fn resolved_port(&self) -> u16;
    async fn is_alive(&self) -> bool;
    async fn client(&self) -> crate::handler::chrome_instance::ManagerResult<CdpClient>;
    /// Retrieves a browser-level CDP client for tab management.
    /// Default implementation rejects when the backend cannot provide one.
    async fn browser_client(&self)
    -> crate::handler::chrome_instance::ManagerResult<BrowserClient>;
    /// On-disk profile directory, if the backend exposes one.
    async fn profile_dir(&self) -> Option<std::path::PathBuf> {
        None
    }
    async fn stop(&self) -> crate::handler::chrome_instance::ManagerResult<()>;
    /// Whether the browser was launched here (`false`: a Chrome already
    /// listening on the port was attached, and `stop` only disconnects).
    async fn is_managed(&self) -> bool {
        true
    }
}

#[async_trait]
pub(crate) trait BrowserLauncher: Send + Sync {
    async fn launch(
        &self,
        config: BrowserConfig,
    ) -> crate::handler::chrome_instance::ManagerResult<Box<dyn ManagedBrowser>>;
    /// Whether a program that is not a Chrome to attach to listens on
    /// `port`, where one would be launched. Defaults to `false`.
    async fn held_by_another(&self, _host: &str, _port: u16) -> bool {
        false
    }
    /// Whether anything listens on `port` of `host`. Defaults to `false`.
    async fn is_listening(&self, _host: &str, _port: u16) -> bool {
        false
    }
    #[cfg(test)]
    fn as_any(&self) -> &dyn std::any::Any;
}

pub(crate) struct RealBrowser {
    browser: std::sync::Arc<cdp_browser_lite::Browser>,
    id: cdp_browser_lite::BrowserId,
    pool: std::sync::Arc<cdp_browser_lite::BrowserPool>,
}

#[async_trait]
impl ManagedBrowser for RealBrowser {
    async fn resolved_port(&self) -> u16 {
        self.browser.debug_address().await.1
    }

    async fn is_alive(&self) -> bool {
        self.browser.is_alive().await
    }

    async fn client(&self) -> crate::handler::chrome_instance::ManagerResult<CdpClient> {
        self.browser
            .client()
            .await
            .map_err(crate::handler::chrome_instance::ManagerError::from)
    }

    async fn browser_client(
        &self,
    ) -> crate::handler::chrome_instance::ManagerResult<BrowserClient> {
        self.browser
            .browser_client()
            .await
            .map_err(crate::handler::chrome_instance::ManagerError::from)
    }

    async fn profile_dir(&self) -> Option<std::path::PathBuf> {
        self.browser.profile_dir().await
    }

    async fn stop(&self) -> crate::handler::chrome_instance::ManagerResult<()> {
        self.pool
            .close(self.id)
            .await
            .map_err(crate::handler::chrome_instance::ManagerError::from)
    }

    async fn is_managed(&self) -> bool {
        self.browser.is_managed().await
    }
}

pub(crate) struct RealLauncher {
    pub(crate) pool: std::sync::Arc<cdp_browser_lite::BrowserPool>,
}

#[async_trait]
impl BrowserLauncher for RealLauncher {
    async fn launch(
        &self,
        config: BrowserConfig,
    ) -> crate::handler::chrome_instance::ManagerResult<Box<dyn ManagedBrowser>> {
        let id = self
            .pool
            .open(config)
            .await
            .map_err(crate::handler::chrome_instance::ManagerError::from)?;
        let browser = self.pool.get(id).await;
        let Some(browser) = browser else {
            return Err(crate::handler::chrome_instance::manager_error!(
                "browser entry missing for {:?}",
                id
            ));
        };
        Ok(Box::new(RealBrowser {
            browser,
            id,
            pool: self.pool.clone(),
        }))
    }

    async fn held_by_another(&self, host: &str, port: u16) -> bool {
        self.is_listening(host, port).await
            && !cdp_browser_lite::probe::is_chrome_cdp(host, port).await
    }

    async fn is_listening(&self, host: &str, port: u16) -> bool {
        cdp_browser_lite::probe::is_port_open(host, port, PORT_TIMEOUT).await
    }

    #[cfg(test)]
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[cfg(test)]
pub(crate) struct FakeBrowser {
    pub(crate) resolved_port: u16,
    pub(crate) alive: std::sync::atomic::AtomicBool,
    pub(crate) stopped: std::sync::atomic::AtomicBool,
    pub(crate) stop_calls: std::sync::atomic::AtomicU32,
    /// Makes `stop` fail, as a browser that cannot be killed.
    pub(crate) fail_stop: std::sync::atomic::AtomicBool,
    /// Found running on the port instead of launched.
    pub(crate) attached: std::sync::atomic::AtomicBool,
}

#[cfg(test)]
impl FakeBrowser {
    pub(crate) fn new(resolved_port: u16) -> Self {
        Self {
            resolved_port,
            alive: std::sync::atomic::AtomicBool::new(true),
            stopped: std::sync::atomic::AtomicBool::new(false),
            stop_calls: std::sync::atomic::AtomicU32::new(0),
            fail_stop: std::sync::atomic::AtomicBool::new(false),
            attached: std::sync::atomic::AtomicBool::new(false),
        }
    }

    pub(crate) fn kill(&self) {
        self.alive.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

#[cfg(test)]
#[async_trait]
impl ManagedBrowser for FakeBrowser {
    async fn resolved_port(&self) -> u16 {
        self.resolved_port
    }

    async fn is_alive(&self) -> bool {
        self.alive.load(std::sync::atomic::Ordering::SeqCst)
    }

    async fn client(&self) -> crate::handler::chrome_instance::ManagerResult<CdpClient> {
        Err(crate::handler::chrome_instance::manager_error!(
            "FakeBrowser::client is not implemented; tests should not reach this path"
        ))
    }

    async fn browser_client(
        &self,
    ) -> crate::handler::chrome_instance::ManagerResult<BrowserClient> {
        Err(crate::handler::chrome_instance::manager_error!(
            "FakeBrowser::browser_client is not implemented; tests should not reach this path"
        ))
    }

    async fn stop(&self) -> crate::handler::chrome_instance::ManagerResult<()> {
        self.stop_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.fail_stop.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(crate::handler::chrome_instance::manager_error!(
                "FakeBrowser: stop failed"
            ));
        }
        self.stopped
            .store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    async fn is_managed(&self) -> bool {
        !self.attached.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[cfg(test)]
pub(crate) struct FakeLauncher {
    pub(crate) configs: std::sync::Mutex<Vec<BrowserConfig>>,
    pub(crate) next: std::sync::Mutex<std::collections::VecDeque<FakeBrowser>>,
    pub(crate) launch_count: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    pub(crate) launched: std::sync::Mutex<Vec<std::sync::Arc<FakeBrowser>>>,
}

#[cfg(test)]
impl FakeLauncher {
    pub(crate) fn new(initial: FakeBrowser) -> Self {
        Self {
            configs: std::sync::Mutex::new(Vec::new()),
            next: std::sync::Mutex::new(std::collections::VecDeque::from(vec![initial])),
            launch_count: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            launched: std::sync::Mutex::new(Vec::new()),
        }
    }

    pub(crate) fn script(sequence: Vec<FakeBrowser>) -> Self {
        Self {
            configs: std::sync::Mutex::new(Vec::new()),
            next: std::sync::Mutex::new(std::collections::VecDeque::from(sequence)),
            launch_count: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            launched: std::sync::Mutex::new(Vec::new()),
        }
    }
}

#[cfg(test)]
#[async_trait]
impl BrowserLauncher for FakeLauncher {
    async fn launch(
        &self,
        config: BrowserConfig,
    ) -> crate::handler::chrome_instance::ManagerResult<Box<dyn ManagedBrowser>> {
        self.configs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(config);
        self.launch_count
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let next = self
            .next
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop_front()
            .ok_or_else(|| {
                crate::handler::chrome_instance::manager_error!(
                    "FakeLauncher: no scripted FakeBrowser left"
                )
            })?;
        let arc = std::sync::Arc::new(next);
        self.launched
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(arc.clone());
        Ok(Box::new(FakeBrowserHandle(arc)))
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[cfg(test)]
struct FakeBrowserHandle(std::sync::Arc<FakeBrowser>);

#[cfg(test)]
#[async_trait]
impl ManagedBrowser for FakeBrowserHandle {
    async fn resolved_port(&self) -> u16 {
        self.0.resolved_port().await
    }

    async fn is_alive(&self) -> bool {
        self.0.is_alive().await
    }

    async fn client(&self) -> crate::handler::chrome_instance::ManagerResult<CdpClient> {
        Err(crate::handler::chrome_instance::manager_error!(
            "FakeBrowserHandle::client is not implemented; tests should not reach this path"
        ))
    }

    async fn browser_client(
        &self,
    ) -> crate::handler::chrome_instance::ManagerResult<BrowserClient> {
        self.0.browser_client().await
    }

    async fn stop(&self) -> crate::handler::chrome_instance::ManagerResult<()> {
        self.0.stop().await
    }

    async fn is_managed(&self) -> bool {
        self.0.is_managed().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::chrome_instance::ChromeManager;
    use crate::handler::chrome_instance::launch::LaunchParams;

    fn params(port: u16) -> LaunchParams {
        LaunchParams::new(
            "127.0.0.1".into(),
            port,
            crate::cli::BrowserFlags {
                headless: true,
                ..Default::default()
            },
        )
    }

    /// AUD-LC-06: a Chrome found already running on the port (attached, not
    /// launched) is told apart from one this manager launched.
    #[tokio::test]
    async fn attached_browser_is_reported() {
        let launched = FakeBrowser::new(9222);
        let found = FakeBrowser::new(9222);
        found
            .attached
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let launcher = FakeLauncher::script(vec![launched, found]);
        let mut mgr = CdpBrowserManager::new(params(9222), Box::new(launcher));
        assert!(!mgr.is_attached().await, "nothing ensured yet");
        mgr.ensure_instance().await.unwrap();
        assert!(!mgr.is_attached().await);
        mgr.stop_instance().await.unwrap();
        mgr.ensure_instance().await.unwrap();
        assert!(mgr.is_attached().await);
    }

    /// IDLE-02 (#260): `--idle-timeout` stops only a Chrome this manager
    /// launched and runs, headless, on a fresh profile: never one it
    /// attached to, a headed one, the user's profile or a copy of their
    /// cookies, a dead one, or none.
    #[tokio::test]
    async fn only_launched_headless_fresh_chromes_are_idle_stoppable() {
        // Given managers in each of those states
        let launched = |params: LaunchParams, browser: FakeBrowser| {
            let mut mgr = CdpBrowserManager::new(params, Box::new(FakeLauncher::new(browser)));
            async move {
                mgr.ensure_instance().await.unwrap();
                mgr
            }
        };
        let flags = |headless, user_profile| {
            let browser = crate::cli::BrowserFlags {
                headless,
                user_profile,
                ..Default::default()
            };
            LaunchParams::new("127.0.0.1".into(), 9222, browser)
        };
        let owned = launched(params(9222), FakeBrowser::new(9222)).await;
        let found = FakeBrowser::new(9222);
        found
            .attached
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let attached = launched(params(9222), found).await;
        let headed = launched(flags(false, false), FakeBrowser::new(9222)).await;
        let user = launched(flags(true, true), FakeBrowser::new(9222)).await;
        let mut seeded = CdpBrowserManager::new(
            params(9222),
            Box::new(FakeLauncher::new(FakeBrowser::new(9222))),
        );
        seeded.set_seed_profile(Some(
            crate::handler::chrome_instance::cookie_seed::test_seed(),
        ));
        seeded.ensure_instance().await.unwrap();
        let dead = launched(params(9222), FakeBrowser::new(9222)).await;
        let fake: &FakeLauncher = dead.launcher.as_any().downcast_ref().unwrap();
        fake.launched.lock().unwrap()[0].kill();
        let idle = CdpBrowserManager::new(
            params(9222),
            Box::new(FakeLauncher::new(FakeBrowser::new(9222))),
        );
        // Then only the launched, headless, fresh one may be stopped
        assert!(owned.idle_stoppable().await);
        for (name, mgr) in [
            ("attached", attached),
            ("headed", headed),
            ("user profile", user),
            ("seeded", seeded),
            ("dead", dead),
            ("not launched", idle),
        ] {
            assert!(!mgr.idle_stoppable().await, "{name}");
        }
    }

    /// #397: a `--port` another program has fails, naming it: Chrome was
    /// launched on another port, and nobody was told.
    #[tokio::test]
    async fn a_port_another_program_has_is_refused() {
        // Given a program that is not a Chrome on a port
        let holder = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = holder.local_addr().unwrap().port();
        tokio::spawn(async move { while holder.accept().await.is_ok() {} });
        // When the server was started with that port, Then it says so
        let pool = std::sync::Arc::new(cdp_browser_lite::BrowserPool::new());
        let mut mgr = CdpBrowserManager::new(params(port), Box::new(RealLauncher { pool }));
        let refused = mgr.ensure_instance().await.unwrap_err().to_string();
        assert!(refused.contains(&format!("port {port}")), "{refused}");
        assert!(refused.contains("another --port"), "{refused}");
        // And only a port the operator named on this host is looked at
        let user = crate::cli::BrowserFlags {
            user_profile: true,
            ..Default::default()
        };
        let asked = |host: &str, port: Option<u16>, flags| {
            LaunchParams::new(host.into(), port, flags).asked_port()
        };
        assert_eq!(asked("localhost", Some(port), user), Some(port));
        assert_eq!(asked("127.0.0.1", None, user), None);
        assert_eq!(asked("10.0.0.5", Some(port), user), None);
    }

    /// #393: nobody sees a Chrome this manager launched headless; one with
    /// a window, one it attached to and none are not that.
    #[tokio::test]
    async fn only_a_launched_headless_chrome_is_unseen() {
        // Given managers of a headless Chrome, of one with a window and of
        // one found running
        let ensured = async |params: LaunchParams, attached: bool| {
            let browser = FakeBrowser::new(9222);
            let there = &browser.attached;
            there.store(attached, std::sync::atomic::Ordering::SeqCst);
            let mut mgr = CdpBrowserManager::new(params, Box::new(FakeLauncher::new(browser)));
            let before = mgr.unseen().await;
            mgr.ensure_instance().await.unwrap();
            (before, mgr.unseen().await)
        };
        let window = LaunchParams::new("127.0.0.1".into(), 9222, Default::default());
        // Then only the first is unseen, once launched
        assert_eq!(ensured(params(9222), false).await, (false, true));
        assert_eq!(ensured(window, false).await, (false, false));
        assert_eq!(ensured(params(9222), true).await, (false, false));
    }

    #[tokio::test]
    async fn given_no_browser_when_ensure_instance_then_launches_once() {
        let launcher = FakeLauncher::new(FakeBrowser::new(9222));
        let mut mgr = CdpBrowserManager::new(params(9222), Box::new(launcher));
        mgr.ensure_instance().await.unwrap();
        assert_eq!(mgr.get_port(), 9222);
    }

    #[tokio::test]
    async fn given_live_browser_when_ensure_instance_then_does_not_relaunch() {
        let launcher = FakeLauncher::new(FakeBrowser::new(9222));
        let mut mgr = CdpBrowserManager::new(params(9222), Box::new(launcher));
        mgr.ensure_instance().await.unwrap();
        mgr.ensure_instance().await.unwrap();
        let fake: &FakeLauncher = mgr
            .launcher
            .as_any()
            .downcast_ref::<FakeLauncher>()
            .expect("launcher must be the FakeLauncher");
        assert_eq!(
            fake.launch_count.load(std::sync::atomic::Ordering::SeqCst),
            1
        );
    }

    /// AUD-LC-04: a browser that died is reported, not relaunched behind
    /// the agent's back (the relaunch left every tab and connection stale);
    /// stopping it (what `restart_browser` does) allows a fresh launch.
    #[tokio::test]
    async fn dead_browser_is_reported_until_stopped() {
        let launcher = FakeLauncher::script(vec![FakeBrowser::new(9222), FakeBrowser::new(9333)]);
        let mut mgr = CdpBrowserManager::new(params(9222), Box::new(launcher));
        mgr.ensure_instance().await.unwrap();
        assert!(!mgr.crashed().await);
        let first = {
            let fake: &FakeLauncher = mgr
                .launcher
                .as_any()
                .downcast_ref::<FakeLauncher>()
                .expect("launcher must be the FakeLauncher");
            fake.launched.lock().unwrap().first().cloned().unwrap()
        };
        first.kill();
        assert!(mgr.crashed().await);
        let error = mgr.ensure_instance().await.unwrap_err().to_string();
        assert!(error.contains("restart_browser"), "{error}");
        mgr.stop_instance().await.unwrap();
        assert!(!mgr.crashed().await);
        mgr.ensure_instance().await.unwrap();
        assert_eq!(mgr.get_port(), 9333);
    }

    #[tokio::test]
    async fn given_running_browser_when_stop_instance_then_browser_is_dropped() {
        let launcher = FakeLauncher::new(FakeBrowser::new(9222));
        let mut mgr = CdpBrowserManager::new(params(9222), Box::new(launcher));
        mgr.ensure_instance().await.unwrap();
        mgr.stop_instance().await.unwrap();
        assert!(mgr.browser.is_none());
    }

    #[tokio::test]
    async fn given_no_browser_when_stop_instance_then_succeeds() {
        let launcher = FakeLauncher::new(FakeBrowser::new(9222));
        let mut mgr = CdpBrowserManager::new(params(9222), Box::new(launcher));
        mgr.stop_instance().await.unwrap();
    }

    #[tokio::test]
    async fn given_stopped_browser_when_ensure_instance_then_launches_fresh_instance() {
        let launcher = FakeLauncher::script(vec![FakeBrowser::new(9222), FakeBrowser::new(9444)]);
        let mut mgr = CdpBrowserManager::new(params(9222), Box::new(launcher));
        mgr.ensure_instance().await.unwrap();
        mgr.stop_instance().await.unwrap();
        mgr.ensure_instance().await.unwrap();
        assert_eq!(mgr.get_port(), 9444);
    }

    #[tokio::test]
    async fn given_reassigned_port_when_get_port_then_returns_resolved_port() {
        let launcher = FakeLauncher::new(FakeBrowser::new(9333));
        let mut mgr = CdpBrowserManager::new(params(9222), Box::new(launcher));
        mgr.ensure_instance().await.unwrap();
        assert_eq!(mgr.get_port(), 9333);
    }

    #[tokio::test]
    async fn given_no_browser_when_get_port_then_returns_configured_port() {
        let launcher = FakeLauncher::new(FakeBrowser::new(9222));
        let mgr = CdpBrowserManager::new(params(9222), Box::new(launcher));
        assert_eq!(mgr.get_port(), 9222);
    }

    #[tokio::test]
    async fn given_stopped_browser_when_get_port_then_returns_configured_port() {
        let launcher = FakeLauncher::new(FakeBrowser::new(9222));
        let mut mgr = CdpBrowserManager::new(params(9222), Box::new(launcher));
        mgr.ensure_instance().await.unwrap();
        mgr.stop_instance().await.unwrap();
        assert_eq!(mgr.get_port(), 9222);
    }

    #[tokio::test]
    async fn given_proxy_set_when_ensure_instance_then_config_carries_proxy() {
        let launcher = FakeLauncher::new(FakeBrowser::new(9222));
        let mut mgr = CdpBrowserManager::new(params(9222), Box::new(launcher));
        mgr.set_proxy(Some("http://proxy.example.com:8080".into()));
        mgr.ensure_instance().await.unwrap();
    }

    /// AUD-LC-01 / AUD-EV-09: a seed replaced before use, and the seed of a
    /// browser whose stop fails, are deleted (copies of the user's cookies
    /// used to stay in the temp directory).
    #[tokio::test]
    async fn seeds_are_deleted_when_replaced_or_when_stop_fails() {
        // Given a manager seeded twice before its first launch
        let browser = FakeBrowser::new(9222);
        browser
            .fail_stop
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let mut mgr = CdpBrowserManager::new(params(9222), Box::new(FakeLauncher::new(browser)));
        let (first, second) = (
            crate::handler::chrome_instance::cookie_seed::test_seed(),
            crate::handler::chrome_instance::cookie_seed::test_seed(),
        );
        let (first_dir, second_dir) = (first.dir.clone(), second.dir.clone());
        mgr.set_seed_profile(Some(first));
        mgr.set_seed_profile(Some(second));
        // Then the replaced one is gone
        assert!(!first_dir.exists());
        assert!(second_dir.exists());
        // And when the browser launched with it fails to stop
        mgr.ensure_instance().await.unwrap();
        assert!(mgr.stop_instance().await.is_err());
        // Then its seed is gone too
        assert!(!second_dir.exists());
    }

    #[tokio::test]
    async fn given_no_browser_when_client_requested_then_errors() {
        let launcher = FakeLauncher::new(FakeBrowser::new(9222));
        let mgr = CdpBrowserManager::new(params(9222), Box::new(launcher));
        let res = mgr.client().await;
        assert!(res.is_err(), "client() with no browser must error");
    }
}
