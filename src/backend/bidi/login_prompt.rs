//! The login prompts of a headless Firefox, closed as they come: nobody
//! sees one to answer it, and no protocol does (`handleUserPrompt` refuses
//! it, Firefox 162). Left open, it held its request for ever (a page's
//! `fetch` never settled), the next page asking for a login took 5 s, and
//! a tab opened in front of it could fail after 10 s: Firefox waits for the
//! tab before it to be hidden, which one showing a prompt may never be.
//!
//! An intercept of the session's own holds each challenge, and it is
//! cancelled, as a person closing the prompt does: the page gets the 401 or
//! the 407. One that another intercept holds too is that one's to answer
//! (`enable_proxy_auth`'s, or one the agent added). A Firefox with a window
//! keeps its prompts, where a person can log in.

use super::proxy::answer_challenges;
use crate::handler::cdp_domains::event_pump::ListenerHandles;
use bidi_browser_lite::{BidiClient, WsResponse};
use serde_json::{Value, json};
use tokio::sync::broadcast::Receiver;

/// Whether the Firefox of `client` shows its prompts to nobody, as it says
/// itself: also one the server attached to.
pub(crate) fn unseen(client: &BidiClient) -> bool {
    let session = client.session();
    session.is_some_and(|session| headless(&session.capabilities))
}

/// Whether the session `capabilities` are a headless Firefox's.
fn headless(capabilities: &Value) -> bool {
    capabilities["moz:headless"] == true
}

/// Closes the login prompts of the session of `client` from now on, when
/// nobody would see them, in a task that `tasks` owns; its intercept.
/// `events` is a receiver made before. Best effort: an older Firefox
/// without the intercept shows them.
pub(crate) async fn close_unseen(
    client: &BidiClient,
    events: Receiver<WsResponse>,
    tasks: &mut ListenerHandles,
) -> Option<String> {
    if !unseen(client) {
        return None;
    }
    let intercept = json!({"phases": ["authRequired"]});
    let added = client.send_raw_command("network.addIntercept", intercept);
    let reply = added.await.ok()?.result?;
    let own = reply["intercept"].as_str()?.to_string();
    let (client, intercept) = (client.clone(), own.clone());
    tasks.push(tokio::spawn(async move {
        let cancel = |params: &Value| cancel_held(params, &intercept);
        answer_challenges(client, events, cancel).await;
    }));
    Some(own)
}

/// Whether the intercept `own` alone holds the request of the
/// `network.authRequired` event `params`.
pub(crate) fn held_alone(params: &Value, own: &str) -> bool {
    let intercepts = params["intercepts"].as_array();
    let alone = intercepts.is_some_and(|held| held.iter().all(|by| by == own) && !held.is_empty());
    params["isBlocked"] == true && alone
}

/// The answer that cancels the challenge `params`, when `own` alone holds it.
fn cancel_held(params: &Value, own: &str) -> Option<Value> {
    let request = params.pointer("/request/request")?.as_str()?;
    held_alone(params, own).then(|| json!({"request": request, "action": "cancel"}))
}

#[cfg(test)]
mod tests {
    use super::super::test_support as ts;
    use super::*;
    use bidi_browser_lite::test_support::MockFirefox;

    /// A challenge of request `id` held by `intercepts`.
    fn challenge(id: &str, intercepts: &[&str]) -> Value {
        json!({"context": "ctx-0", "navigation": null, "isBlocked": !intercepts.is_empty(),
            "intercepts": intercepts, "request": {"request": id, "url": "http://a/", "method": "GET"},
            "response": {"status": 401, "headers": []}})
    }

    /// Only a Firefox that says it is headless has its prompts closed: in a
    /// window a person can answer them.
    #[test]
    fn a_firefox_with_a_window_keeps_its_prompts() {
        // Given what Firefox says of itself, Then only a headless one counts
        assert!(headless(&json!({"moz:headless": true})));
        assert!(!headless(&json!({"moz:headless": false})));
        assert!(!headless(&json!({"browserName": "firefox"})));
    }

    /// A headless Firefox's login prompts are cancelled as they come (one
    /// left open made the next open_tab fail after 10 s), unless another
    /// intercept holds the request too, which answers it.
    #[tokio::test]
    async fn unseen_prompts_are_cancelled_unless_another_intercept_holds_them() {
        // Given a session on a headless Firefox
        let mock = MockFirefox::start(false).await.unwrap();
        mock.bidi()
            .respond_with("network.addIntercept", |_| json!({"intercept": "own"}));
        let handler = ts::handler(&mock);
        handler
            .firefox(None)
            .await
            .unwrap()
            .browser()
            .await
            .unwrap();
        let added = &mock.bidi().commands_named("network.addIntercept")[0];
        assert_eq!(added.params, json!({"phases": ["authRequired"]}));
        // When requests ask for a login: one an intercept of the agent's
        // holds too, one nothing holds, and one the session's alone does
        let bidi = mock.bidi();
        bidi.emit("network.authRequired", challenge("R1", &["own", "agent"]));
        bidi.emit("network.authRequired", challenge("R2", &[]));
        bidi.emit("network.authRequired", challenge("R3", &["own"]));
        // Then the last alone is cancelled
        let answered = bidi.wait_for_command("network.continueWithAuth", ts::WAIT);
        let cancel = json!({"request": "R3", "action": "cancel"});
        assert_eq!(answered.await.unwrap().params, cancel);
        assert_eq!(bidi.count("network.continueWithAuth"), 1);
        ts::stop(&handler).await;
    }
}
