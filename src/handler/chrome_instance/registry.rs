use crate::handler::{BrowserSession, BrowserVersion};
use crate::util::sync::{read, write};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::RwLock;

pub type InstanceId = String;

#[derive(Debug, Clone, ::serde::Serialize, ::serde::Deserialize)]
pub struct InstanceDescriptor {
    pub id: InstanceId,
    /// The browser this instance runs, for its whole life.
    pub browser: crate::backend::BrowserKind,
    pub label: Option<String>,
    pub host: String,
    pub port: u16,
    pub profile_dir: Option<PathBuf>,
    pub features: Vec<String>,
    pub is_default: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub browser_version: Option<BrowserVersion>,
}

impl InstanceDescriptor {
    /// The descriptor of the lazily launched `default` instance.
    pub fn default_instance(port: u16, features: Vec<String>) -> Self {
        Self {
            id: "default".to_string(),
            browser: crate::backend::BrowserKind::Chrome,
            label: None,
            host: "127.0.0.1".to_string(), // approximation
            port,
            profile_dir: None, // lazy
            features,
            is_default: true,
            browser_version: None,
        }
    }
}

/// The session of an instance, whichever its browser.
#[derive(Clone)]
pub(crate) enum AnySession {
    Chrome(Arc<BrowserSession>),
    Firefox(Arc<crate::backend::bidi::session::FirefoxSession>),
}

/// Sessions and their descriptors behind **one** lock: two locks taken in
/// different orders by different operations could deadlock.
#[derive(Default)]
struct RegistryState {
    sessions: HashMap<InstanceId, Arc<BrowserSession>>,
    firefox: HashMap<InstanceId, Arc<crate::backend::bidi::session::FirefoxSession>>,
    descriptors: HashMap<InstanceId, InstanceDescriptor>,
    /// The instances being launched, each held by its [`Planned`], with the
    /// session of those whose browser may have started.
    launching: HashMap<InstanceId, Option<AnySession>>,
}

impl RegistryState {
    /// Whether an instance has `id`: the default one (known before its
    /// first use launches it), one open, or one being launched.
    fn is_taken(&self, id: &str) -> bool {
        self.descriptors.contains_key(id)
            || self.sessions.contains_key(id)
            || self.firefox.contains_key(id)
            || self.launching.contains_key(id)
    }
}

/// An instance about to be launched ([`Registry::plan`]): its id is its
/// own from before its browser starts, until this is dropped (it is
/// registered by then, or was not launched). Of two calls sent at once,
/// each saw the id free, and one failed once its browser had started.
pub(crate) struct Planned<'a> {
    registry: &'a Registry,
    pub(crate) desc: InstanceDescriptor,
}

impl Planned<'_> {
    /// Has a shutdown stop `session`, whose browser starts next: one still
    /// being launched was in no list, and stayed running (#457). Refused once
    /// the server is shutting down.
    pub(crate) fn track(&self, session: AnySession) -> Result<(), String> {
        let mut state = write(&self.registry.state);
        if self.registry.is_closing() {
            return Err("The server is shutting down; no browser is launched".to_string());
        }
        state.launching.insert(self.desc.id.clone(), Some(session));
        Ok(())
    }
}

impl Drop for Planned<'_> {
    fn drop(&mut self) {
        write(&self.registry.state).launching.remove(&self.desc.id);
    }
}

pub(crate) struct Registry {
    state: RwLock<RegistryState>,
    counter: std::sync::atomic::AtomicUsize,
    pub(crate) max_instances: std::sync::atomic::AtomicUsize,
    /// Set when the server starts shutting down: no tool may launch anything.
    closing: std::sync::atomic::AtomicBool,
}

impl Registry {
    pub fn register_descriptor(&self, desc: InstanceDescriptor) {
        write(&self.state).descriptors.insert(desc.id.clone(), desc);
    }
    pub fn new(max_instances: usize) -> Self {
        Self {
            state: RwLock::new(RegistryState::default()),
            counter: std::sync::atomic::AtomicUsize::new(2), // start at 2 since "default" is 1 conceptually
            max_instances: std::sync::atomic::AtomicUsize::new(max_instances),
            closing: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// Marks the server as shutting down (irreversible).
    pub(crate) fn close(&self) {
        self.closing
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Whether the server is shutting down.
    pub(crate) fn is_closing(&self) -> bool {
        self.closing.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn get_session(&self, id: &str) -> Option<Arc<BrowserSession>> {
        read(&self.state).sessions.get(id).cloned()
    }

    pub fn add_session(
        &self,
        desc: InstanceDescriptor,
        session: Arc<BrowserSession>,
    ) -> Result<(), String> {
        self.add_with(desc, |state, id| {
            state.sessions.insert(id, session);
        })
    }

    /// Registers a Firefox instance (same checks as Chrome ones).
    pub(crate) fn add_firefox(
        &self,
        desc: InstanceDescriptor,
        session: Arc<crate::backend::bidi::session::FirefoxSession>,
    ) -> Result<(), String> {
        self.add_with(desc, |state, id| {
            state.firefox.insert(id, session);
        })
    }

    /// Checks, records the descriptor and lets `insert` store the session,
    /// all under one lock.
    fn add_with(
        &self,
        desc: InstanceDescriptor,
        insert: impl FnOnce(&mut RegistryState, InstanceId),
    ) -> Result<(), String> {
        let mut state = write(&self.state);
        self.check_can_add(&state, &desc)?;
        let id = desc.id.clone();
        state.descriptors.insert(id.clone(), desc);
        insert(&mut state, id);
        Ok(())
    }

    /// The instance `open_instance` launches next, holding its id: its
    /// `label`, else the next `<browser>-N` (D27) no instance has (#419:
    /// the label of another one may be it). Refused, before anything is
    /// launched, past the cap or when the label is taken.
    pub(crate) fn plan(
        &self,
        label: Option<&str>,
        browser: crate::backend::BrowserKind,
    ) -> Result<Planned<'_>, String> {
        let mut state = write(&self.state);
        let id = match label {
            Some(label) => label.to_string(),
            None => self.generate_id(&state, browser),
        };
        if state.launching.contains_key(&id) {
            return Err(id_taken(&id));
        }
        let desc = InstanceDescriptor {
            id: id.clone(),
            browser,
            label: label.map(str::to_string),
            is_default: false,
            ..InstanceDescriptor::default_instance(0, Vec::new())
        };
        self.check_can_add(&state, &desc)?;
        state.launching.insert(id, None);
        Ok(Planned {
            registry: self,
            desc,
        })
    }

    /// A fresh `<browser>-N` id. Each number is given once: the id of an
    /// instance that was closed is not another one's later.
    fn generate_id(
        &self,
        state: &RegistryState,
        browser: crate::backend::BrowserKind,
    ) -> InstanceId {
        loop {
            let number = self
                .counter
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let id = format!("{}-{number}", browser.name());
            if !state.is_taken(&id) {
                return id;
            }
        }
    }

    fn check_can_add(
        &self,
        state: &RegistryState,
        desc: &InstanceDescriptor,
    ) -> Result<(), String> {
        let max = self.max_instances.load(std::sync::atomic::Ordering::SeqCst);
        // The default instance always exists: its slot is held until its
        // first use registers it (#134: other instances filled the cap and
        // left it unusable).
        let default = "default";
        let default_pending = !desc.is_default
            && !state.sessions.contains_key(default)
            && !state.firefox.contains_key(default);
        if state.sessions.len() + state.firefox.len() + usize::from(default_pending) >= max {
            return Err(format!(
                "Instance limit reached ({max}, the default instance included)"
            ));
        }
        // The default instance's descriptor exists before its session: only
        // the default instance itself may take that id.
        let reserved = !desc.is_default && state.descriptors.contains_key(&desc.id);
        if reserved || state.sessions.contains_key(&desc.id) || state.firefox.contains_key(&desc.id)
        {
            return Err(id_taken(&desc.id));
        }
        if let Some(ref label) = desc.label
            && let Some(existing) = state
                .descriptors
                .values()
                .find(|d| d.label.as_ref() == Some(label))
        {
            return Err(format!(
                "Label '{}' is already in use by instance '{}'",
                label, existing.id
            ));
        }
        Ok(())
    }

    /// The Firefox session `id`, if registered.
    pub(crate) fn get_firefox(
        &self,
        id: &str,
    ) -> Option<Arc<crate::backend::bidi::session::FirefoxSession>> {
        read(&self.state).firefox.get(id).cloned()
    }

    /// Every registered Firefox session with its id.
    pub(crate) fn firefox_sessions(
        &self,
    ) -> Vec<(
        InstanceId,
        Arc<crate::backend::bidi::session::FirefoxSession>,
    )> {
        read(&self.state)
            .firefox
            .iter()
            .map(|(id, s)| (id.clone(), s.clone()))
            .collect()
    }

    /// Updates a descriptor in place (e.g. port and profile once launched).
    pub(crate) fn update_descriptor(&self, id: &str, update: impl FnOnce(&mut InstanceDescriptor)) {
        if let Some(desc) = write(&self.state).descriptors.get_mut(id) {
            update(desc);
        }
    }

    pub fn remove_session(&self, id: &str) -> Option<Arc<BrowserSession>> {
        let mut state = write(&self.state);
        state.descriptors.remove(id);
        state.firefox.remove(id);
        state.sessions.remove(id)
    }

    pub fn list_descriptors(&self) -> Vec<InstanceDescriptor> {
        let state = read(&self.state);
        state
            .descriptors
            .values()
            .cloned()
            .map(|mut desc| {
                if let Some(session) = state.sessions.get(&desc.id)
                    && let Ok(guard) = session.browser_version.try_lock()
                {
                    desc.browser_version = guard.clone();
                }
                desc
            })
            .collect()
    }

    /// Every registered session with its id.
    pub(crate) fn sessions(&self) -> Vec<(InstanceId, Arc<BrowserSession>)> {
        read(&self.state)
            .sessions
            .iter()
            .map(|(id, s)| (id.clone(), s.clone()))
            .collect()
    }

    /// Every session a shutdown stops: the registered ones, and those whose
    /// browser is being launched ([`Planned::track`]).
    pub(crate) fn all_sessions(&self) -> Vec<(InstanceId, AnySession)> {
        let state = read(&self.state);
        let chrome = state.sessions.iter();
        let chrome = chrome.map(|(id, s)| (id, AnySession::Chrome(s.clone())));
        let firefox = state.firefox.iter();
        let firefox = firefox.map(|(id, s)| (id, AnySession::Firefox(s.clone())));
        let launching = state.launching.iter();
        let launching = launching
            .filter(|(id, _)| !state.sessions.contains_key(*id) && !state.firefox.contains_key(*id))
            .filter_map(|(id, session)| Some((id, session.clone()?)));
        let all = chrome.chain(firefox).chain(launching);
        all.map(|(id, session)| (id.clone(), session)).collect()
    }

    /// The browser of instance `id`, if it is registered.
    pub fn browser_of(&self, id: &str) -> Option<crate::backend::BrowserKind> {
        read(&self.state).descriptors.get(id).map(|d| d.browser)
    }
}

/// Why an instance cannot have `id`.
fn id_taken(id: &str) -> String {
    format!("Instance id '{id}' already exists")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::McpHandler;

    fn descriptor(id: &str) -> InstanceDescriptor {
        InstanceDescriptor {
            id: id.to_string(),
            browser: crate::backend::BrowserKind::Chrome,
            label: Some(id.to_string()),
            host: "127.0.0.1".into(),
            port: 0,
            profile_dir: None,
            features: vec![],
            is_default: false,
            browser_version: None,
        }
    }

    /// BKD-05 / BKD-04 / BKD-01: generated ids carry the browser name; an
    /// instance keeps its browser; the default one follows `--browser`.
    #[test]
    fn instance_ids_and_browsers() {
        // Given a registry
        let registry = Registry::new(8);
        // When ids are generated and a Firefox instance is registered
        let planned = |browser| registry.plan(None, browser).unwrap().desc.clone();
        let chrome = planned(crate::backend::BrowserKind::Chrome).id;
        let desc = planned(crate::backend::BrowserKind::Firefox);
        let firefox = desc.id.clone();
        let session = Arc::new(crate::backend::bidi::session::FirefoxSession::new(
            Default::default(),
        ));
        registry.add_firefox(desc, session).unwrap();
        // Then the ids name their browser and the instance stays Firefox
        assert!(chrome.starts_with("chrome-") && firefox.starts_with("firefox-"));
        assert_eq!(
            registry.browser_of(&firefox),
            Some(crate::backend::BrowserKind::Firefox)
        );
        use clap::Parser;
        let args = crate::Args::parse_from(["browser-control-mcp", "--browser", "firefox"]);
        let handler = crate::build_handler(args, Default::default());
        assert_eq!(
            handler.browser_of(None),
            crate::backend::BrowserKind::Firefox
        );
    }

    /// BKD-09: The instance cap is checked before launching.
    #[test]
    fn instance_cap_checked_before_launch() {
        // Given a registry full at one instance besides the default's slot
        let registry = Registry::new(2);
        let session = McpHandler::new_test().default_session.clone();
        registry.add_session(descriptor("a"), session).unwrap();
        // When another instance is planned
        let planned = registry.plan(Some("b"), crate::backend::BrowserKind::Chrome);
        // Then it is refused before anything is launched
        assert!(planned.is_err_and(|e| e.contains("limit")));
    }

    /// #419: the id generated for an instance without a label is one no
    /// instance has, whichever its browser: neither an open one's label nor
    /// one being launched, whose browser may take a second to start (of two
    /// calls sent at once, one failed after launching its own).
    #[test]
    fn a_generated_id_is_no_other_instances() {
        use crate::backend::BrowserKind::{Chrome, Firefox};
        // Given one open labelled `chrome-2`, one being launched as `chrome-3`
        let registry = Registry::new(8);
        let session = McpHandler::new_test().default_session.clone();
        registry
            .add_session(descriptor("chrome-2"), session)
            .unwrap();
        let launching = registry.plan(Some("chrome-3"), Firefox).unwrap();
        // When others are planned without a label
        let first = registry.plan(None, Chrome).unwrap();
        let second = registry.plan(None, Firefox).unwrap();
        // Then each gets the next free number
        assert_eq!(
            (&*first.desc.id, first.desc.label.clone()),
            ("chrome-4", None)
        );
        assert_eq!(second.desc.id, "firefox-5");
        assert_eq!(second.desc.browser, Firefox);
        // And a label being launched, or a generated id, is refused at once
        for taken in ["chrome-3", "chrome-4"] {
            let refused = registry.plan(Some(taken), Chrome);
            assert!(
                refused.is_err_and(|e| e.contains("already exists")),
                "{taken}"
            );
        }
        // But one whose browser did not start leaves its label free
        drop(launching);
        assert!(registry.plan(Some("chrome-3"), Chrome).is_ok());
    }

    /// #134: the default instance always exists, so its slot is held before
    /// its first use registers it: other instances cannot fill the cap and
    /// leave it unusable.
    #[test]
    fn the_default_instance_keeps_its_slot() {
        // Given a cap of two and an unused default instance
        let registry = Registry::new(2);
        let session = McpHandler::new_test().default_session.clone();
        // When other instances are opened
        registry
            .add_session(descriptor("a"), session.clone())
            .unwrap();
        let refused = registry.add_session(descriptor("b"), session.clone());
        // Then only one fits, the other is refused naming the default's slot
        assert!(refused.is_err_and(|e| e.contains("limit reached") && e.contains("default")));
        // And the default instance still registers on its first use
        let default = InstanceDescriptor::default_instance(0, vec![]);
        assert!(registry.add_session(default, session.clone()).is_ok());
        let chrome = crate::backend::BrowserKind::Chrome;
        assert!(registry.plan(Some("c"), chrome).is_err());
    }

    /// REV-04: no other instance can take the id of the default instance
    /// (registered before its browser is launched) or of any other one.
    #[test]
    fn default_and_known_ids_are_reserved() {
        // Given a registry that knows the default instance
        let registry = Registry::new(8);
        registry.register_descriptor(InstanceDescriptor::default_instance(9222, vec![]));
        let session = McpHandler::new_test().default_session.clone();
        // When an instance labelled "default" is added
        let taken = registry.add_session(descriptor("default"), session.clone());
        // Then it is refused, and the default descriptor is untouched
        assert!(taken.is_err_and(|e| e.contains("already exists")));
        assert!(registry.list_descriptors().iter().any(|d| d.is_default));
        // But the default instance itself still registers its session
        let mut default = InstanceDescriptor::default_instance(9222, vec![]);
        default.browser = crate::backend::BrowserKind::Firefox;
        let firefox = Arc::new(crate::backend::bidi::session::FirefoxSession::new(
            Default::default(),
        ));
        assert!(registry.add_firefox(default, firefox).is_ok());
    }

    /// SEC-14: Registry operations cannot deadlock.
    #[tokio::test(flavor = "multi_thread", worker_threads = 8)]
    async fn registry_operations_do_not_deadlock() {
        // Given a registry and a session to register
        let registry = Arc::new(Registry::new(usize::MAX));
        let session = McpHandler::new_test().default_session.clone();
        // When 8 tasks add, list and remove sessions 1,000 times concurrently
        let tasks: Vec<_> = (0..8)
            .map(|t| {
                let (registry, session) = (registry.clone(), session.clone());
                tokio::task::spawn_blocking(move || churn(&registry, &session, t))
            })
            .collect();
        // Then all complete within 5 seconds and nothing is left behind
        let all = futures_join(tasks);
        tokio::time::timeout(std::time::Duration::from_secs(5), all)
            .await
            .expect("registry operations deadlocked");
        assert!(registry.list_descriptors().is_empty());
    }

    fn churn(registry: &Registry, session: &Arc<BrowserSession>, task: usize) {
        for i in 0..1000 {
            let id = format!("i-{task}-{i}");
            let _ = registry.add_session(descriptor(&id), session.clone());
            let _ = registry.list_descriptors();
            let _ = registry.remove_session(&id);
        }
    }

    async fn futures_join(tasks: Vec<tokio::task::JoinHandle<()>>) {
        for task in tasks {
            task.await.unwrap();
        }
    }
}
