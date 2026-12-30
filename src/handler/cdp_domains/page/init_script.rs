//! `init_script` on Chrome (`handler::init_script`):
//! `Page.addScriptToEvaluateOnNewDocument` runs it as a script of each new
//! document, before the page's own, in the target the command was sent to.
//! A frame of another origin (or a sandboxed one) is a target of its own:
//! the script is added there too, before the frame runs (`frame_watch`).

use crate::handler::BrowserSession;
use crate::handler::cdp_domains::cdp_target::CdpTarget;
use crate::handler::cdp_domains::page::leaving;
use crate::handler::init_script::{self, InitScript, NOT_SET};
use cdp_browser_lite::CdpError;
use rust_mcp_sdk::schema::CallToolError;
use serde_json::{Value, json};
use std::collections::HashMap;
use tokio::sync::Mutex;

/// What names the tab's own target in [`InitScript::ids`]; a frame's is
/// its target id.
const TAB: &str = "tab";

/// The command that takes a script back.
const REMOVE: &str = "Page.removeScriptToEvaluateOnNewDocument";

/// The refusal on a tab whose page crashed.
const CRASHED: &str = "The tab's page crashed (its renderer process is gone): call reload, or navigate, without init_script to load it again first.";

/// Sets the init script of `session`'s tab `tab_id` (its CDP target
/// `target`) to `argument`, in the tab and its frames of another origin; an
/// empty one takes it back, and none leaves it as it is.
pub(crate) async fn set(
    session: &BrowserSession,
    tab_id: Option<&String>,
    target: &CdpTarget,
    argument: Option<&str>,
) -> Result<(), CallToolError> {
    let Some(argument) = argument else {
        return Ok(());
    };
    // Chrome holds the commands a crashed page gets until it is loaded again.
    let dialog = session.dialog_state(tab_id.cloned())?;
    if dialog.lock().await.crashed {
        return Err(CallToolError::from_message(CRASHED));
    }
    let state = session.init_script_state(tab_id.cloned())?;
    let debugger = session.debugger_state(tab_id.cloned())?;
    // Nor does it run one on a tab on its way to another page, which the call
    // it is for ends.
    let stopped = target.stay().await;
    let told = |error: CallToolError| match &stopped {
        // (unless it has set off again since)
        Some(way) if !leaving::tells(&error.to_string()) => {
            CallToolError::from_message(format!("{error} {}", way.given_up()))
        }
        _ => error,
    };
    let source = init_script::asked(argument);
    if let Some(source) = source {
        check(target, source).await.map_err(told)?;
    }
    // Held until it is set everywhere: of calls sent at once one script is
    // left, and a frame attaching meanwhile gets it after.
    let mut script = state.lock().await;
    let failed = source.map_or(init_script::NOT_REMOVED, |_| NOT_SET);
    replace_in(target, TAB, &mut script.ids, source)
        .await
        .map_err(|e| CallToolError::from_message(crate::handler::cdp_failure(failed, &e)))
        .map_err(told)?;
    script.source = source.map(str::to_string);
    let frames = debugger.lock().await.debugged_frames();
    for frame in frames {
        let (tab, id) = (frame.target(), &frame.target_id);
        match source {
            // Best effort: the frame may be going away.
            Some(_) => drop(replace_in(&tab, id, &mut script.ids, source).await),
            None => take_back(&tab, script.ids.remove(id)).await,
        }
    }
    Ok(())
}

/// Has `target` run the script `id`, if any, no more. Left with Chrome where a
/// page is on its way: refused, the script ran there for ever.
async fn take_back(target: &CdpTarget, id: Option<String>) {
    if let Some(id) = id {
        target.put(REMOVE, json!({"identifier": id})).await;
    }
}

/// Has the frame of another origin `target_id` (its session `frame`) run
/// the tab's init script, if it has one, from its first document on: called
/// by the frame watcher before the frame runs.
pub(crate) async fn watch_frame(state: &Mutex<InitScript>, target_id: &str, frame: &CdpTarget) {
    let mut script = state.lock().await;
    let InitScript { source, ids, .. } = &mut *script;
    if source.is_some() {
        let _ = replace_in(frame, target_id, ids, source.as_deref()).await;
    }
}

/// Fails when `source` does not compile, with Chrome's error: Chrome adds
/// it all the same, and reports the error in each document as the page's
/// own. It also tells a page that does not answer (a script keeps it busy)
/// before the script is added: Chrome keeps such a command, and adds the
/// script once the page answers or another replaces it, long after the call
/// failed (measured on Chrome 158).
async fn check(target: &CdpTarget, source: &str) -> Result<(), CallToolError> {
    let compile =
        json!({"expression": source, "sourceURL": init_script::URL, "persistScript": false});
    let reply = crate::handler::send_or(target, "Runtime.compileScript", compile, NOT_SET).await?;
    let result = reply.result.unwrap_or_default();
    match result.get("exceptionDetails") {
        None => Ok(()),
        Some(details) => Err(CallToolError::from_message(init_script::from_exception(
            details,
        ))),
    }
}

/// Adds `source` to the target `target`, named `key` in `ids`, in place of
/// the script it had there; only takes that one back without a `source`. A
/// failure leaves the one before.
async fn replace_in(
    target: &CdpTarget,
    key: &str,
    ids: &mut HashMap<String, String>,
    source: Option<&str>,
) -> Result<(), CdpError> {
    let before = ids.get(key).cloned();
    if let Some(source) = source {
        let add = json!({"source": init_script::named(source)});
        let method = "Page.addScriptToEvaluateOnNewDocument";
        let added = target.send_raw_command(method, add).await?;
        ids.remove(key);
        let id = added.result.unwrap_or_default()["identifier"].take();
        ids.extend(id.as_str().map(|id| (key.to_string(), id.to_string())));
    }
    if source.is_some() {
        take_back(target, before).await;
    } else if let Some(id) = before {
        let remove: Value = json!({"identifier": id});
        let removed = target.send_raw_command(REMOVE, remove).await;
        removed.map(drop).or_else(unless_gone)?;
        ids.remove(key);
    }
    Ok(())
}

/// The `error` of taking a script back, unless it is gone all the same:
/// Chrome does not have it, or a script keeps the page busy, and Chrome takes
/// it back as the page answers, before it loads another.
fn unless_gone(error: CdpError) -> Result<(), CdpError> {
    match &error {
        CdpError::Timeout { .. } => Ok(()),
        CdpError::ProtocolError { message, .. } if message.contains("Script not found") => Ok(()),
        _ => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::McpHandler;
    use crate::handler::cdp_domains::page::leaving::Leaving;
    use crate::handler::cdp_domains::page::{navigate::NavigateTool, reload::ReloadTool};
    use crate::handler::cdp_domains::tests::{
        call, fire_events_after, fire_load_after, mock_handler, received, register_tab_on,
        reply_text, spawn_recording_mock,
    };
    use cdp_browser_lite::test_support::mock_devtools::MockDevTools;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const ADD: &str = "Page.addScriptToEvaluateOnNewDocument";

    /// A Chrome that loads pages and names the scripts it is given S1, S2…
    async fn chrome() -> (&'static MockDevTools, McpHandler) {
        let mock = spawn_recording_mock().await;
        mock.respond_with("Runtime.compileScript", |_| json!({}));
        let added = AtomicUsize::new(1);
        mock.respond_with(
            ADD,
            move |_| json!({"identifier": format!("S{}", added.fetch_add(1, Ordering::SeqCst))}),
        );
        (mock, mock_handler(mock.http_port))
    }

    /// The reply of `navigate`, or of `reload`, given `script`; the
    /// commands sent before are forgotten.
    async fn load(
        (mock, handler): (&'static MockDevTools, &McpHandler),
        tool: &str,
        script: Option<&str>,
    ) -> Result<String, String> {
        mock.clear_commands();
        let reply = match tool {
            "reload" => {
                fire_load_after(mock, "Page.reload", "http://a/");
                let args = json!({"init_script": script});
                ReloadTool::handle(call(tool, args), handler).await
            }
            _ => {
                fire_load_after(mock, "Page.navigate", "http://a/");
                let args = json!({"url": "http://a/", "init_script": script});
                NavigateTool::handle(call(tool, args), handler).await
            }
        };
        reply.map(|r| reply_text(&r)).map_err(|e| e.to_string())
    }

    /// The scripts added and taken back since, and the loads, in order.
    fn sent(mock: &MockDevTools) -> Vec<(String, Value)> {
        let what = [ADD, REMOVE, "Page.navigate", "Page.reload"];
        let commands = mock.commands().into_iter();
        let commands = commands.filter(|c| what.contains(&c.method.as_str()));
        commands.map(|c| (c.method, c.params)).collect()
    }

    /// #382 (Chrome): the script is added before the page is loaded, naming
    /// itself; a load without one keeps it, another takes its place (added
    /// first, so no load goes without), and an empty one takes it back.
    #[tokio::test]
    async fn navigate_and_reload_set_the_script_first() {
        let (mock, handler) = chrome().await;
        let tab = (mock, &handler);
        // When navigate sets a script
        let reply = load(tab, "navigate", Some("window.a = 1")).await.unwrap();
        // Then it is added before the page loads, and the reply says so
        let commands = sent(mock);
        let source = format!("window.a = 1\n//# sourceURL={}", init_script::URL);
        assert_eq!(commands[0], (ADD.into(), json!({"source": source})));
        assert_eq!(
            (commands[1].0.as_str(), commands.len()),
            ("Page.navigate", 2)
        );
        assert!(reply.contains("init_script is set"), "{reply}");
        // When reload gives none, Then it keeps it and says so
        let reply = load(tab, "reload", None).await.unwrap();
        assert!(reply.contains("init_script is set"), "{reply}");
        assert_eq!(sent(mock)[0].0, "Page.reload");
        // When reload gives another, Then it takes the first one's place
        load(tab, "reload", Some("b()")).await.unwrap();
        let commands = sent(mock);
        assert_eq!(commands[0].0, ADD);
        assert_eq!(commands[1], (REMOVE.into(), json!({"identifier": "S1"})));
        assert_eq!((commands[2].0.as_str(), commands.len()), ("Page.reload", 3));
        // When an empty one is given, Then it is taken back, once
        let reply = load(tab, "navigate", Some("")).await.unwrap();
        assert_eq!(sent(mock)[0], (REMOVE.into(), json!({"identifier": "S2"})));
        assert!(reply.contains("no init_script is set any more"), "{reply}");
        let reply = load(tab, "navigate", None).await.unwrap();
        assert!(!reply.contains("init_script"), "{reply}");
        assert_eq!(sent(mock).len(), 1);
    }

    /// #382 (Chrome): a script that does not compile, one Chrome does not
    /// add, and any on a crashed page fail with nothing loaded, the one
    /// before kept.
    #[tokio::test]
    async fn a_script_that_cannot_be_set_loads_nothing() {
        let (mock, handler) = chrome().await;
        let tab = (mock, &handler);
        load(tab, "navigate", Some("a()")).await.unwrap();
        // When the next does not compile
        mock.respond_with("Runtime.compileScript", |_| {
            json!({"exceptionDetails": {"text": "Uncaught", "lineNumber": 1, "columnNumber": 4,
                "exception": {"description": "SyntaxError: Unexpected token ';'"}}})
        });
        let error = load(tab, "reload", Some("\nfoo(;")).await.unwrap_err();
        // Then it is refused, saying where, with nothing sent
        let said = "nothing was loaded: SyntaxError: Unexpected token ';' (line 2, column 5)";
        assert!(error.contains(said), "{error}");
        assert_eq!(sent(mock), []);
        // When Chrome refuses to add one, Then nothing is loaded either
        mock.respond_with("Runtime.compileScript", |_| json!({}));
        let refusal = json!({"error": {"code": -32000, "message": "no"}});
        mock.respond_with(ADD, move |_| refusal.clone());
        let error = load(tab, "navigate", Some("b()")).await.unwrap_err();
        assert!(error.contains(NOT_SET), "{error}");
        assert_eq!(sent(mock).len(), 1);
        // And the first is still the one set, which can be taken back
        let reply = load(tab, "navigate", None).await.unwrap();
        assert!(reply.contains("init_script is set"), "{reply}");
        load(tab, "navigate", Some("")).await.unwrap();
        assert_eq!(sent(mock)[0], (REMOVE.into(), json!({"identifier": "S1"})));
        // When Chrome does not take one back, Then nothing is loaded and it
        // stays set, for a later call
        mock.respond_with(ADD, |_| json!({"identifier": "S9"}));
        load(tab, "navigate", Some("c()")).await.unwrap();
        let refusal = json!({"error": {"code": -32000, "message": "no"}});
        mock.respond_with(REMOVE, move |_| refusal.clone());
        let error = load(tab, "navigate", Some("")).await.unwrap_err();
        assert!(error.contains(init_script::NOT_REMOVED), "{error}");
        assert_eq!(sent(mock).len(), 1);
        // And one Chrome does not have any more is taken back
        let gone = json!({"error": {"code": -32000, "message": "Script not found"}});
        mock.respond_with(REMOVE, move |_| gone.clone());
        let reply = load(tab, "navigate", Some("")).await.unwrap();
        assert_eq!(sent(mock)[0], (REMOVE.into(), json!({"identifier": "S9"})));
        assert!(reply.contains("no init_script is set any more"), "{reply}");
        // (one a busy page has not answered for goes as the page answers)
        let busy = CdpError::Timeout {
            method: REMOVE.into(),
            timeout: std::time::Duration::from_secs(10),
        };
        assert!(unless_gone(busy).is_ok() && unless_gone(CdpError::Disconnected).is_err());
        // When the page crashed, Then it says to load it first, at once
        let session = handler.session(None).await.unwrap();
        session.dialog_state(None).unwrap().lock().await.crashed = true;
        let error = load(tab, "reload", Some("c()")).await.unwrap_err();
        assert!(error.contains("without init_script"), "{error}");
        assert_eq!(sent(mock), []);
    }

    /// #442: a script is taken back too in a frame on its way to a page, left
    /// with Chrome: refused, it ran there from then on.
    #[tokio::test]
    async fn a_script_is_taken_back_in_a_frame_on_its_way() {
        // Given a tab with a script, and a frame of another origin that has it
        // and waits for a server
        let (mock, handler) = chrome().await;
        let tab = (mock, &handler);
        let session = handler.session(None).await.unwrap();
        register_tab_on(&session, mock.http_port).await;
        load(tab, "navigate", Some("a()")).await.unwrap();
        let page = session.target(None).await.unwrap();
        let debugger = session.debugger_state(None).unwrap();
        let own = page.page_tab().unwrap().clone();
        let frame = debugger.lock().await.register_frame("FRAME1", own);
        frame.page.lock().await.leaves = Some(Leaving::silent("http://pay.test/"));
        let state = session.init_script_state(None).unwrap();
        let kept = ("FRAME1".to_string(), "F1".to_string());
        state.lock().await.ids.extend([kept]);
        // When it is taken back
        load(tab, "navigate", Some("")).await.unwrap();
        // Then it is in both
        let removed = received(mock, REMOVE, 2).await;
        let removed: Vec<&Value> = removed.iter().map(|c| &c.params["identifier"]).collect();
        assert_eq!(removed, ["S1", "F1"]);
        assert!(state.lock().await.ids.is_empty());
    }

    /// #442: a call that fails once it stopped the tab on its way to a page says
    /// so; one that did not answer a moment before is asked again by then.
    #[tokio::test]
    async fn a_call_that_fails_says_where_the_tab_no_longer_goes() {
        let (mock, handler) = chrome().await;
        let session = handler.session(None).await.unwrap();
        let page = session.target(None).await.unwrap();
        let state = session.dialog_state(None).unwrap();
        state.lock().await.leaves = Some(Leaving::silent("http://b.test/slow"));
        mock.respond_with(
            "Runtime.compileScript",
            |_| json!({"exceptionDetails": {"text": "SyntaxError"}}),
        );
        let stopped = json!({"frameId": page.tab_target_id()});
        let stopped = vec![("Page.frameStoppedLoading", stopped)];
        fire_events_after(mock, "Page.stopLoading", stopped);
        let args = json!({"init_script": "("});
        let error = ReloadTool::handle(call("reload", args), &handler).await;
        let error = error.unwrap_err().to_string();
        let way = "The call stopped the tab on its way to http://b.test/slow: it stays on the page it shows.";
        assert_eq!(error, format!("{NOT_SET}: SyntaxError {way}"));
    }
}
