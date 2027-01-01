//! The world the server's snippets run in on Chrome ([`WORLD`], #443): an
//! isolated world of the document, as an extension's script has. Chrome makes
//! it with the first snippet that runs in a document, and gives it again by its
//! name for as long as the document is there, one restored from the
//! back-forward cache too.
//!
//! The id it goes by is asked for before each snippet, not kept: each renderer
//! process counts its own, so after a navigation to another site one that was
//! kept may name another context, the page's own among them. Chrome gives it,
//! and runs what is evaluated there, also while the page is paused in the
//! debugger, and in a session without `Page.enable` (measured on Chrome 120,
//! 148 and 158).
//!
//! On Chrome 120 each session has a world of its own, and the later ones share
//! it. What a snippet keeps for the next (the refs of `snapshot`) is then the
//! session's too, so the page of a tab, and that of each of its frames, is asked
//! in a session that lasts (`frame_scope`).
//!
//! A snippet names itself [`URL`], which the debugger is told to pass over
//! (`debugger::pass_over_snippets`): with `pause_on_exceptions`, what one
//! throws to the tool that runs it, or catches, paused the page in the server's
//! code (#460). What it does in the page (an event it sends) runs the page's own
//! scripts, which pause as they do for a user. `silent` would hide them too.

use crate::util::js::WORLD;
use crate::util::past_fields::past_fields;
use cdp_browser_lite::{CdpError, CdpResult, Tab, WsResponse};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicU64, Ordering};

/// The URL of the server's snippets ([`named`]).
pub(crate) const URL: &str = "browser-control-mcp://snippet";

/// `code`, a snippet or the function of a `Runtime.callFunctionOn`, which names
/// itself [`URL`]. Chrome puts a function between parentheses, so the name has a
/// line of its own.
pub(crate) fn named(code: &str) -> String {
    format!("{code}\n//# sourceURL={URL}\n")
}

/// `code` as it is sent to run in the server's world: it reads a form past its
/// fields ([`past_fields`], #462), and names itself ([`named`]). What is written to
/// run among the page's scripts only does the second, and reads what may be a form
/// with `js::NATIVE`: the page may have its own of what the first needs.
pub(crate) fn outgoing(code: &str) -> String {
    named(past_fields(code).as_deref().unwrap_or(code))
}

/// `params` of a `Runtime.evaluate`, whose snippet goes out ([`outgoing`]).
pub(crate) fn of_a_snippet(mut params: Value) -> Value {
    let snippet = params["expression"].as_str().map(outgoing);
    if let Some(snippet) = snippet {
        params["expression"] = json!(snippet);
    }
    params
}

/// The snippet that `params` run, of a `Runtime.evaluate` ([`of_a_snippet`]) or a
/// `Runtime.callFunctionOn`, as it is written.
#[cfg(test)]
pub(crate) fn snippet_of(params: &Value) -> String {
    let code = params["expression"].as_str();
    let code = code.or(params["functionDeclaration"].as_str());
    let code = code.unwrap_or_default();
    let sent = code.split_once("\n//# sourceURL=");
    let sent = sent.map_or(code, |(snippet, _)| snippet);
    crate::util::past_fields::as_written(sent).unwrap_or_else(|| sent.to_string())
}

/// How many times a snippet is sent whose document is replaced between
/// Chrome's answer with its world and the snippet itself, which did not run
/// then.
const ATTEMPTS: u32 = 3;

/// The world a call's last snippet ran in, for what the call puts back in a
/// page that cannot answer now, nor say which world is its own.
#[derive(Debug, Default)]
pub(crate) struct LastWorld(AtomicU64);

impl LastWorld {
    /// Its id, once a snippet ran.
    pub(crate) fn id(&self) -> Option<u64> {
        Some(self.0.load(Ordering::Relaxed)).filter(|id| *id != 0)
    }
}

/// The id of the world of the document that `frame`, a frame of `session`,
/// shows.
pub(crate) async fn id(session: &Tab, frame: &str) -> CdpResult<u64> {
    let named = json!({"frameId": frame, "worldName": WORLD});
    let made = session.send_raw_command("Page.createIsolatedWorld", named);
    let made = made.await?.result.unwrap_or_default();
    let none = || CdpError::ProtocolError {
        code: -32000,
        message: "Chrome gave the server no world of its own in the page.".into(),
    };
    made["executionContextId"].as_u64().ok_or_else(none)
}

/// `Runtime.evaluate` with `params` in that world, which `last` keeps.
pub(crate) async fn evaluate(
    session: &Tab,
    frame: &str,
    params: Value,
    last: &LastWorld,
) -> CdpResult<WsResponse> {
    let (mut params, mut attempt) = (of_a_snippet(params), 1);
    loop {
        let world = id(session, frame).await?;
        last.0.store(world, Ordering::Relaxed);
        params["contextId"] = json!(world);
        let evaluated = session.send_raw_command("Runtime.evaluate", &params).await;
        match evaluated {
            Err(error) if attempt < ATTEMPTS && replaced(&error) => attempt += 1,
            evaluated => return evaluated,
        }
    }
}

/// Whether `error` says that the world a snippet was sent to is gone, with its
/// document: the snippet did not run.
fn replaced(error: &CdpError) -> bool {
    matches!(error, CdpError::ProtocolError { message, .. }
        if message.contains("Cannot find context with specified id"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::cdp_domains::tests::{
        OWN_WORLD, mock_handler, register_target_on, spawn_recording_mock,
    };
    use cdp_browser_lite::test_support::mock_devtools::MockDevTools;
    use std::sync::Arc;

    /// A tab of the mock, whose target is `T-tab`.
    async fn tab_of(mock: &MockDevTools) -> Tab {
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        register_target_on(&session, mock.http_port, "T-tab").await;
        let target = session.target(None).await.unwrap();
        target.page_tab().unwrap().clone()
    }

    /// #443: a snippet runs in the world Chrome gives the server in the frame,
    /// asked for by its name each time, and the call knows which it was. The
    /// agent's code, and a script of the page's, are in another.
    #[tokio::test]
    async fn a_snippet_runs_in_the_servers_own_world() {
        // Given a tab
        let mock = spawn_recording_mock().await;
        let tab = tab_of(mock).await;
        let last = LastWorld::default();
        assert_eq!(last.id(), None);
        // When two snippets run in its page
        for _ in 0..2 {
            let params = json!({"expression": "1", "returnByValue": true});
            evaluate(&tab, "T-tab", params, &last).await.unwrap();
        }
        // Then its world was asked for before each, in the tab's session
        let asked = mock.commands_named("Page.createIsolatedWorld");
        assert_eq!(asked.len(), 2);
        let named = json!({"frameId": "T-tab", "worldName": "browser-control-mcp"});
        assert_eq!(asked[1].params, named);
        assert_eq!(asked[1].session_id.as_deref(), Some(tab.session_id()));
        // And they ran there
        let ran = mock.commands_named("Runtime.evaluate");
        let named = "1\n//# sourceURL=browser-control-mcp://snippet\n";
        let params = json!({"expression": named, "returnByValue": true, "contextId": OWN_WORLD});
        assert_eq!(ran.last().unwrap().params, params);
        assert_eq!(snippet_of(&params), "1");
        assert_eq!(last.id(), Some(OWN_WORLD));
    }

    /// #443: a document replaced once Chrome gave its world leaves the snippet
    /// unrun, so it goes to the next one, a few times at most. Any other error
    /// is the snippet's: it may have run.
    #[tokio::test]
    async fn a_snippet_whose_document_was_replaced_goes_to_the_next_one() {
        const GONE: &str = "Cannot find context with specified id";
        for (message, refusals, sent) in [
            (GONE, 1, 2),
            (GONE, u64::MAX, u64::from(ATTEMPTS)),
            ("Execution context was destroyed.", 1, 1),
        ] {
            // Given a page whose document is replaced `refusals` times
            let mock = spawn_recording_mock().await;
            let asked = Arc::new(AtomicU64::new(0));
            let counted = asked.clone();
            mock.respond_with("Runtime.evaluate", move |_| {
                match counted.fetch_add(1, Ordering::SeqCst) < refusals {
                    true => json!({"error": {"code": -32000, "message": message}}),
                    false => json!({"result": {"result": {"type": "number", "value": 7}}}),
                }
            });
            let tab = tab_of(mock).await;
            asked.store(0, Ordering::SeqCst);
            // When a snippet runs in it
            let ran = evaluate(&tab, "T-tab", json!({}), &LastWorld::default()).await;
            // Then it was sent again only where it had not run
            assert_eq!(asked.load(Ordering::SeqCst), sent, "{message}");
            assert_eq!(ran.is_ok(), sent > refusals, "{message}: {ran:?}");
        }
    }
}
