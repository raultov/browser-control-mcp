pub mod background;
pub mod click_element;
pub mod drag;
pub mod fill_form;
pub mod fill_input;
pub(crate) mod gesture;
pub mod hover;
pub mod keys;
pub mod point;
pub mod press_key;
pub mod upload_file;

use crate::handler::cdp_domains::cdp_target::CdpTarget;
use crate::handler::cdp_domains::own_world;
use crate::handler::interruption::Blockable;
use crate::util::js::{OWN_FOCUS, TO_FOCUS, once_focused};
use rust_mcp_sdk::schema::CallToolError;
use serde_json::{Value, json};

/// Why a script focus failed when the frame's Permissions-Policy refuses
/// it (Chrome 158+, `focus_blocked`, #165): a user's click is never
/// refused.
pub(crate) const FOCUS_BLOCKED: &str = "the frame's Permissions-Policy denies focus-without-user-activation; click_element the field first";

/// Whether a focusing snippet's answer (`util::js::focus`, or
/// `prepare_fill`) says the focus did not land.
fn focus_failed(value: &Value) -> bool {
    match value["status"].as_str() {
        Some("unfocusable" | "focus_blocked") => true,
        Some("not_editable") => value["unfocused"] == true,
        _ => false,
    }
}

/// The value of a focusing snippet (`util::js::focus`, `prepare_fill`) in
/// `target`. When the focus did not land in a frame of another origin
/// (whose script has no `frameElement` to focus), each `<iframe>` from the
/// page down to it is focused in its parent, as a parent may hand the
/// focus to a child frame whose Permissions-Policy refuses a script focus
/// (Chrome 158+), and the snippet runs once more (#165). No click is sent.
/// What blocked the page before the snippet answered, if anything (a
/// dialog a focus handler opened, #307).
pub(crate) async fn focusing_snippet(
    target: &CdpTarget,
    expression: &str,
) -> Result<Blockable<Value>, CallToolError> {
    let value = match focused_snippet(target, expression).await? {
        Ok(value) => value,
        blocked => return Ok(blocked),
    };
    if !focus_failed(&value) || !target.focus_frame_owners().await {
        return Ok(Ok(value));
    }
    focused_snippet(target, expression).await
}

/// The value of a focusing snippet, which goes on once the page focused its
/// element itself when it is a custom one ([`OWN_FOCUS`]).
async fn focused_snippet(
    target: &CdpTarget,
    expression: &str,
) -> Result<Blockable<Value>, CallToolError> {
    let asked = crate::handler::snippet_unless_blocked(target, expression).await?;
    if !asked.as_ref().is_ok_and(|v| v["status"] == OWN_FOCUS) {
        return Ok(asked);
    }
    if let Some(Err(blocked)) = focus_in_the_page(target).await {
        return Ok(Err(blocked));
    }
    crate::handler::snippet_unless_blocked(target, &once_focused(expression)).await
}

/// Calls the `focus()` that the element [`TO_FOCUS`] has for the scripts of its
/// page, or says what blocked the page meanwhile. Best effort: `None`, or an
/// error it throws, leaves the focus where it was, and the snippet tells.
async fn focus_in_the_page(target: &CdpTarget) -> Option<Blockable<()>> {
    let group = super::object_group::unique("browser-control-focus");
    let focused = focus_held_in(target, &group).await;
    let release = json!({ "objectGroup": group });
    target.queue_raw_command("Runtime.releaseObjectGroup", release);
    focused
}

/// [`focus_in_the_page`], its handles held in `group`.
async fn focus_held_in(target: &CdpTarget, group: &str) -> Option<Blockable<()>> {
    let handle = |reply: cdp_browser_lite::WsResponse, at: &str| {
        let found = reply.result?.pointer(at)?.as_str()?.to_string();
        Some(found)
    };
    let find = json!({"expression": TO_FOCUS, "objectGroup": group});
    let found = target.evaluate_own(find).await.ok()?;
    let element = json!({"objectId": handle(found, "/result/objectId")?});
    let described = target.send_raw_command("DOM.describeNode", element);
    let node = described.await.ok()?.result?["node"]["backendNodeId"].take();
    // Without a context, the one of its page's scripts.
    let resolve = json!({"backendNodeId": node, "objectGroup": group});
    let resolved = target.send_raw_command("DOM.resolveNode", resolve).await;
    let element = handle(resolved.ok()?, "/object/objectId")?;
    // Named, as a `focus` of the page's that is no function throws here (#460)
    let focus = own_world::named("function () { this.focus(); }");
    let call = json!({"objectId": element, "functionDeclaration": focus});
    let method = "Runtime.callFunctionOn";
    let focused = crate::handler::send_unless_blocked(target, method, call).await;
    Some(focused.ok()?.map(|_| ()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::cdp_domains::own_world::snippet_of;
    use crate::handler::cdp_domains::tests::{
        OWN_WORLD, mock_handler, register_tab_on, spawn_recording_mock,
    };
    use cdp_browser_lite::test_support::mock_devtools::MockDevTools;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A page whose focusing snippets answer `first`, then that they focused
    /// the element, which its scripts see as `page.1.1`.
    async fn page_focusing(first: &'static str) -> &'static MockDevTools {
        let mock = spawn_recording_mock().await;
        let runs = AtomicUsize::new(0);
        mock.respond_with("Runtime.evaluate", move |params| {
            let snippet = params["expression"].as_str().unwrap_or_default();
            let value = match snippet.contains("const focusInto") {
                true if runs.fetch_add(1, Ordering::SeqCst) == 0 => json!({"status": first}),
                _ => json!({"status": "focused"}),
            };
            let element = snippet_of(params) == TO_FOCUS && params["contextId"] == OWN_WORLD;
            match element {
                true => json!({"result": {"result": {"type": "object", "objectId": "own.77.1"}}}),
                false => json!({"result": {"result": {"type": "object", "value": value}}}),
            }
        });
        let node = |_: &Value| json!({"node": {"backendNodeId": 9}});
        mock.respond_with("DOM.describeNode", node);
        let handle = |_: &Value| json!({"object": {"objectId": "page.1.1"}});
        mock.respond_with("DOM.resolveNode", handle);
        mock
    }

    /// #443: a custom element is focused by the `focus()` its class has among
    /// the scripts of its page (it hands the focus to the input inside it),
    /// which the snippet does not see on Chrome: it asks for it, and goes on
    /// once that ran. Any other element is focused by the snippet alone.
    #[tokio::test]
    async fn a_custom_element_is_focused_among_its_pages_scripts() {
        for (first, called) in [(OWN_FOCUS, 1), ("focused", 0)] {
            // Given a page whose snippet asks for it, or not
            let mock = page_focusing(first).await;
            let handler = mock_handler(mock.http_port);
            let session = handler.session(None).await.unwrap();
            register_tab_on(&session, mock.http_port).await;
            let target = session.target(None).await.unwrap();
            mock.clear_commands();
            // When it is focused
            let focus = crate::util::js::focus("#host");
            let found = focusing_snippet(&target, &focus).await.unwrap();
            // Then the page's own `focus()` ran before the snippet went on
            assert_eq!(found.ok().unwrap()["status"], "focused");
            let ran = mock.commands_named("Runtime.evaluate");
            let times = |snippet: &str| {
                let ran = ran.iter().filter(|ran| snippet_of(&ran.params) == snippet);
                ran.count()
            };
            assert_eq!((times(&focus), times(&once_focused(&focus))), (1, called));
            let own = own_world::named("function () { this.focus(); }");
            let own = json!({"objectId": "page.1.1", "functionDeclaration": own});
            let calls = mock.commands_named("Runtime.callFunctionOn");
            assert_eq!(calls.len(), called);
            assert!(calls.iter().all(|call| call.params == own), "{calls:?}");
            // in its page's own world
            let resolved = mock.commands_named("DOM.resolveNode");
            assert!(
                resolved
                    .iter()
                    .all(|r| r.params.get("executionContextId").is_none())
            );
        }
    }
}
