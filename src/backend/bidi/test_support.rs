//! Test helpers: a Firefox handler attached to the lifecycle crate's mocks,
//! so tool tests assert the exact BiDi and RDP traffic without a browser.

use crate::backend::BrowserKind;
use crate::handler::McpHandler;
use bidi_browser_lite::test_support::MockFirefox;
use rust_mcp_sdk::schema::{CallToolRequestParams, CallToolResult};
use serde_json::{Value, json};

/// How long a test waits for traffic that follows a call asynchronously.
pub(crate) const WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// A handler whose default instance is Firefox, attached to `mock` (BiDi,
/// plus RDP when the mock has it).
pub(crate) fn handler(mock: &MockFirefox) -> McpHandler {
    let mut handler = crate::handler::test_handler();
    handler.default_browser = BrowserKind::Firefox;
    handler.firefox_spec.firefox.firefox_port = Some(mock.bidi_port());
    handler.firefox_spec.firefox.firefox_rdp_port = mock.rdp_port();
    handler.firefox_spec.firefox.firefox_path = Some("/nonexistent/firefox".into());
    handler
}

/// [`handler`], its session started and what that sent forgotten: for a
/// test that counts or answers the commands of one tool (a session has an
/// intercept of its own, `login_prompt.rs`).
pub(crate) async fn started(mock: &MockFirefox) -> McpHandler {
    let handler = handler(mock);
    let session = handler.firefox(None).await.unwrap();
    session.browser().await.unwrap();
    mock.bidi().clear_commands();
    handler
}

/// `browserId` of the one tab the RDP mock lists by default.
pub(crate) const FIRST_BROWSER_ID: u64 = 2;

/// A mock Firefox with its debugger port, whose first BiDi context (`ctx-0`)
/// is the tab RDP lists (Firefox's Remote Agent lookup maps it), so the
/// session attaches its debugger as on a real Firefox.
pub(crate) async fn firefox_with_debugger() -> MockFirefox {
    let mock = MockFirefox::start(true).await.unwrap();
    if let Some(rdp) = mock.rdp() {
        rdp.map_context("ctx-0", FIRST_BROWSER_ID);
    }
    mock
}

/// A tool call named `name` with `arguments`.
pub(crate) fn call(name: &str, arguments: Value) -> CallToolRequestParams {
    serde_json::from_value(json!({"name": name, "arguments": arguments})).unwrap()
}

/// The text of the first content block.
pub(crate) fn text(result: &CallToolResult) -> String {
    result.content[0].as_text_content().unwrap().text.clone()
}

/// The JSON object a reply carries after its first line (or the whole
/// text when it is JSON).
pub(crate) fn json_of(result: &CallToolResult) -> Value {
    let text = text(result);
    let start = text.find('{').unwrap_or(0);
    serde_json::from_str(&text[start..]).unwrap()
}

/// A full `script.evaluate` success message for `MockBidi::respond_with`
/// (a responder reply with a `type` is sent as the whole message).
pub(crate) fn evaluate_success(remote: Value) -> Value {
    json!({"type": "success", "result": {"type": "success", "result": remote, "realm": "r1"}})
}

/// The `script.callFunction` success message of `evaluation::READ` when
/// the page gave `answer` (one string).
pub(crate) fn read_answer(answer: &Value) -> Value {
    evaluate_success(json!({"type": "string", "value": answer.to_string()}))
}

/// `value` as a BiDi remote value, so a mock can answer a `util::js`
/// snippet with the plain JSON the page would return.
pub(crate) fn remote(value: &Value) -> Value {
    match value {
        Value::Null => json!({"type": "null"}),
        Value::Bool(b) => json!({"type": "boolean", "value": b}),
        Value::Number(n) => json!({"type": "number", "value": n}),
        Value::String(s) => json!({"type": "string", "value": s}),
        Value::Array(items) => {
            json!({"type": "array", "value": items.iter().map(remote).collect::<Vec<_>>()})
        }
        Value::Object(map) => {
            let entries: Vec<Value> = map.iter().map(|(k, v)| json!([k, remote(v)])).collect();
            json!({"type": "object", "value": entries})
        }
    }
}

/// What Firefox tells of the document of `request` (its id and its URL),
/// asked for by `navigation` and answered with `status`: the request, its
/// response and the commit.
pub(crate) fn document_of(
    navigation: &str,
    (id, url): (&str, &str),
    status: i64,
) -> Vec<(&'static str, Value)> {
    let request = json!({"request": id, "url": url, "method": "GET", "headers": []});
    let of_request = |response: Value| json!({"context": "ctx-0", "navigation": navigation, "request": request, "response": response});
    let response = json!({"status": status, "statusText": "", "headers": []});
    let committed =
        json!({"context": "ctx-0", "navigation": navigation, "url": url, "timestamp": 1});
    vec![
        ("network.beforeRequestSent", of_request(Value::Null)),
        ("network.responseCompleted", of_request(response)),
        ("browsingContext.navigationCommitted", committed),
    ]
}

/// What Firefox tells as the page at `url` loads.
pub(crate) fn load_of(url: &str) -> (&'static str, Value) {
    let params = json!({"context": "ctx-0", "navigation": "n1", "url": url, "timestamp": 1});
    ("browsingContext.load", params)
}

/// Tells `events` once `mock` gets `command`, before the tool that sent it
/// goes on: it reads the reply after them.
pub(crate) async fn tell_during(mock: &MockFirefox, command: &str, events: Vec<(&str, Value)>) {
    let bidi = mock.bidi();
    bidi.wait_for_command(command, WAIT).await.unwrap();
    for (event, params) in events {
        bidi.emit(event, params);
    }
}

/// Has the parent process of `mock` answer the next evaluation of `session`
/// there with `value`: the mock alone answers each as a lookup of a tab,
/// numbered as the requests it got.
pub(crate) async fn parent_answers(
    mock: &MockFirefox,
    session: &super::session::FirefoxSession,
    value: &Value,
) {
    let (id, tab) = session.tab(None).await.unwrap();
    super::debugger::watch_session_tab(session, &id, &tab).await;
    let client = session.browser().await.unwrap().rdp_client().await.unwrap();
    let process = super::parent::process(&client).await.unwrap();
    let rdp = mock.rdp().unwrap();
    let asked = rdp.requests().len();
    for number in asked..asked + 50 {
        let answer = json!({"from": process["consoleActor"], "type": "evaluationResult", "resultID": format!("lookup-{number}"), "result": value});
        rdp.emit_before_reply("evaluateJSAsync", answer);
    }
}

/// Stops the handler's default Firefox session (one BiDi session per mock).
pub(crate) async fn stop(handler: &McpHandler) {
    handler.firefox(None).await.unwrap().stop().await.unwrap();
}
