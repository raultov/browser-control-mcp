//! Firefox's parent process, as its debugger (RDP) port gives it, and
//! whether that port is the browser's own.

use bidi_browser_lite::Browser;
use bidi_browser_lite::bidi_lite::rdp::client::RdpClient;
use serde_json::{Value, json};
use std::time::Duration;

/// How long a Firefox just launched may take to say which process it is.
const IDENTITY: Duration = Duration::from_secs(5);

/// The target of Firefox's parent process: its console actor and its
/// process id, among others.
pub(crate) async fn process(client: &RdpClient) -> Option<Value> {
    let process = client.request("root", "getProcess", json!({"id": 0})).await;
    let process = process.ok()?.body;
    let descriptor = process["processDescriptor"]["actor"].as_str()?;
    let target = client.request(descriptor, "getTarget", json!({})).await;
    Some(target.ok()?.body["process"].take())
}

/// Whether the debugger port of `browser` is another Firefox's (#394). It is
/// picked before Firefox is launched, and another one may take it first:
/// Firefox then runs without a debugger, and says so nowhere. Both sides
/// name their process; one that does not is taken for ours.
pub(crate) async fn is_anothers(browser: &Browser) -> bool {
    let named = async {
        let session = browser.client().await.ok()?.session()?;
        let debugger = browser.rdp_client().await.ok()?;
        let process = process(&debugger).await?;
        let ours = session.capabilities.get("moz:processID");
        Some(differ(ours, &process["processID"]))
    };
    let named = tokio::time::timeout(IDENTITY, named).await;
    named.ok().flatten().unwrap_or(false)
}

/// Whether both process ids are known, and are not the same.
fn differ(ours: Option<&Value>, debuggers: &Value) -> bool {
    let ours = ours.and_then(Value::as_u64);
    let both = ours.zip(debuggers.as_u64());
    both.is_some_and(|(ours, debuggers)| ours != debuggers)
}

#[cfg(test)]
mod tests {
    use super::super::test_support as ts;
    use super::*;

    /// #394: a debugger port that answers as another process is another
    /// Firefox's; the same one is ours, and so is one when either side does
    /// not say which it is.
    #[tokio::test]
    async fn a_debugger_of_another_process_is_anothers() {
        // Given a Firefox and a debugger port captured from two of them
        let mock = ts::firefox_with_debugger().await;
        let handler = ts::handler(&mock);
        let session = handler.firefox(None).await.unwrap();
        let browser = session.browser().await.unwrap();
        // When their processes are compared, Then the port is another's
        assert!(is_anothers(&browser).await);
        ts::stop(&handler).await;
        // And only two known processes that differ say so
        assert!(differ(Some(&json!(12)), &json!(34)));
        assert!(!differ(Some(&json!(12)), &json!(12)));
        assert!(!differ(None, &json!(12)));
        assert!(!differ(Some(&json!(12)), &Value::Null));
    }
}
