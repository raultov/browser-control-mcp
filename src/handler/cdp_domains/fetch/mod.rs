pub mod enable_proxy_auth;
pub mod mock_route;
pub(crate) mod unseen_logins;

use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::Mutex;

use super::cdp_target::CdpTarget;
use super::event_pump::ListenerHandles;

/// A proxy-auth handler: its tasks (aborted on drop) and the session its
/// `Fetch` runs in.
pub(crate) struct ProxyAuth {
    pub(crate) tasks: ListenerHandles,
    pub(crate) fetch: CdpTarget,
}

/// Proxy-auth handlers of one instance, keyed by the `tab_id` they were
/// enabled with (`None` = the active tab). Dropping an entry aborts its
/// tasks.
pub(crate) type ProxyAuthTasks = Arc<Mutex<HashMap<Option<String>, ProxyAuth>>>;
