use crate::handler::McpHandler;
use crate::handler::cdp_domains::cdp_target::CdpTarget;
use crate::handler::cdp_domains::object_group;
use crate::handler::cdp_domains::page::leaving;
use crate::handler::dialogs::interrupted;
use crate::handler::evaluation::{self, Evaluation, Reading};
use crate::handler::interruption::Interruption;
use rust_mcp_sdk::{
    macros,
    schema::{CallToolError, CallToolRequestParams, CallToolResult},
};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::Instant;

#[macros::mcp_tool(
    name = "evaluate_js",
    description = "Runs JavaScript in the page; value is what JSON.stringify gives. Promises are awaited, and await works at the top level (const r = await fetch(u); r.status: the last expression statement is the value). A Map, Set, Error or cycle is null with a description (return [...map]); over 100000 characters it is cut. An exception fails with its message."
)]
#[derive(Debug, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema)]
pub struct EvaluateJsTool {
    /// Default: 'default'.
    pub instance_id: Option<String>,
    /// Default: the active tab.
    pub tab_id: Option<String>,
    /// The code to run.
    pub expression: String,
    /// As if the user had just interacted, for APIs that need it (fullscreen, clipboard, popups). Default: false.
    pub user_gesture: Option<bool>,
    /// 1 to 30000. Default: 10000.
    pub timeout_ms: Option<u64>,
}

/// What the object group of an evaluation's remote objects is named after:
/// each evaluation has its own ([`object_group::unique`]), released after it.
const GROUP: &str = "browser-control-evaluate";

/// Why a promise evaluated while the page is paused has no value. The
/// code ran up to it, and what waits for it runs once the page resumes:
/// the agent told to resume should not run the same code again unawares.
const PENDING_WHILE_PAUSED: &str = "the expression returned a promise that cannot settle while the page is paused in the debugger (the code ran up to it, and goes on after 'resume'): call 'resume' first, or read the paused frame with 'evaluate_on_call_frame'";

impl EvaluateJsTool {
    /// How long to wait for the promise the code returns
    /// ([`evaluation::EVAL_WAIT`] without `timeout_ms`), or why
    /// `timeout_ms` is refused (before any browser work).
    pub(crate) fn wait(&self) -> Result<Duration, CallToolError> {
        let (default, max) = (evaluation::EVAL_WAIT, evaluation::EVAL_MAX_WAIT_MS);
        crate::handler::arguments::wait(self.timeout_ms, default, max)
            .map_err(CallToolError::from_message)
    }

    pub async fn handle(
        params: CallToolRequestParams,
        handler: &McpHandler,
    ) -> Result<CallToolResult, CallToolError> {
        let args: EvaluateJsTool = crate::handler::parse_args(params)?;
        let wait = args.wait()?;
        let session = handler.session(args.instance_id).await?;
        let target = session.target(args.tab_id.clone()).await?;
        let wait = page_first(&target, wait, args.timeout_ms.is_some()).await?;
        // Chrome cannot await a promise while the page is paused in the
        // debugger (no microtask runs): the call would wait for the timeout.
        let awaiting = match target.paused_here().await {
            Some(_) => Await::State(wait),
            None => Await::For(wait),
        };
        let gesture = args.user_gesture == Some(true);
        // The user interacts with the tab the browser shows, which has the
        // focus fullscreen and the clipboard need (#228: a headless Chrome
        // focuses no page). Best effort; a tab in the background stays so.
        let shown = session.tab_id_of(None) == session.tab_id_of(args.tab_id.as_deref());
        if gesture && shown {
            let _ = target
                .send_raw_command("Page.bringToFront", json!({}))
                .await;
        }
        let evaluate = |expression: &str| {
            let mut params = json!({"expression": expression});
            // Opt-in only: it lets the page open popups or write the clipboard.
            if gesture {
                params["userGesture"] = json!(true);
            }
            let method = "Runtime.evaluate";
            let request = Request {
                method,
                params,
                awaiting,
            };
            evaluate_remote(&target, request, evaluation::cdp_thrown)
        };
        // `await` at the top level is refused by a script, or read as a
        // call (#135): it runs as an async function, as on Firefox (not
        // `replMode`, whose `const`s outlive the call); so does code with
        // a top-level `return`, `let`, `const` or `class` (a script refuses
        // the one and keeps the others for the next call). Code not parsed
        // (too long, or not JavaScript) runs once, as written (#188).
        // While paused too (#245: as a script it was a SyntaxError): the
        // function's promise is then read from its state, like any other.
        let form = crate::util::js::async_form(&args.expression);
        let code = match form.runs_wrapped() {
            true => form.wrapped.as_str(),
            false => args.expression.as_str(),
        };
        let error = match evaluate(code).await {
            Ok(evaluation) => return Ok(evaluation.reply()),
            Err(error) => explained(&target, error, wait).await,
        };
        let error = evaluation::error_text(&error, &args.expression);
        Err(CallToolError::from_message(error))
    }
}

/// `error` of code run in the page of `target`, with what kept it from ending
/// within `wait`: a pause, for a wait too short to be ended by it, or the tab's
/// way to another page.
async fn explained(target: &CdpTarget, error: String, wait: Duration) -> String {
    if !evaluation::is_unfinished(&error) {
        return error;
    }
    match target.paused_here().await {
        Some(paused) => evaluation::unfinished_while_paused(wait, &paused),
        None => target.explained(error, &[]).await,
    }
}

/// The least the code gets of a call that waited for its page first.
const AFTER_THE_PAGE: Duration = Duration::from_secs(1);

/// Waits for the page of `target` to answer when the tab is on its way to
/// another, or has just got there, for as long as any call, or as the agent
/// `asked` to `wait`: what is left of `wait` for the code then. The code does
/// not run on a page that does not come: Chrome would run it whenever one does,
/// long after the call (#442).
async fn page_first(
    target: &CdpTarget,
    wait: Duration,
    asked: bool,
) -> Result<Duration, CallToolError> {
    let started = Instant::now();
    let answers = target.page_answers(asked.then(|| started + wait)).await;
    answers.map_err(|leaving| CallToolError::from_message(leaving.unsent("the code")))?;
    let left = wait.saturating_sub(started.elapsed());
    Ok(left.max(wait.min(AFTER_THE_PAGE)))
}

/// How an evaluation's promise is waited for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Await {
    /// Not at all: a promise is the value (`Debugger.evaluateOnCallFrame`
    /// takes no `awaitPromise`).
    Never,
    /// Read from its state: the page is paused in the debugger, and no
    /// promise settles meanwhile (ISSUE-16). For up to this long once it is
    /// not any more ([`settled`]).
    State(Duration),
    /// For up to this long: by the command itself when one command's wait
    /// covers it ([`evaluation::EVAL_WAIT`]), else after it, in steps
    /// ([`awaited_after`]): the protocol client gives one command 10 s.
    For(Duration),
}

impl Await {
    /// Whether the command itself awaits the promise (`awaitPromise`);
    /// `None` for a command that takes no such parameter.
    fn in_command(self) -> Option<bool> {
        match self {
            Self::Never => None,
            Self::State(_) => Some(false),
            Self::For(limit) => Some(limit <= evaluation::EVAL_WAIT),
        }
    }

    /// How long the value is read for once its code sent the tab to a server.
    fn patience(self) -> Duration {
        match self {
            Self::For(limit) | Self::State(limit) => limit.min(leaving::WAIT),
            Self::Never => leaving::WAIT,
        }
    }
}

/// An evaluation command (`Runtime.evaluate`,
/// `Debugger.evaluateOnCallFrame`), its params, and how the promise it
/// gives is waited for.
pub(crate) struct Request<'a> {
    /// The CDP method.
    pub(crate) method: &'a str,
    /// Its params; those of every evaluation are added.
    pub(crate) params: Value,
    /// How its promise is waited for.
    pub(crate) awaiting: Await,
}

/// Why an evaluation has no value: the text the agent gets, and whether a
/// dialog or a pause blocks the page, whose remote objects then go with its
/// realm (releasing them would wait for a timeout).
enum Failure {
    /// The page is blocked.
    Blocked(String),
    /// Anything else.
    Said(String),
}

/// `error` as a [`Failure`]: blocked when a dialog or a pause interrupted
/// the command, else what `said` words.
fn failure(error: &cdp_browser_lite::CdpError, said: impl FnOnce() -> String) -> Failure {
    match crate::handler::dialogs::interrupted(error) {
        true => Failure::Blocked(crate::handler::cdp_failure("CDP Error", error)),
        false => Failure::Said(said()),
    }
}

/// Runs an evaluation command by reference, so functions, nodes and
/// symbols keep their description, then reads objects that have a JSON
/// form by value; the remote objects are released afterwards. A thrown
/// exception is an error worded by `thrown`. A promise is waited for as
/// `request.awaiting` says; one read from its state (the page being
/// paused) stands for its value. The objects are held in a group of this
/// evaluation's own, so its release frees nothing another evaluation
/// still holds (#275). Errors are text: the tool error type is not `Send`
/// across the release.
pub(crate) async fn evaluate_remote(
    target: &CdpTarget,
    request: Request<'_>,
    thrown: impl Fn(&Value) -> String,
) -> Result<Evaluation, String> {
    let awaiting = request.awaiting;
    let group = object_group::unique(GROUP);
    let outcome = match sent(target, request, &group).await {
        Ok(result) => read_outcome(target, result, &thrown, awaiting.patience()).await,
        Err(Failure::Blocked(text)) => return Err(text),
        Err(Failure::Said(text)) => Err(text),
    };
    // Not waited for: the code may have sent the tab to another page, and
    // Chrome releases nothing before that one comes.
    target.queue_raw_command("Runtime.releaseObjectGroup", json!({"objectGroup": group}));
    outcome
}

/// [`asked`], unless the page is paused in the debugger while it waits for the
/// promise.
async fn sent(target: &CdpTarget, request: Request<'_>, group: &str) -> Result<Value, Failure> {
    let (method, awaiting) = (request.method, request.awaiting);
    let asked = asked(target, request, group);
    match awaiting {
        Await::For(_) => unless_blocked(target, method, asked).await,
        _ => asked.await,
    }
}

/// What `waiting` gives, which waits for a promise of `method`, unless the page
/// is blocked meanwhile ([`CdpTarget::unless_blocked`]).
async fn unless_blocked(
    target: &CdpTarget,
    method: &str,
    waiting: impl Future<Output = Result<Value, Failure>>,
) -> Result<Value, Failure> {
    let raced = target.unless_blocked(waiting).await;
    raced.unwrap_or_else(|by| Err(Failure::Blocked(by.during(method))))
}

/// Sends `request` and gives its result (`{result, exceptionDetails?}`),
/// its promise waited for as `request.awaiting` says, its objects held in
/// `group`. A wait that one command covers bounds the command; a longer
/// one follows it.
async fn asked(target: &CdpTarget, request: Request<'_>, group: &str) -> Result<Value, Failure> {
    let Request {
        method,
        mut params,
        awaiting,
    } = request;
    params["returnByValue"] = json!(false);
    params["objectGroup"] = json!(group);
    params["timeout"] = json!(evaluation::EVAL_TIMEOUT_MS);
    if let Some(awaited) = awaiting.in_command() {
        params["awaitPromise"] = json!(awaited);
    }
    let started = Instant::now();
    let send = target.send_raw_command(method, params);
    let reply = match awaiting {
        Await::For(limit) if limit <= evaluation::EVAL_WAIT => tokio::time::timeout(limit, send)
            .await
            .map_err(|_| Failure::Said(evaluation::unfinished(limit)))?,
        _ => send.await,
    };
    let result = match reply {
        Ok(reply) => reply.result.unwrap_or_default(),
        Err(e) => return Err(failure(&e, || evaluation_failure(&e, started.elapsed()))),
    };
    match awaiting {
        Await::For(limit) if limit > evaluation::EVAL_WAIT => {
            awaited_after(target, result, (started, limit), group).await
        }
        // On the heap, as few pages are paused.
        Await::State(limit) => Box::pin(settled(target, result, (started, limit), group)).await,
        _ => Ok(result),
    }
}

/// The function an object is called on to hand itself back: called with
/// `awaitPromise`, Chrome awaits what it returns as `Runtime.evaluate`
/// does, a promise or a thenable.
const ITSELF: &str = "function () { return this; }";

/// `result`, whose promise the command did not await, with the promise
/// awaited until `limit` from `started` passed: the object is called on
/// to hand itself back, awaited, in waits of at most
/// [`evaluation::WAIT_STEP`], its value held in `group`. Any other value,
/// or an exception, is as it is.
async fn awaited_after(
    target: &CdpTarget,
    result: Value,
    (started, limit): (Instant, Duration),
    group: &str,
) -> Result<Value, Failure> {
    let remote = &result["result"];
    let object = remote["objectId"]
        .as_str()
        .filter(|_| remote["type"] == "object");
    let Some(id) = object.filter(|_| result.get("exceptionDetails").is_none()) else {
        return Ok(result);
    };
    let params = json!({"objectId": id, "functionDeclaration": ITSELF, "awaitPromise": true, "returnByValue": false, "objectGroup": group});
    let once = || target.send_raw_command("Runtime.callFunctionOn", params.clone());
    match evaluation::until_settled(started, limit, once).await {
        Some(Ok(reply)) => Ok(reply.result.unwrap_or_default()),
        Some(Err(e)) => Err(failure(&e, || evaluation_failure(&e, Duration::ZERO))),
        None => Err(Failure::Said(evaluation::unfinished(limit))),
    }
}

/// A failed evaluation command (after `elapsed`) as the agent should read
/// it: a page that navigated meanwhile, a script Chrome stopped after
/// `EVAL_TIMEOUT_MS`, or no result in time, say so. Chrome reports a stopped script as "Execution was
/// terminated", or as a bare "Internal error" when the expression awaited a
/// promise (Chrome 156), hence the elapsed time.
fn evaluation_failure(error: &cdp_browser_lite::CdpError, elapsed: Duration) -> String {
    let limit = Duration::from_millis(evaluation::EVAL_TIMEOUT_MS);
    match error {
        cdp_browser_lite::CdpError::ProtocolError { message, .. }
            if message.contains("Inspected target navigated or closed") =>
        {
            evaluation::NAVIGATED.to_string()
        }
        cdp_browser_lite::CdpError::ProtocolError { message, .. }
            if message.contains("Execution was terminated") || elapsed >= limit =>
        {
            evaluation::STOPPED.to_string()
        }
        cdp_browser_lite::CdpError::Timeout { timeout, .. } => evaluation::unfinished(*timeout),
        other => crate::handler::cdp_failure("CDP Error", other),
    }
}

/// The evaluation of a reply, read for `patience` at most once its code sent the
/// tab to a server, or its exception as an error.
async fn read_outcome(
    target: &CdpTarget,
    result: Value,
    thrown: &impl Fn(&Value) -> String,
    patience: Duration,
) -> Result<Evaluation, String> {
    if let Some(details) = result.get("exceptionDetails") {
        return Err(thrown(details));
    }
    let remote = &result["result"];
    let text = |key: &str| remote.get(key).and_then(Value::as_str);
    let (kind, subtype) = (text("type").unwrap_or("object"), text("subtype"));
    let read = match (text("objectId"), evaluation::cdp_reading(remote)) {
        (Some(id), Reading::Page) => {
            let read = read_in_page(target, id, subtype);
            // The code may have sent the tab to another page: the object is
            // gone once that comes, but not when the server answers with none (a
            // download, a 204), which a call waits for as for a page.
            let read = target.unless_left(patience, read).await;
            read.unwrap_or(Ok(None))?
        }
        _ => None,
    };
    let read = read.and_then(|read| evaluation::from_read(kind, subtype, &read));
    let Some(mut evaluation) = read else {
        return Ok(evaluation::from_cdp(remote));
    };
    // Chrome calls every array-like an `array`: one whose JSON form is an
    // object (a `DOMTokenList`: `{"0": "a"}`) is none, as on Firefox.
    if evaluation.json.starts_with('{') && evaluation.subtype.as_deref() == Some("array") {
        evaluation.subtype = None;
    }
    Ok(evaluation)
}

/// `result` of code that ran on a paused page, with the value of its promise, if
/// it gave one, read from its internal state: a rejection fails with its reason,
/// and a pending promise fails because it cannot settle while the page is paused.
/// Once the page runs again, as one that another call resumed meanwhile, it is
/// awaited as any other, until `limit` from `started` passed.
async fn settled(
    target: &CdpTarget,
    result: Value,
    (started, limit): (Instant, Duration),
    group: &str,
) -> Result<Value, Failure> {
    let promise = &result["result"];
    if result.get("exceptionDetails").is_some() || promise["subtype"] != "promise" {
        return Ok(result);
    }
    let params = json!({"objectId": promise["objectId"], "ownProperties": true});
    let properties = target.send_raw_command("Runtime.getProperties", params);
    let reply = properties
        .await
        .map_err(|e| failure(&e, || crate::handler::cdp_failure("CDP Error", &e)))?
        .result
        .unwrap_or_default();
    let internal = |name: &str| {
        reply["internalProperties"]
            .as_array()
            .and_then(|slots| slots.iter().find(|slot| slot["name"] == name))
            .map(|slot| slot["value"].clone())
            .unwrap_or_default()
    };
    let value = internal("[[PromiseResult]]");
    match internal("[[PromiseState]]")["value"].as_str() {
        Some("fulfilled") => Ok(json!({ "result": value })),
        Some("rejected") => {
            let reason = evaluation::cdp_thrown(&json!({"exception": value}));
            Err(Failure::Said(format!("{reason} (the promise rejected)")))
        }
        _ if target.paused_here().await.is_some() => {
            Err(Failure::Said(PENDING_WHILE_PAUSED.to_string()))
        }
        _ => {
            let awaited = awaited_after(target, result, (started, limit), group);
            unless_blocked(target, "Runtime.callFunctionOn", awaited).await
        }
    }
}

/// What [`evaluation::READ`] answers for the remote object `object_id` of
/// Chrome's `subtype` (one string, however deep the value), or `None` when
/// it could not run. What the value's own code throws meanwhile (a getter, a
/// `toJSON`) is part of the answer, so the debugger does not pause at it
/// (`silent`, #460). A dialog that code opens, or a breakpoint in it, leaves the
/// value unread, which is an error (it was `null`). So does a page on its way to
/// another, or gone, as the code may have meant (`window.close()`): the value is
/// then what Chrome says of it.
async fn read_in_page(
    target: &CdpTarget,
    object_id: &str,
    subtype: Option<&str>,
) -> Result<Option<String>, String> {
    let params = json!({
        "objectId": object_id,
        "functionDeclaration": evaluation::READ,
        "arguments": [{"value": evaluation::EVAL_MAX_CHARS}, {"value": subtype}],
        "returnByValue": true,
        "silent": true,
    });
    let call = "Runtime.callFunctionOn";
    let read = match target.send_interruptible(call, params).await {
        Err(Interruption::Closed | Interruption::Crashed) => return Ok(None),
        Err(stopped) => return Err(stopped.during(call)),
        // A dialog was open before the read.
        Ok(Err(error)) if interrupted(&error) && target.leaving().await.is_none() => {
            return Err(crate::handler::cdp_failure("CDP Error", &error));
        }
        Ok(read) => read.ok().and_then(|reply| reply.result),
    };
    let read = read.filter(|read| read.get("exceptionDetails").is_none());
    let value = read.and_then(|read| Some(read.pointer("/result/value")?.as_str()?.to_string()));
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::cdp_domains::page::leaving::{Leaving, Shown};
    use crate::handler::cdp_domains::tests::spawn_mock_chrome_server;
    use crate::handler::chrome_instance::MockChromeManager;
    use rust_mcp_sdk::schema::CallToolRequestParams;
    use serde_json::json;
    use std::sync::Arc;
    use tokio::sync::Mutex;

    #[tokio::test]
    async fn test_evaluate_js_params_deserialization() {
        let params: Result<CallToolRequestParams, _> = serde_json::from_value(json!({
            "name": "evaluate_js",
            "arguments": {
                "expression": "console.log('test')"
            }
        }));
        assert!(params.is_ok());
    }

    #[tokio::test]
    async fn test_evaluate_js_tool_deserialization() {
        let tool: Result<EvaluateJsTool, _> = serde_json::from_value(json!({
            "expression": "2 + 2"
        }));
        assert!(tool.is_ok());
        assert_eq!(tool.unwrap().expression, "2 + 2");
    }

    #[tokio::test]
    async fn test_evaluate_js_missing_expression_fails() {
        let handler = McpHandler::new_test();
        let params: CallToolRequestParams = serde_json::from_value(json!({
            "name": "evaluate_js",
            "arguments": {}
        }))
        .unwrap();

        let result = EvaluateJsTool::handle(params, &handler).await;
        assert!(result.is_err());
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("missing field `expression`")
        );
    }

    #[tokio::test]
    async fn test_evaluate_js_handle() {
        let port = spawn_mock_chrome_server().await;

        let mut handler = McpHandler::new_test();
        Arc::get_mut(&mut handler.default_session)
            .unwrap()
            .chrome_manager = Arc::new(Mutex::new(MockChromeManager::new(port)));

        let params: CallToolRequestParams = serde_json::from_value(json!({
            "name": "evaluate_js",
            "arguments": {
                "expression": "2 + 2"
            }
        }))
        .unwrap();

        let result = EvaluateJsTool::handle(params, &handler).await;
        assert!(result.is_ok(), "Handle should succeed: {:?}", result.err());

        let call_result = result.unwrap();
        assert!(!call_result.content.is_empty());
        // TOL-08: the reply is JSON, not the Rust Debug of the protocol message
        let text = call_result.content[0]
            .as_text_content()
            .unwrap()
            .text
            .clone();
        assert!(!text.contains("WsResponse"), "{text}");
        assert!(
            serde_json::from_str::<serde_json::Value>(&text).is_ok(),
            "{text}"
        );
    }

    // A responder reply with a "result" key is sent as the whole message,
    // hence the double "result" below.
    use crate::handler::cdp_domains::tests::{
        call, mock_handler, received, reply_text, spawn_recording_mock,
    };

    /// #442: code is not sent to a tab that waits for a server which has not
    /// answered: Chrome would run it whenever a page comes, long after the
    /// call failed, in that page.
    #[tokio::test]
    async fn code_is_not_run_in_a_page_that_has_not_come() {
        // Given a tab on its way to a page that does not come
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        session.target(None).await.unwrap();
        let state = session.dialog_state(None).unwrap();
        state.lock().await.leaves = Some(Leaving::silent("http://b.test/slow"));
        mock.clear_commands();
        // When code is run
        let code = call("evaluate_js", json!({"expression": "document.title = 1"}));
        let error = EvaluateJsTool::handle(code, &handler).await.unwrap_err();
        // Then it is refused, saying it did not run, and nothing was sent
        let error = error.to_string();
        assert!(error.contains(": the code was not run."), "{error}");
        assert!(mock.commands_named("Runtime.evaluate").is_empty());
        // And once the page answers, it runs, and the tab is on its way no more
        state.lock().await.leaves = Some(Leaving::to(Shown::Tab, "http://b.test/slow"));
        let code = json!({"expression": "document.title = 1", "timeout_ms": 1000});
        let ran = EvaluateJsTool::handle(call("evaluate_js", code), &handler).await;
        ran.unwrap();
        assert!(state.lock().await.leaves.is_none());
    }

    /// ISSUE-43, #135: an expression awaiting at its top level, which a
    /// script refuses or reads as a call, runs as an async function (as on
    /// Firefox). #188: one too long to be parsed runs once, as written, and
    /// the browser's error comes back with a note on the limit: it is never
    /// run a second time on what an error says.
    #[tokio::test]
    async fn top_level_await_runs_as_an_async_function() {
        // Given a page that refuses top-level await
        let mock = spawn_recording_mock().await;
        mock.respond_with("Runtime.evaluate", |params| {
            match params["expression"].as_str().unwrap_or_default().starts_with("(async () =>") {
                true => json!({"result": {"result": {"type": "number", "value": 7, "description": "7"}}}),
                false => json!({"result": {"result": {"type": "object"}, "exceptionDetails": {"text": "Uncaught",
                    "lineNumber": 0, "columnNumber": 0, "exception": {"type": "object", "subtype": "error",
                    "description": "SyntaxError: await is only valid in async functions and the top level bodies of modules"}}}}),
            }
        });
        let handler = mock_handler(mock.http_port);
        let evaluate = |expression: &str| {
            let args = json!({"expression": expression});
            EvaluateJsTool::handle(call("evaluate_js", args), &handler)
        };
        let expressions = |from: usize| -> Vec<Value> {
            let sent = mock.commands_named("Runtime.evaluate");
            sent[from..]
                .iter()
                .map(|c| c.params["expression"].clone())
                .collect()
        };
        let wrapped = |e: &str| json!(crate::util::js::with_top_level_await(e));
        // When evaluate_js runs expressions with await, one read as a call
        for expression in ["const r = await fetch('/a'); r.json()", "(await p).length"] {
            let sent = mock.commands_named("Runtime.evaluate").len();
            let reply = evaluate(expression).await.unwrap();
            // Then each runs wrapped at once, and answers the value
            let body: Value = serde_json::from_str(&reply_text(&reply)).unwrap();
            assert_eq!(body["value"], 7);
            assert_eq!(expressions(sent), [wrapped(expression)]);
        }
        // And one too long to be parsed runs once, as written: the
        // browser's error is returned, with a note on the limit
        let padding = " ".repeat(crate::util::top_level_await::MAX_PARSED_LEN);
        let missed = format!("if (s) /'/.test(s);{padding} await f()");
        let missed = missed.as_str();
        let sent = mock.commands_named("Runtime.evaluate").len();
        let error = evaluate(missed).await.unwrap_err().to_string();
        assert_eq!(expressions(sent), [json!(missed)]);
        assert!(error.contains("await is only valid"), "{error}");
        assert!(
            error.contains("over 64 KB") && error.contains("(async () => {"),
            "{error}"
        );
        // And a short expression's error carries no such note
        mock.respond_with("Runtime.evaluate", |_| {
            json!({"result": {"result": {"type": "object"}, "exceptionDetails": {"text": "Uncaught",
                "lineNumber": 0, "columnNumber": 0, "exception": {"type": "object", "subtype": "error",
                "description": "ReferenceError: nope is not defined"}}}})
        });
        let error = evaluate("nope").await.unwrap_err().to_string();
        assert!(
            error.contains("nope is not defined") && !error.contains("64 KB"),
            "{error}"
        );
    }

    /// #121: `user_gesture: true` runs the expression as if the user had
    /// just interacted (`userGesture`), also when it runs as an async
    /// function; without it Chrome is not asked to.
    #[tokio::test]
    async fn user_gesture_is_sent_only_when_asked() {
        // Given a page that refuses top-level await
        let mock = spawn_recording_mock().await;
        mock.respond_with("Runtime.evaluate", |params| {
            match params["expression"].as_str().unwrap_or_default().starts_with("(async () =>") {
                true => json!({"result": {"result": {"type": "boolean", "value": true}}}),
                false => json!({"result": {"result": {"type": "object"}, "exceptionDetails": {"text": "Uncaught",
                    "lineNumber": 0, "columnNumber": 0, "exception": {"type": "object", "subtype": "error",
                    "description": "SyntaxError: await is only valid in async functions and the top level bodies of modules"}}}}),
            }
        });
        let handler = mock_handler(mock.http_port);
        // When evaluate_js runs with user_gesture true, then without it
        let expression = "await document.body.requestFullscreen()";
        for args in [
            json!({"expression": expression, "user_gesture": true}),
            json!({"expression": expression}),
        ] {
            EvaluateJsTool::handle(call("evaluate_js", args), &handler)
                .await
                .unwrap();
        }
        // Then only the first call's evaluations asked for a user gesture
        let gestures: Vec<Value> = mock
            .commands_named("Runtime.evaluate")
            .iter()
            .map(|c| c.params["userGesture"].clone())
            .collect();
        assert_eq!(gestures, [json!(true), Value::Null]);
    }

    /// #228 (Chrome): a user gesture on the tab the browser shows brings
    /// it to the front first, as the user's interaction would: a page that
    /// is not focused (a headless Chrome focuses none) is refused
    /// fullscreen and the clipboard though it has the activation. Without
    /// the gesture nothing is brought to the front.
    #[tokio::test]
    async fn a_user_gesture_brings_the_shown_tab_to_the_front() {
        // Given a shown tab
        let mock = spawn_recording_mock().await;
        mock.respond_with(
            "Runtime.evaluate",
            |_| json!({"result": {"result": {"type": "boolean", "value": true}}}),
        );
        let handler = mock_handler(mock.http_port);
        // When evaluate_js runs with user_gesture true, then without it
        for args in [
            json!({"expression": "1", "user_gesture": true}),
            json!({"expression": "2"}),
        ] {
            EvaluateJsTool::handle(call("evaluate_js", args), &handler)
                .await
                .unwrap();
        }
        // Then the tab was brought to the front once, before the gesture
        let order: Vec<String> = mock
            .commands()
            .into_iter()
            .map(|c| c.method)
            .filter(|m| m == "Page.bringToFront" || m == "Runtime.evaluate")
            .collect();
        assert_eq!(
            order,
            ["Page.bringToFront", "Runtime.evaluate", "Runtime.evaluate"]
        );
    }

    /// What Chrome answers for `READ` when the page gave `answer`: one
    /// string.
    fn read_reply(answer: &Value) -> Value {
        json!({"result": {"result": {"type": "string", "value": answer.to_string()}}})
    }

    /// `READ`'s answer for an object whose JSON form is `value`.
    fn json_answer(value: &Value) -> Value {
        json!({"json": value.to_string()})
    }

    /// EVL-02: an object is evaluated by reference, read in the page, and
    /// the remote objects are released.
    #[tokio::test]
    async fn object_result_is_read_in_the_page_and_released() {
        // Given a page where the expression is a plain object
        let mock = spawn_recording_mock().await;
        mock.respond_with("Runtime.evaluate", |_| {
            json!({"result": {"result": {"type": "object", "className": "Object", "description": "Object", "objectId": "o1"}}})
        });
        mock.respond_with("Runtime.callFunctionOn", |_| {
            read_reply(&json_answer(&json!({"a": 1})))
        });
        let handler = mock_handler(mock.http_port);
        // When evaluate_js runs
        let reply = EvaluateJsTool::handle(
            call("evaluate_js", json!({"expression": "({a: 1})"})),
            &handler,
        )
        .await
        .unwrap();
        // Then the reply has the value in the shared shape
        let body: Value = serde_json::from_str(&reply_text(&reply)).unwrap();
        assert_eq!(body, json!({"value": {"a": 1}, "type": "object"}));
        // And the wire params were by reference, then by value, then released
        let evaluate = &mock.commands_named("Runtime.evaluate")[0].params;
        assert_eq!(evaluate["returnByValue"], false);
        assert_eq!(evaluate["awaitPromise"], true);
        // #460: the agent's code pauses at what it throws, the read does not
        assert!(evaluate.get("silent").is_none());
        let group = evaluate["objectGroup"].as_str().unwrap();
        assert!(group.starts_with(GROUP), "{group}");
        let read = &mock.commands_named("Runtime.callFunctionOn")[0].params;
        assert_eq!(
            (read["objectId"].as_str(), read["returnByValue"].as_bool()),
            (Some("o1"), Some(true))
        );
        assert_eq!(read["silent"], true);
        let released = received(mock, "Runtime.releaseObjectGroup", 1).await;
        assert_eq!(released[0].params["objectGroup"], group);
    }

    /// What evaluate_js says of an object whose read does not answer before
    /// `stop`: a dialog that a getter of it opens, one a timer opened `before`, or
    /// the end of its page (`gone`).
    async fn said_of_an_unread_object(stop: &'static str) -> String {
        use crate::handler::cdp_domains::tests::{make_event, on_own_runtime};
        use crate::handler::dialogs::OpenDialog;
        use cdp_browser_lite::test_support::mock_devtools::{MockDevTools, MockWsBehavior};
        let mock = on_own_runtime(|| MockDevTools::start(MockWsBehavior::StayOpen));
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let (dialog, debugger) = (session.dialog_state(None), session.debugger_state(None));
        let (dialog, debugger) = (dialog.unwrap(), debugger.unwrap());
        let alert = || OpenDialog::from_chrome(&json!({"type": "alert", "message": "mine"}));
        let before = (stop == "before").then(|| dialog.clone());
        mock.respond_with("Runtime.evaluate", move |_| {
            before.iter().for_each(|dialog| dialog.try_lock().unwrap().open = Some(alert()));
            json!({"result": {"result": {"type": "object", "className": "Object", "description": "Object", "objectId": "o1"}}})
        });
        mock.respond_with("Runtime.callFunctionOn", |_| {
            std::thread::sleep(Duration::from_secs(3));
            json!({"result": {"result": {"type": "string", "value": "{\"json\": \"{}\"}"}}})
        });
        tokio::spawn(async move {
            received(mock, "Runtime.callFunctionOn", 1).await;
            if stop != "gone" {
                dialog.lock().await.open = Some(alert());
                return;
            }
            let gone = make_event("Inspector.targetCrashed", json!({}));
            debugger.lock().await.frame_events.announce(gone);
        });
        let args = json!({"expression": "odd"});
        let reply = EvaluateJsTool::handle(call("evaluate_js", args), &handler).await;
        reply.map_or_else(|error| error.to_string(), |reply| reply_text(&reply))
    }

    /// #460: a value that a dialog keeps from being read, one of its own code's or
    /// not, is not read, and the reply says so: it was `null`. One whose page goes
    /// meanwhile, as its code may have meant (`window.close()`), is what Chrome
    /// said of it.
    #[tokio::test]
    async fn a_value_the_page_keeps_from_being_read_is_an_error() {
        // Given an object that cannot be read; when evaluate_js evaluates it
        let (during, before, gone) = tokio::join!(
            said_of_an_unread_object("during"),
            said_of_an_unread_object("before"),
            said_of_an_unread_object("gone"),
        );
        // Then it fails with what keeps the value, or describes it
        for kept in [during, before] {
            assert!(kept.contains("alert dialog (\"mine\")"), "{kept}");
        }
        let gone: Value = serde_json::from_str(&gone).unwrap();
        let described = json!({"value": null, "type": "object", "description": "Object"});
        assert_eq!(gone, described);
    }

    /// #460: an object that code returns as it sends its tab to a server which
    /// does not answer is not read either, and the reply is what Chrome says of it:
    /// nothing stopped the code.
    #[tokio::test]
    async fn an_object_of_code_that_leaves_its_page_is_described() {
        // Given code that leaves its page
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let dialog = handler.session(None).await.unwrap().dialog_state(None);
        let dialog = dialog.unwrap();
        mock.respond_with("Runtime.evaluate", move |_| {
            dialog.try_lock().unwrap().leaves = Some(Leaving::silent("http://b.test/slow"));
            json!({"result": {"result": {"type": "object", "className": "Object", "description": "Object", "objectId": "o1"}}})
        });
        // When evaluate_js runs it
        let args = json!({"expression": "location = '/slow'; ({a: 1})"});
        let reply = EvaluateJsTool::handle(call("evaluate_js", args), &handler).await;
        // Then the object is described
        let body: Value = serde_json::from_str(&reply_text(&reply.unwrap())).unwrap();
        assert_eq!(
            body,
            json!({"value": null, "type": "object", "description": "Object"})
        );
        assert!(mock.commands_named("Runtime.callFunctionOn").is_empty());
    }

    /// #275: each evaluation holds its objects in a group of its own and
    /// releases only that one, so a call ending while another still awaits
    /// its promise (past one command's wait) leaves that promise alone.
    #[tokio::test]
    async fn each_evaluation_releases_only_its_own_group() {
        // Given a page where slow() gives a promise awaited after the
        // command, and quick() a number
        let mock = spawn_recording_mock().await;
        mock.respond_with("Runtime.evaluate", |params| match params["expression"] == "slow()" {
            true => json!({"result": {"result": {"type": "object", "subtype": "promise", "className": "Promise", "objectId": "p1"}}}),
            false => json!({"result": {"result": {"type": "number", "value": 1, "description": "1"}}}),
        });
        mock.respond_with(
            "Runtime.callFunctionOn",
            |_| json!({"result": {"result": {"type": "string", "value": "done"}}}),
        );
        let handler = mock_handler(mock.http_port);
        // When evaluate_js runs both
        for args in [
            json!({"expression": "slow()", "timeout_ms": 20000}),
            json!({"expression": "quick()"}),
        ] {
            EvaluateJsTool::handle(call("evaluate_js", args), &handler)
                .await
                .unwrap();
        }
        // Then each used a group of its own, the awaited promise's included
        let group = |params: &Value| params["objectGroup"].as_str().unwrap().to_string();
        let evaluated: Vec<String> = mock
            .commands_named("Runtime.evaluate")
            .iter()
            .map(|c| group(&c.params))
            .collect();
        assert_ne!(evaluated[0], evaluated[1]);
        let awaited = &mock.commands_named("Runtime.callFunctionOn")[0].params;
        assert_eq!(
            (awaited["objectId"].as_str(), group(awaited)),
            (Some("p1"), evaluated[0].clone())
        );
        // And each released only its own
        let released: Vec<String> = received(mock, "Runtime.releaseObjectGroup", 2)
            .await
            .iter()
            .map(|c| group(&c.params))
            .collect();
        assert_eq!(released, evaluated);
    }

    /// The promise states Chrome 156 reported while paused (fixture).
    fn promise_states() -> Value {
        serde_json::from_str(include_str!(
            "../../../../tests/fixtures/cdp/runtime-promise-states.json"
        ))
        .unwrap()
    }

    /// A mock tab paused in the debugger whose `Runtime.evaluate` returns
    /// the promise `state` of the fixture.
    async fn paused_on(state: &str) -> (crate::handler::McpHandler, impl Fn(&str) -> Vec<Value>) {
        let mock = spawn_recording_mock().await;
        let case = promise_states()[state].clone();
        let evaluated = json!({"result": case["evaluate"].clone()});
        mock.respond_with("Runtime.evaluate", move |_| evaluated.clone());
        let properties = json!({"result": case["getProperties"].clone()});
        mock.respond_with("Runtime.getProperties", move |_| properties.clone());
        mock.respond_with("Runtime.callFunctionOn", |_| {
            read_reply(&json_answer(&json!({"a": 5})))
        });
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let debugger = session.debugger_state(None).unwrap();
        debugger.lock().await.paused_call_frame_id = Some("f1".into());
        let sent = move |method: &str| {
            mock.commands_named(method)
                .into_iter()
                .map(|c| c.params)
                .collect()
        };
        (handler, sent)
    }

    /// ISSUE-16: while the page is paused in the debugger Chrome cannot
    /// await a promise (no microtask runs), so the evaluation does not
    /// await, and a settled promise is read from its state.
    #[tokio::test]
    async fn paused_page_evaluates_without_awaiting() {
        // Given a tab paused in the debugger, and an expression giving a fulfilled promise
        let (handler, sent) = paused_on("fulfilled").await;
        // When evaluate_js runs it
        let args = json!({"expression": "Promise.resolve({a: 5})"});
        let reply = EvaluateJsTool::handle(call("evaluate_js", args), &handler)
            .await
            .unwrap();
        // Then it was not awaited, and the reply is the promise's value
        let evaluated = sent("Runtime.evaluate");
        assert_eq!(evaluated.last().unwrap()["awaitPromise"], false);
        let body: Value = serde_json::from_str(&reply_text(&reply)).unwrap();
        assert_eq!(body, json!({"value": {"a": 5}, "type": "object"}));
        // And the value was read from the promise's result
        let read = &sent("Runtime.callFunctionOn")[0];
        let result = &promise_states()["fulfilled"]["getProperties"]["internalProperties"][2];
        assert_eq!(read["objectId"], result["value"]["objectId"]);
    }

    /// ISSUE-16: while paused, a rejected promise fails with its reason and
    /// a pending one fails at once saying why it cannot settle.
    #[tokio::test]
    async fn paused_page_explains_unsettled_promises() {
        // Given a tab paused in the debugger, and a rejected promise
        let (handler, _) = paused_on("rejected").await;
        // When evaluate_js runs it, then it fails with the rejection
        let args = json!({"expression": "Promise.reject(new Error('no'))"});
        let error = EvaluateJsTool::handle(call("evaluate_js", args), &handler)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "Error: no (the promise rejected)");
        // Given a pending promise instead
        let (handler, _) = paused_on("pending").await;
        // When evaluate_js runs it, then it fails at once saying why
        let args = json!({"expression": "new Promise(() => {})"});
        let run = EvaluateJsTool::handle(call("evaluate_js", args), &handler);
        let outcome = tokio::time::timeout(std::time::Duration::from_secs(2), run).await;
        let error = outcome.expect("answers at once").unwrap_err().to_string();
        assert!(error.contains("paused in the debugger"), "{error}");
        assert!(error.contains("'resume'"), "{error}");
    }

    /// A handler whose tab pauses in the debugger as soon as Chrome was sent
    /// `method`, which it answers, as it does no promise of a paused page, only
    /// after `held`. Each of `pauses` lasts so many ms.
    async fn pausing_at(
        method: &'static str,
        held: Duration,
        pauses: &'static [u64],
    ) -> McpHandler {
        use crate::handler::cdp_domains::tests::on_own_runtime;
        use cdp_browser_lite::test_support::mock_devtools::{MockDevTools, MockWsBehavior};
        let mock = on_own_runtime(|| MockDevTools::start(MockWsBehavior::StayOpen));
        let answer = move |answered: &str| {
            if answered == method {
                std::thread::sleep(held);
                return json!({"result": {"result": {"type": "number", "value": 7}}});
            }
            json!({"result": {"result": {"type": "object", "subtype": "promise", "className": "Promise", "objectId": "p1"}}})
        };
        for answered in ["Runtime.evaluate", "Runtime.callFunctionOn"] {
            mock.respond_with(answered, move |_| answer(answered));
        }
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        session.target(None).await.unwrap();
        let state = session.debugger_state(None).unwrap();
        mock.clear_commands();
        tokio::spawn(async move {
            received(mock, method, 1).await;
            for (number, ms) in (1..).zip(pauses) {
                let mut paused = state.lock().await;
                paused.paused_call_frame_id = Some("f1".into());
                paused.pause_number = number;
                drop(paused);
                tokio::time::sleep(Duration::from_millis(*ms)).await;
            }
            state.lock().await.paused_call_frame_id = None;
        });
        handler
    }

    /// #466: a page that pauses as the code is on its way ends the call at once,
    /// naming the pause: Chrome told of it before the call listened, and the call
    /// waited for the 10 s it takes at most, or for its `timeout_ms`. One too short
    /// for a pause to settle ends first, and names it as well.
    #[tokio::test]
    async fn a_pause_of_just_before_ends_the_call() {
        for (method, timeout_ms) in [
            ("Runtime.evaluate", 100),
            ("Runtime.evaluate", 10_000),
            ("Runtime.callFunctionOn", 20_000),
        ] {
            // Given a page that pauses as `method`, which awaits, is sent
            let handler = pausing_at(method, Duration::from_secs(3), &[60_000]).await;
            // When evaluate_js runs code there
            let args = json!({"expression": "1", "timeout_ms": timeout_ms});
            let run = EvaluateJsTool::handle(call("evaluate_js", args), &handler);
            let run = tokio::time::timeout(Duration::from_secs(2), run).await;
            // Then it fails at once, naming the pause
            let error = run.expect("answers at once").unwrap_err().to_string();
            assert!(error.contains("paused in the debugger"), "{error}");
        }
    }

    /// #466: a pause that the agent ends at once, with a `resume` or a step sent with
    /// the code, does not end the call, which gives the value.
    #[tokio::test]
    async fn a_pause_that_ends_at_once_leaves_the_value() {
        // Given a page that five pauses hold as the code is sent, for longer than one may
        let held = Duration::from_millis(900);
        let handler = pausing_at("Runtime.evaluate", held, &[60; 5]).await;
        // When evaluate_js runs code there
        let args = json!({"expression": "1"});
        let reply = EvaluateJsTool::handle(call("evaluate_js", args), &handler).await;
        // Then the reply has its value
        let body: Value = serde_json::from_str(&reply_text(&reply.unwrap())).unwrap();
        assert_eq!(body["value"], 7);
    }

    /// #466: a promise that is pending on a page that was paused is awaited once it
    /// is not any more: it said that the page was paused.
    #[tokio::test]
    async fn a_promise_is_awaited_once_the_page_runs_again() {
        // Given a tab paused as the code is sent, which runs on before its promise is read
        let mock = spawn_recording_mock().await;
        let case = promise_states()["pending"].clone();
        let evaluated = json!({"result": case["evaluate"].clone()});
        mock.respond_with("Runtime.evaluate", move |_| evaluated.clone());
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let state = session.debugger_state(None).unwrap();
        state.lock().await.paused_call_frame_id = Some("f1".into());
        let properties = json!({"result": case["getProperties"].clone()});
        mock.respond_with("Runtime.getProperties", move |_| {
            state.try_lock().unwrap().paused_call_frame_id = None;
            properties.clone()
        });
        mock.respond_with("Runtime.callFunctionOn", |params| {
            assert_eq!(params["awaitPromise"], true);
            json!({"result": {"result": {"type": "number", "value": 7}}})
        });
        // When evaluate_js runs it
        let args = json!({"expression": "fetch('/a')"});
        let reply = EvaluateJsTool::handle(call("evaluate_js", args), &handler).await;
        // Then the reply has what the promise settled to
        let body: Value = serde_json::from_str(&reply_text(&reply.unwrap())).unwrap();
        assert_eq!(body["value"], 7);
    }

    /// #466: with a frame of another origin paused, the page runs on, and its promises
    /// are awaited: a pending one failed saying that the page was paused.
    #[tokio::test]
    async fn a_page_whose_frame_is_paused_awaits_its_promises() {
        use crate::handler::cdp_domains::frame_scope::tests::with_a_watched_frame;
        // Given a page with a frame of another origin that is paused
        let mock = spawn_recording_mock().await;
        let (handler, frame) = with_a_watched_frame(mock).await;
        let session = handler.session(None).await.unwrap();
        let state = session.debugger_state(None).unwrap();
        let mut paused = state.lock().await;
        paused.paused_call_frame_id = Some("c1".into());
        paused.paused_frame = Some(frame);
        drop(paused);
        mock.respond_with(
            "Runtime.evaluate",
            |_| json!({"result": {"result": {"type": "number", "value": 7}}}),
        );
        // When evaluate_js runs code in the page
        let args = json!({"expression": "fetch('/a')"});
        EvaluateJsTool::handle(call("evaluate_js", args), &handler)
            .await
            .unwrap();
        // Then its promise was awaited
        let code = mock.commands_named("Runtime.evaluate");
        let code = code
            .iter()
            .find(|c| c.params["expression"] == "fetch('/a')");
        assert_eq!(code.unwrap().params["awaitPromise"], true);
    }

    /// #246 (Chrome): a Date is asked of the page for its JSON form, as a
    /// plain object is (it had `value: null`); an invalid one, whose form
    /// is `null`, is described as the page says it reads.
    #[tokio::test]
    async fn a_date_is_its_json_form() {
        let valid = json!({"json": "\"1970-01-01T00:00:00.000Z\"", "class": "Date"});
        for (described, measured, form, expected) in [
            (
                "Thu Jan 01 1970 01:00:00 GMT+0100 (Central European Standard Time)",
                valid,
                json!("1970-01-01T00:00:00.000Z"),
                "Date",
            ),
            (
                "Invalid Date",
                json!({"label": "Invalid Date"}),
                Value::Null,
                "Invalid Date",
            ),
        ] {
            // Given a page where the expression gives a Date
            let mock = spawn_recording_mock().await;
            let date = json!({"type": "object", "subtype": "date", "className": "Date", "description": described, "objectId": "d1"});
            mock.respond_with(
                "Runtime.evaluate",
                move |_| json!({"result": {"result": date.clone()}}),
            );
            mock.respond_with("Runtime.callFunctionOn", move |_| read_reply(&measured));
            let handler = mock_handler(mock.http_port);
            // When evaluate_js returns it
            let args = json!({"expression": "new Date(0)"});
            let reply = EvaluateJsTool::handle(call("evaluate_js", args), &handler)
                .await
                .unwrap();
            // Then the page was asked for its JSON form, which is the value
            let asked = &mock.commands_named("Runtime.callFunctionOn")[0].params;
            assert_eq!(asked["objectId"], "d1");
            assert_eq!(asked["functionDeclaration"], evaluation::READ);
            assert_eq!(asked["arguments"][1]["value"], "date");
            let body: Value = serde_json::from_str(&reply_text(&reply)).unwrap();
            let wanted = json!({"value": form, "type": "object", "subtype": "date", "description": expected});
            assert_eq!(body, wanted);
        }
    }

    /// 1.1.0 (Chrome 158, paused in the debugger): an error is what Chrome
    /// reported, without a line and column (the stack the page is paused
    /// in placed it in another script: #251), and nothing is probed first.
    #[tokio::test]
    async fn errors_of_a_paused_page_are_what_chrome_reported() {
        // Given what Chrome answered while paused in a function a timer called
        let chrome: Value = serde_json::from_str(include_str!(
            "../../../../tests/fixtures/cdp/runtime-evaluate-paused.json"
        ))
        .unwrap();
        let mock = spawn_recording_mock().await;
        mock.respond_with("Runtime.evaluate", move |params| {
            let code = params["expression"].as_str().unwrap_or_default();
            json!({"result": chrome[code].clone()})
        });
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let debugger = session.debugger_state(None).unwrap();
        debugger.lock().await.paused_call_frame_id = Some("f1".into());
        // When evaluate_js runs code that throws
        let args = json!({"expression": "0;\nnull.x"});
        let error = EvaluateJsTool::handle(call("evaluate_js", args), &handler)
            .await
            .unwrap_err();
        // Then the error is what was thrown
        assert_eq!(
            error.to_string(),
            "TypeError: Cannot read properties of null (reading 'x')"
        );
        // And the code was the one evaluation
        let evaluated = mock.commands_named("Runtime.evaluate");
        assert_eq!(evaluated.len(), 1);
        assert_eq!(evaluated[0].params["expression"], "0;\nnull.x");
    }

    /// #270 (Chrome): a value nested deeper than the protocol client's
    /// parser takes (125 levels: Chrome's reply then held 128) crosses as
    /// the page's text, and the reply holds it whole; a Map is described
    /// by the page with its subtype.
    #[tokio::test]
    async fn deep_values_and_maps_are_read_in_the_page() {
        let deep = format!("{}7{}", "[".repeat(300), "]".repeat(300));
        for (subtype, answer, wanted) in [
            ("array", json!({"json": deep}), format!("\"value\": {deep}")),
            (
                "map",
                json!({"label": "Map(2)"}),
                "\"description\": \"Map(2)\"".into(),
            ),
        ] {
            // Given a page where the expression gives such an object
            let mock = spawn_recording_mock().await;
            let object = json!({"type": "object", "subtype": subtype, "objectId": "o1"});
            mock.respond_with(
                "Runtime.evaluate",
                move |_| json!({"result": {"result": object.clone()}}),
            );
            mock.respond_with("Runtime.callFunctionOn", move |_| read_reply(&answer));
            let handler = mock_handler(mock.http_port);
            // When evaluate_js returns it
            let args = json!({"expression": "x"});
            let reply = EvaluateJsTool::handle(call("evaluate_js", args), &handler)
                .await
                .unwrap();
            // Then the page was asked with its subtype, and its answer is the reply
            let asked = &mock.commands_named("Runtime.callFunctionOn")[0].params;
            assert_eq!(asked["arguments"][1]["value"], subtype);
            let text = reply_text(&reply);
            assert!(text.contains(&wanted), "{}", &text[..text.len().min(200)]);
        }
    }

    /// #245: code with a top-level `await` runs as an async function while
    /// the page is paused too (as a plain script it was a SyntaxError), and
    /// its promise is read like any other.
    #[tokio::test]
    async fn paused_page_runs_top_level_await_as_an_async_function() {
        // Given a tab paused in the debugger, and code that awaits
        let (handler, sent) = paused_on("pending").await;
        let code = "await Promise.resolve(5)";
        // When evaluate_js runs it
        let args = json!({"expression": code});
        let error = EvaluateJsTool::handle(call("evaluate_js", args), &handler)
            .await
            .unwrap_err()
            .to_string();
        // Then it ran as an async function, not awaited
        let evaluated = sent("Runtime.evaluate");
        let evaluated = evaluated.last().unwrap();
        let wrapped = crate::util::js::with_top_level_await(code);
        assert_eq!(evaluated["expression"], json!(wrapped));
        assert_eq!(evaluated["awaitPromise"], false);
        // And its pending promise fails naming the pause, not the syntax
        assert!(error.contains("paused in the debugger"), "{error}");
        assert!(error.contains("goes on after 'resume'"), "{error}");
        // Given code whose `await` is not reached: its promise is fulfilled
        let (handler, _) = paused_on("fulfilled").await;
        // When evaluate_js runs it
        let args = json!({"expression": "if (false) await 0; ({a: 5})"});
        let reply = EvaluateJsTool::handle(call("evaluate_js", args), &handler)
            .await
            .unwrap();
        // Then the reply is its value
        let body: Value = serde_json::from_str(&reply_text(&reply)).unwrap();
        assert_eq!(body, json!({"value": {"a": 5}, "type": "object"}));
    }

    /// AUD-EV-25: code declaring a `const` at its top level runs as a
    /// function, so the same code runs again (as a script its `const`
    /// stayed in the page, and the second run failed: "Identifier 'm' has
    /// already been declared").
    #[tokio::test]
    async fn top_level_declarations_run_as_a_function() {
        // Given a page answering wrapped code with 2, anything else with
        // the error a second declaration gives
        let mock = spawn_recording_mock().await;
        mock.respond_with("Runtime.evaluate", |params| {
            match params["expression"].as_str().unwrap_or_default().starts_with("(async () =>") {
                true => json!({"result": {"result": {"type": "number", "value": 2, "description": "2"}}}),
                false => json!({"result": {"result": {"type": "object"}, "exceptionDetails": {"text": "Uncaught",
                    "lineNumber": 0, "columnNumber": 0, "exception": {"type": "object", "subtype": "error",
                    "description": "SyntaxError: Identifier 'm' has already been declared"}}}}),
            }
        });
        let handler = mock_handler(mock.http_port);
        // When the same code runs twice
        for _ in 0..2 {
            let args = json!({"expression": "const m = 1; m + 1"});
            let reply = EvaluateJsTool::handle(call("evaluate_js", args), &handler)
                .await
                .unwrap();
            // Then each run answers its value
            let body: Value = serde_json::from_str(&reply_text(&reply)).unwrap();
            assert_eq!(body["value"], 2);
        }
        // And it ran as an async function returning its last expression
        let sent = mock.commands_named("Runtime.evaluate");
        let wrapped = crate::util::js::with_top_level_await("const m = 1; m + 1");
        assert!(
            sent.iter()
                .all(|c| c.params["expression"] == json!(wrapped))
        );
    }

    /// AUD-EV-24: with a timeout_ms past what one command waits, the
    /// command does not await the promise: it is awaited after, called on
    /// to hand itself back, and the reply is its value (a rejection fails
    /// with its reason).
    #[tokio::test]
    async fn a_long_timeout_awaits_the_promise_after_the_command() {
        // Given a page where the code returns a promise that settles to 7
        let mock = spawn_recording_mock().await;
        mock.respond_with("Runtime.evaluate", |_| {
            json!({"result": {"result": {"type": "object", "subtype": "promise", "className": "Promise", "objectId": "p1"}}})
        });
        mock.respond_with(
            "Runtime.callFunctionOn",
            |_| json!({"result": {"result": {"type": "number", "value": 7, "description": "7"}}}),
        );
        let handler = mock_handler(mock.http_port);
        let evaluate = || {
            let args = json!({"expression": "slow()", "timeout_ms": 20_000});
            EvaluateJsTool::handle(call("evaluate_js", args), &handler)
        };
        // When evaluate_js runs it with 20 s to wait
        let reply = evaluate().await.unwrap();
        // Then the reply is the settled value
        let body: Value = serde_json::from_str(&reply_text(&reply)).unwrap();
        assert_eq!(body["value"], 7);
        // And the command did not await it: the promise was awaited after
        let evaluated = &mock.commands_named("Runtime.evaluate")[0].params;
        assert_eq!(evaluated["awaitPromise"], false);
        let awaited = &mock.commands_named("Runtime.callFunctionOn")[0].params;
        assert_eq!(awaited["objectId"], "p1");
        assert_eq!(awaited["functionDeclaration"], ITSELF);
        assert_eq!(awaited["awaitPromise"], true);
        // Given a promise that rejects instead
        mock.respond_with("Runtime.callFunctionOn", |_| {
            json!({"result": {"result": {"type": "object"}, "exceptionDetails": {"text": "Uncaught (in promise)",
                "lineNumber": 0, "columnNumber": 0, "exception": {"type": "object", "subtype": "error", "description": "Error: no"}}}})
        });
        // When evaluate_js runs it, then it fails with the reason
        let error = evaluate().await.unwrap_err().to_string();
        assert!(error.contains("Error: no"), "{error}");
    }

    /// AUD-EV-24: a timeout_ms shorter than one command's wait bounds the
    /// command, and the error says how long it waited and how to wait
    /// longer; one outside its bounds is refused before anything is sent.
    #[tokio::test]
    async fn a_short_timeout_bounds_the_command() {
        // Given a page that answers the code after 1 s
        use cdp_browser_lite::test_support::mock_devtools::{MockDevTools, MockWsBehavior};
        let start = || MockDevTools::start(MockWsBehavior::StayOpen);
        let mock = crate::handler::cdp_domains::tests::on_own_runtime(start);
        mock.respond_with("Runtime.evaluate", |params| {
            if params["expression"] == "slow()" {
                std::thread::sleep(Duration::from_secs(1));
            }
            json!({"result": {"result": {"type": "number", "value": 1}}})
        });
        let handler = mock_handler(mock.http_port);
        let evaluate = |timeout_ms: u64| {
            let args = json!({"expression": "slow()", "timeout_ms": timeout_ms});
            EvaluateJsTool::handle(call("evaluate_js", args), &handler)
        };
        // When evaluate_js waits 100 ms for it
        let error = evaluate(100).await.unwrap_err().to_string();
        // Then it fails saying how long it waited and how to wait longer
        assert!(error.starts_with("no result after 100 ms: "), "{error}");
        assert!(error.contains("timeout_ms (up to 30000)"), "{error}");
        // And a timeout_ms outside its bounds is refused, nothing sent
        let sent = mock.commands_named("Runtime.evaluate").len();
        let error = evaluate(30_001).await.unwrap_err().to_string();
        assert!(error.contains("between 1 and 30000, got 30001"), "{error}");
        assert_eq!(mock.commands_named("Runtime.evaluate").len(), sent);
    }

    /// AUD-EV-26: code that navigates the page while it awaits fails
    /// saying so (Chrome's "Inspected target navigated or closed"), not as
    /// a script stopped, however long it ran.
    #[tokio::test]
    async fn a_page_navigated_meanwhile_is_said() {
        // Given a page that navigates while the code awaits
        let mock = spawn_recording_mock().await;
        mock.respond_with("Runtime.evaluate", |_| {
            json!({"error": {"code": -32000, "message": "Inspected target navigated or closed"}})
        });
        let handler = mock_handler(mock.http_port);
        // When evaluate_js runs it
        let args = json!({"expression": "location.reload(); await sleep(2000); 1"});
        let error = EvaluateJsTool::handle(call("evaluate_js", args), &handler)
            .await
            .unwrap_err();
        // Then the error says the page navigated
        assert_eq!(error.to_string(), evaluation::NAVIGATED);
        // And so it does after the time a stopped script takes
        let navigated = cdp_browser_lite::CdpError::ProtocolError {
            code: -32000,
            message: "Inspected target navigated or closed".into(),
        };
        let late = Duration::from_secs(9);
        assert_eq!(evaluation_failure(&navigated, late), evaluation::NAVIGATED);
    }

    /// AUD-EV-06: Chrome stops a script that runs too long (an endless loop
    /// left the tab dead), and the error says what happened.
    #[tokio::test]
    async fn long_running_scripts_are_stopped() {
        // Given a page where the expression never ends
        let mock = spawn_recording_mock().await;
        mock.respond_with(
            "Runtime.evaluate",
            |_| json!({"error": {"code": -32000, "message": "Execution was terminated"}}),
        );
        let handler = mock_handler(mock.http_port);
        // When evaluate_js runs it
        let args = json!({"expression": "while (true) {}"});
        let error = EvaluateJsTool::handle(call("evaluate_js", args), &handler)
            .await
            .unwrap_err()
            .to_string();
        // Then Chrome was told to stop it before the command timeout
        let sent = &mock.commands_named("Runtime.evaluate")[0].params;
        let timeout = crate::handler::evaluation::EVAL_TIMEOUT_MS;
        assert_eq!(sent["timeout"], timeout);
        assert!(timeout < 10_000);
        // And the error says it was stopped and the page still works
        assert!(error.contains("ran for more than 8 s"), "{error}");
        assert!(error.contains("the page keeps working"), "{error}");
    }

    /// AUD-EV-06: with `awaitPromise`, Chrome reports a stopped script as
    /// a bare "Internal error" once the time limit passed.
    #[test]
    fn stopped_awaited_script_is_explained() {
        let internal = cdp_browser_lite::CdpError::ProtocolError {
            code: -32603,
            message: "Internal error".into(),
        };
        let late = std::time::Duration::from_millis(crate::handler::evaluation::EVAL_TIMEOUT_MS);
        assert_eq!(
            evaluation_failure(&internal, late),
            crate::handler::evaluation::STOPPED
        );
        let early = evaluation_failure(&internal, std::time::Duration::from_millis(5));
        assert!(early.contains("Internal error"), "{early}");
    }

    /// AUD-EV-02: an object that is not a plain one is named by its class.
    #[tokio::test]
    async fn class_instances_are_named() {
        let mock = spawn_recording_mock().await;
        mock.respond_with("Runtime.evaluate", |_| {
            json!({"result": {"result": {"type": "object", "className": "Navigator", "description": "Navigator", "objectId": "o1"}}})
        });
        mock.respond_with("Runtime.callFunctionOn", |_| {
            read_reply(&json!({"json": "{}", "class": "Navigator"}))
        });
        let handler = mock_handler(mock.http_port);
        let reply = EvaluateJsTool::handle(
            call("evaluate_js", json!({"expression": "navigator"})),
            &handler,
        )
        .await
        .unwrap();
        let body: Value = serde_json::from_str(&reply_text(&reply)).unwrap();
        assert_eq!(
            body,
            json!({"value": {}, "type": "object", "description": "Navigator"})
        );
    }

    /// AUD-EV-12: the by-value read measures the object in the page; one
    /// over the limit is described, never sent whole.
    #[tokio::test]
    async fn large_objects_are_measured_in_the_page() {
        let mock = spawn_recording_mock().await;
        mock.respond_with("Runtime.evaluate", |_| {
            json!({"result": {"result": {"type": "object", "className": "Object", "description": "Object", "objectId": "o1"}}})
        });
        mock.respond_with("Runtime.callFunctionOn", |_| {
            read_reply(&json!({"chars": 25_000_000}))
        });
        let handler = mock_handler(mock.http_port);
        let args = json!({"expression": "big"});
        let reply = EvaluateJsTool::handle(call("evaluate_js", args), &handler)
            .await
            .unwrap();
        let body: Value = serde_json::from_str(&reply_text(&reply)).unwrap();
        assert_eq!(body["value"], Value::Null);
        assert_eq!(body["truncated"], true);
        assert!(
            body["description"].as_str().unwrap().contains("25000000"),
            "{body}"
        );
        let read = &mock.commands_named("Runtime.callFunctionOn")[0].params;
        assert!(
            read["functionDeclaration"]
                .as_str()
                .unwrap()
                .contains("JSON.stringify")
        );
        assert_eq!(
            read["arguments"][0]["value"],
            crate::handler::evaluation::EVAL_MAX_CHARS
        );
    }

    /// EVL-03 / EVL-04: a node is described without a by-value read; a
    /// thrown error fails with what was thrown and still releases.
    #[tokio::test]
    async fn nodes_are_described_and_exceptions_fail() {
        // Given a page answering a DOM node
        let mock = spawn_recording_mock().await;
        let objects: Value = serde_json::from_str(include_str!(
            "../../../../tests/fixtures/cdp/runtime-evaluate-remote-objects.json"
        ))
        .unwrap();
        let node = objects["node"].clone();
        mock.respond_with(
            "Runtime.evaluate",
            move |_| json!({"result": {"result": node.clone()}}),
        );
        let handler = mock_handler(mock.http_port);
        // When evaluate_js returns it
        let args = json!({"expression": "document.getElementById('t')"});
        let reply = EvaluateJsTool::handle(call("evaluate_js", args), &handler)
            .await
            .unwrap();
        // Then it is described and not read by value
        let body: Value = serde_json::from_str(&reply_text(&reply)).unwrap();
        assert_eq!(body["description"], "div#t.a.b");
        assert!(mock.commands_named("Runtime.callFunctionOn").is_empty());
        // And a thrown error is a tool error
        let thrown: Value = serde_json::from_str(include_str!(
            "../../../../tests/fixtures/cdp/runtime-evaluate-exception.json"
        ))
        .unwrap();
        let reply = json!({"result": thrown["result"].clone()});
        mock.respond_with("Runtime.evaluate", move |_| reply.clone());
        let args = json!({"expression": "x_not_defined"});
        let error = EvaluateJsTool::handle(call("evaluate_js", args), &handler)
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "ReferenceError: x_not_defined is not defined"
        );
        let released = received(mock, "Runtime.releaseObjectGroup", 2).await;
        assert_eq!(released.len(), 2);
    }
}
