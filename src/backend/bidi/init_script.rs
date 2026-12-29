//! `init_script` on Firefox (`handler::init_script`): a BiDi preload script
//! is a function, not a script, that Firefox calls in the new documents of
//! the tab and of all its frames, before their own scripts. The function
//! ([`runner`]) makes it what Chrome does with a script: it runs once a
//! document, declares globals, and what it throws is listed as its own.

use super::session::FirefoxTab;
use super::{page, remote_value};
use crate::handler::init_script::{self, does_not_compile};
use crate::util::js::string_literal;
use bidi_browser_lite::BidiError;
use rust_mcp_sdk::schema::CallToolError;
use serde_json::{Value, json};

/// The URL [`runner`]'s function names itself with: its frames, under the
/// script's, are left out of the stacks the console shows.
pub(crate) const RUNNER_URL: &str = "browser-control-mcp://init_script_runner";

/// The sandbox (a global of its own, over the page's) scripts are compiled
/// in ([`check`]).
const SANDBOX: &str = "browser-control-mcp init_script";

/// Whether the document the function was called in is one the script must
/// leave alone: Firefox calls it in the empty document a tab or a frame
/// shows before the page it loads, too, where the script would run once
/// more (its errors listed twice, `localStorage` refused), as Chrome's does
/// not. That document is complete already; a page's is loading. It is the
/// frame's own, though, when the frame loads nothing else, and when what it
/// loads is of its page's origin: Firefox then keeps the empty document's
/// window for it, and calls the function there only. Measured on Firefox
/// 162.
const PASSING: &str = concat!(
    "(() => { ",
    crate::util::js::native!(),
    r"
  if (native(document, 'readyState') === 'loading') return false;
  const frame = window.frameElement;
  if (!frame) return true;
  const to = frame.hasAttribute('srcdoc') ? '' : frame.src || frame.data || '';
  return to !== '' && !/^(about|javascript):/.test(to) && URL.parse(to)?.origin !== origin;
})()"
);

/// The function Firefox calls for `source`. It evaluates the script
/// globally, which its top-level `var` and functions need to be the page's
/// (`exports` adds the others, see [`exported`]), and reports what it throws as the page's
/// uncaught errors are: Firefox lists what a preload function throws
/// without a stack. A thrown value that is no error has none either, so it
/// is reported as one that says whose it is.
fn runner(source: &str, exports: &str) -> String {
    let script = init_script::named(&format!("{source}\n{exports}"));
    let script = string_literal(&script);
    format!(
        "() => {{
  if ({PASSING}) return;
  try {{ (0, eval)({script}) }} catch (error) {{
    reportError(error instanceof Error ? error : new Error('init_script threw ' + String(error)));
  }}
}}
//# sourceURL={RUNNER_URL}
"
    )
}

/// What makes the names `source` declares at its top level and an `eval`
/// keeps to itself (`let`, `const`, `class`) readable by the page and by
/// `evaluate_js`, as those of a script are: a getter on the global object
/// for each, unless it has that name already. A page that declares or
/// assigns the name takes it over. `None` when the names are not known. It
/// runs after the script, so not once that throws.
fn exported(source: &str) -> Option<String> {
    let names = crate::util::top_level_await::eval_local_names(source)?;
    if names.is_empty() {
        return Some(String::new());
    }
    let getters: Vec<String> = names
        .iter()
        .map(|name| format!("[{}, () => {name}]", string_literal(name)))
        .collect();
    Some(format!(
        ";[{}].forEach(([name, get]) => {{
  const set = value => Object.defineProperty(globalThis, name, {{value, writable: true, enumerable: true}});
  if (!(name in globalThis)) Object.defineProperty(globalThis, name, {{get, set, configurable: true}});
}});",
        getters.join(", ")
    ))
}

/// Sets the init script of `tab` to `argument`; an empty one takes it back,
/// and none leaves it as it is.
pub(crate) async fn set(tab: &FirefoxTab, argument: Option<&str>) -> Result<(), CallToolError> {
    let Some(argument) = argument else {
        return Ok(());
    };
    let source = init_script::asked(argument);
    if let Some(source) = source {
        check(tab, source).await?;
    }
    // Held until it is set: of calls sent at once one script is left.
    let mut script = tab.init_script.lock().await;
    let context = tab.tab.context_id();
    let before = script.ids.get(context).cloned();
    let mut names_unread = false;
    if let Some(source) = source {
        let exports = exported(source);
        names_unread = exports.is_none();
        let function = runner(source, &exports.unwrap_or_default());
        let add = json!({"functionDeclaration": function, "contexts": [context]});
        let added = page::command(&tab.tab, "script.addPreloadScript", add).await;
        let id = added.map_err(not_set)?["script"].take();
        script.ids.remove(context);
        let id = id.as_str().map(|id| (context.to_string(), id.to_string()));
        script.ids.extend(id);
    }
    if let Some(id) = before {
        let removed = take_back(tab, &id).await;
        // Best effort for one replaced: Firefox has just answered.
        if source.is_none() {
            removed.map_err(|e| failed(init_script::NOT_REMOVED, &e))?;
            script.ids.remove(context);
        }
    }
    script.source = source.map(str::to_string);
    script.names_unread = names_unread;
    Ok(())
}

fn failed(how: &str, error: &super::BackendError) -> CallToolError {
    CallToolError::from_message(format!("{how}: {error}"))
}

fn not_set(error: super::BackendError) -> CallToolError {
    failed(init_script::NOT_SET, &error)
}

/// Has Firefox take the script `id` back from `tab`.
async fn take_back(tab: &FirefoxTab, id: &str) -> Result<(), super::BackendError> {
    let method = "script.removePreloadScript";
    let remove = tab.tab.send_raw_command(method, json!({"script": id}));
    let removed = page::unless_prompt(&tab.tab, method, remove).await?;
    let removed = removed.map(drop).or_else(unless_gone);
    removed.map_err(|error| super::protocol_error(method, &error))
}

/// The `error` of taking a script back, unless it is gone all the same:
/// Firefox does not have it, or a script keeps the page busy, and Firefox
/// takes it back as the page answers, before it loads another.
fn unless_gone(error: BidiError) -> Result<(), BidiError> {
    match &error {
        BidiError::Timeout { .. } => Ok(()),
        BidiError::ProtocolError { error, .. } if error == "no such script" => Ok(()),
        _ => Err(error),
    }
}

/// Fails when `source` does not compile, with Firefox's error. It is
/// compiled in a global of the server's own ([`SANDBOX`]), so the page shown
/// gets none of its names and `pause_on_exceptions` pauses on nothing, and in
/// a block left at once, so that none of it runs, whatever its braces: as the
/// body of a function, which takes the names a script may declare, then as
/// a block, which refuses what only a function may have (`return`,
/// `new.target`, a `})` that ends it). A block refuses `var f; function f()
/// {}` too, which a script may have.
async fn check(tab: &FirefoxTab, source: &str) -> Result<(), CallToolError> {
    let body = (
        "check_only: { break check_only; void (function () { ",
        source,
        "}) }",
    );
    if let Some((_, error)) = compile_error(tab, body).await? {
        return Err(CallToolError::from_message(error));
    }
    let block = ("check_only: { break check_only; ", source, "}");
    match compile_error(tab, block).await? {
        Some((said, error)) if !said.contains("redeclaration") => {
            Err(CallToolError::from_message(error))
        }
        _ => Ok(()),
    }
}

/// Firefox's error compiling `source` between `before` and `after`, and
/// [`does_not_compile`] with its position in `source`; `None` when it
/// compiles.
async fn compile_error(
    tab: &FirefoxTab,
    (before, source, after): (&str, &str, &str),
) -> Result<Option<(String, String)>, CallToolError> {
    let target = json!({"context": tab.tab.context_id(), "sandbox": SANDBOX});
    let compile = json!({"expression": format!("{before}{source}\n{after}"),
        "awaitPromise": false, "resultOwnership": "root", "target": target});
    let compiled = page::command(&tab.tab, "script.evaluate", compile).await;
    let details = compiled.map_err(not_set)?["exceptionDetails"].take();
    let Some(said) = details["text"].as_str() else {
        return Ok(None);
    };
    // Firefox gives the position of its own call; the error has its own.
    let position = json!({"functionDeclaration": "e => [e.lineNumber, e.columnNumber]",
        "arguments": [{"handle": details["exception"]["handle"]}], "awaitPromise": false, "target": target});
    let position = page::command(&tab.tab, "script.callFunction", position).await;
    let at = position.map_or(Value::Null, |reply| remote_value::to_json(&reply["result"]));
    let line = at[0].as_u64();
    // The first line starts with `before`.
    let ahead = if line == Some(1) { before.len() } else { 0 };
    let column = at[1].as_u64().map(|c| c.saturating_sub(ahead as u64));
    Ok(Some((
        said.to_string(),
        does_not_compile(said, line, column),
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::bidi::test_support as ts;
    use crate::backend::bidi::tools::{navigate, reload};
    use crate::handler::McpHandler;
    use bidi_browser_lite::test_support::MockFirefox;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const ADD: &str = "script.addPreloadScript";
    const REMOVE: &str = "script.removePreloadScript";
    const NAVIGATE: &str = "browsingContext.navigate";
    const RELOAD: &str = "browsingContext.reload";

    /// A Firefox that loads pages and names the scripts it is given P1, P2…
    async fn firefox() -> (MockFirefox, McpHandler) {
        let mock = MockFirefox::start(false).await.unwrap();
        for method in [NAVIGATE, RELOAD] {
            let loaded = json!({"navigation": "n1", "url": "http://a/"});
            mock.bidi().respond_with(method, move |_| loaded.clone());
        }
        let added = AtomicUsize::new(1);
        mock.bidi().respond_with(
            ADD,
            move |_| json!({"script": format!("P{}", added.fetch_add(1, Ordering::SeqCst))}),
        );
        let handler = ts::handler(&mock);
        (mock, handler)
    }

    /// The reply of `navigate`, or of `reload`, given `script`, and the
    /// scripts added and taken back and the loads it sent, in order.
    async fn load(
        (mock, handler): (&MockFirefox, &McpHandler),
        tool: &str,
        script: Option<&str>,
    ) -> (Result<String, String>, Vec<(String, Value)>) {
        let what = [ADD, REMOVE, NAVIGATE, RELOAD];
        let sent = || {
            let commands = mock.bidi().commands().into_iter();
            let commands = commands.filter(|c| what.contains(&c.method.as_str()));
            commands.map(|c| (c.method, c.params)).collect::<Vec<_>>()
        };
        let before = sent().len();
        let reply = match tool {
            "reload" => reload(ts::call(tool, json!({"init_script": script})), handler).await,
            _ => {
                let args = json!({"url": "http://a/", "init_script": script});
                navigate(ts::call(tool, args), handler).await
            }
        };
        let reply = reply.map(|r| ts::text(&r)).map_err(|e| e.to_string());
        (reply, sent().split_off(before))
    }

    /// #382 (Firefox): the script is added to the tab before the page is
    /// loaded; a load without one keeps it, another takes its place (added
    /// first, so no load goes without), and an empty one takes it back.
    #[tokio::test]
    async fn navigate_and_reload_set_the_script_first() {
        let (mock, handler) = firefox().await;
        let tab = (&mock, &handler);
        // When navigate sets a script
        let (reply, sent) = load(tab, "navigate", Some("window.a = 1")).await;
        // Then it is added before the page loads, and the reply says so
        assert_eq!(sent[0].0, ADD);
        assert_eq!(sent[0].1["contexts"], json!(["ctx-0"]));
        assert_eq!((sent[1].0.as_str(), sent.len()), (NAVIGATE, 2));
        assert!(reply.unwrap().contains("init_script is set"));
        // When reload gives none, Then it keeps it and says so
        let (reply, sent) = load(tab, "reload", None).await;
        assert!(reply.unwrap().contains("init_script is set"));
        assert_eq!((sent[0].0.as_str(), sent.len()), (RELOAD, 1));
        // When reload gives another, Then it takes the first one's place
        let (_, sent) = load(tab, "reload", Some("b()")).await;
        assert_eq!(sent[0].0, ADD);
        assert_eq!(sent[1], (REMOVE.into(), json!({"script": "P1"})));
        assert_eq!((sent[2].0.as_str(), sent.len()), (RELOAD, 3));
        // When an empty one is given, Then it is taken back, once
        let (reply, sent) = load(tab, "navigate", Some("")).await;
        assert_eq!(sent[0], (REMOVE.into(), json!({"script": "P2"})));
        assert!(reply.unwrap().contains("no init_script is set any more"));
        let (reply, sent) = load(tab, "navigate", None).await;
        assert!(!reply.unwrap().contains("init_script"));
        assert_eq!(sent.len(), 1);
        ts::stop(&handler).await;
    }

    /// #382 (Firefox): a script Firefox does not take back stays set, with
    /// nothing loaded, for a later call; one it does not have any more is
    /// taken back.
    #[tokio::test]
    async fn a_script_that_is_not_taken_back_stays_set() {
        let (mock, handler) = firefox().await;
        let tab = (&mock, &handler);
        let error = |code: &str| json!({"type": "error", "error": code, "message": "no"});
        load(tab, "navigate", Some("a()")).await.0.unwrap();
        // When Firefox fails to take it back
        let refusal = error("unknown error");
        mock.bidi().respond_with(REMOVE, move |_| refusal.clone());
        let (reply, sent) = load(tab, "navigate", Some("")).await;
        // Then the call fails, and a later load says it is set
        let said = reply.unwrap_err();
        assert!(said.contains(init_script::NOT_REMOVED), "{said}");
        assert_eq!(sent, [(REMOVE.into(), json!({"script": "P1"}))]);
        let (reply, _) = load(tab, "reload", None).await;
        assert!(reply.unwrap().contains("init_script is set"));
        // When Firefox does not have it, Then it is taken back
        let gone = error("no such script");
        mock.bidi().respond_with(REMOVE, move |_| gone.clone());
        let (reply, sent) = load(tab, "navigate", Some("")).await;
        assert_eq!(sent[0], (REMOVE.into(), json!({"script": "P1"})));
        assert!(reply.unwrap().contains("no init_script is set any more"));
        ts::stop(&handler).await;
        // And one a busy page has not answered for goes as the page answers
        let busy = BidiError::Timeout {
            method: REMOVE.into(),
            timeout: std::time::Duration::from_secs(10),
        };
        assert!(unless_gone(busy).is_ok() && unless_gone(BidiError::Disconnected).is_err());
    }

    /// #382 (Firefox): the reply to a script whose names the server cannot
    /// read says that the page does not see them; a later load's does not.
    #[tokio::test]
    async fn a_script_whose_names_are_not_read_says_so() {
        let (mock, handler) = firefox().await;
        let tab = (&mock, &handler);
        // Given a script too long to parse
        let long = format!("let l = 1; /*{}*/", "x".repeat(70_000));
        for (tool, script, noted) in [
            ("navigate", Some(long.as_str()), true),
            ("reload", None, false),
            ("reload", Some("let l = 1"), false),
        ] {
            // When a load is given it, or none, or a short one
            let (reply, _) = load(tab, tool, script).await;
            // Then only the first reply says so
            let reply = reply.unwrap();
            assert!(reply.contains("init_script is set"), "{reply}");
            assert_eq!(reply.contains("let, const or class"), noted, "{reply}");
        }
        ts::stop(&handler).await;
    }

    /// Has the mock refuse to compile what `refuses` picks, with `text` at
    /// line 1, column 59 of the code compiled.
    fn refuse(mock: &MockFirefox, text: &'static str, refuses: fn(&str) -> bool) {
        mock.bidi().respond_with("script.evaluate", move |params| {
            let refused = params["target"]["sandbox"] == SANDBOX
                && refuses(params["expression"].as_str().unwrap_or_default());
            match refused {
                false => ts::evaluate_success(json!({"type": "undefined"})),
                true => json!({"type": "success", "result": {"type": "exception", "realm": "r1",
                    "exceptionDetails": {"text": text, "lineNumber": 291, "columnNumber": 39,
                        "exception": {"type": "error", "handle": "h1"}}}}),
            }
        });
        let position = ts::evaluate_success(ts::remote(&json!([1, 59])));
        mock.bidi()
            .respond_with("script.callFunction", move |_| position.clone());
    }

    /// #382 (Firefox): a script that does not compile is refused, saying
    /// where in it, with nothing added or loaded; so is one that returns,
    /// which compiles as a function's body only. One only a block refuses is
    /// a script.
    #[tokio::test]
    async fn a_script_that_does_not_compile_loads_nothing() {
        let (mock, handler) = firefox().await;
        let tab = (&mock, &handler);
        let (reply, _) = load(tab, "navigate", None).await;
        reply.unwrap();
        // Given what is wrong as the body of a function
        let expected = "SyntaxError: expected expression, got '='";
        let body = |code: &str| {
            let (before, after) = (
                "check_only: { break check_only; void (function () { ",
                "}) }",
            );
            code.starts_with(before) && code.ends_with(after)
        };
        refuse(&mock, expected, body);
        // When it is given, Then it is refused at its own line and column
        let (reply, sent) = load(tab, "navigate", Some("let = = 3")).await;
        let error = reply.unwrap_err();
        let said = format!("nothing was loaded: {expected} (line 1, column 7)");
        assert!(error.contains(&said), "{error}");
        assert_eq!(sent, []);
        // Given what only a function may have, wrong as a block
        let block = |code: &str| !code.contains("void (function");
        for said in ["return not in function", "expected expression, got ')'"] {
            refuse(&mock, said, block);
            let (reply, sent) = load(tab, "reload", Some("return 1")).await;
            assert!(reply.unwrap_err().contains(said));
            assert_eq!(sent, []);
        }
        // Given a name declared twice, wrong as a block only
        refuse(&mock, "SyntaxError: redeclaration of function f", block);
        let (reply, sent) = load(tab, "reload", Some("var f; function f() {}")).await;
        reply.unwrap();
        assert_eq!(sent[0].0, ADD);
        ts::stop(&handler).await;
    }

    /// #382 (Firefox): the function around the script evaluates it as it
    /// is, with the names an eval keeps to itself made the page's, and each
    /// under its own URL.
    #[test]
    fn the_runner_evaluates_the_script_globally() {
        // Given a script with names an eval shares and names it keeps
        let source = "var v;\nlet l = '</script>';\nclass K {}";
        // When it is wrapped
        let wrapped = runner(source, &exported(source).unwrap());
        // Then its text is a string, the names it keeps exported after it
        let exports = exported(source).unwrap();
        let script = init_script::named(&format!("{source}\n{exports}"));
        assert!(wrapped.contains(&format!("(0, eval)({})", string_literal(&script))));
        let names = r#";[["l", () => l], ["K", () => K]].forEach("#;
        assert!(exports.starts_with(names), "{exports}");
        assert!(wrapped.ends_with(&format!("//# sourceURL={RUNNER_URL}\n")));
        // And a script without such names has nothing added
        assert_eq!(exported("var v; function f() {}").as_deref(), Some(""));
    }
}
