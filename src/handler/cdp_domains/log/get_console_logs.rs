use crate::handler::McpHandler;
use rust_mcp_sdk::{
    macros,
    schema::{CallToolError, CallToolRequestParams, CallToolResult},
};

#[macros::mcp_tool(
    name = "get_console_logs",
    description = "Lists the tab's console messages and uncaught exceptions, oldest first, one line each ([level] text @ url:line). Cleared when the tab moves to another site. For problems the browser diagnosed (blocked cookies, CORS, CSP) use get_issues."
)]
#[derive(Debug, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema)]
pub struct GetConsoleLogsTool {
    /// Default: 'default'.
    pub instance_id: Option<String>,
    /// Default: the active tab.
    pub tab_id: Option<String>,
    /// Remove the returned messages. Default: false.
    #[serde(default)]
    pub clear: Option<bool>,

    /// 'error', 'warning', 'info', 'log', 'debug'... Default: every level.
    #[serde(default)]
    pub level_filter: Option<String>,

    /// Most recent messages to return, 1 to 1000. Default: 200.
    #[serde(default)]
    pub limit: Option<u32>,

    /// Every field (source, timestamp...) as JSON. Default: false.
    #[serde(default)]
    pub include_details: Option<bool>,
}

/// Messages returned when the agent gives no `limit`.
const DEFAULT_LIMIT: usize = 200;

impl GetConsoleLogsTool {
    /// The tool's output for a tab's console buffer (shared by every
    /// browser); `note` (e.g. lost events) joins the reply's notes.
    pub(crate) async fn report(
        &self,
        log_state: &std::sync::Arc<tokio::sync::Mutex<super::LogState>>,
        note: Option<String>,
    ) -> CallToolResult {
        let limit = self.limit.map_or(DEFAULT_LIMIT, |l| {
            usize::try_from(l)
                .unwrap_or(usize::MAX)
                .clamp(1, crate::handler::MAX_CONSOLE_MESSAGES)
        });
        let level = self.level_filter.as_deref().map(super::canonical_level);
        super::causes_read(log_state, super::CAUSES_WAIT).await;
        let mut st = log_state.lock().await;
        let matching: Vec<usize> = (0..st.messages.len())
            .filter(|&i| {
                level
                    .as_deref()
                    .is_none_or(|l| super::canonical_level(&st.messages[i].level) == l)
            })
            .collect();
        let total = matching.len();
        let returned = &matching[total.saturating_sub(limit)..];
        let messages: Vec<super::ConsoleMessage> =
            returned.iter().map(|&i| st.messages[i].clone()).collect();
        let clear = self.clear.unwrap_or(false);
        if clear {
            st.clear_returned(returned);
        }
        let left_out = st.tell_left_out(level.as_deref(), clear);
        let cleared = st.take_cleared_note();
        let notes: Vec<String> = [left_out, cleared, note].into_iter().flatten().collect();
        drop(st);
        if !self.include_details.unwrap_or(false) {
            let text = summary(&messages, total, &notes);
            return CallToolResult::text_content(vec![text.into()]);
        }
        let mut reply = serde_json::json!({
            "messages": messages,
            "total": total,
            "truncated": total > messages.len(),
        });
        if !notes.is_empty() {
            reply["notes"] = serde_json::json!(notes);
        }
        CallToolResult::text_content(vec![
            serde_json::to_string_pretty(&reply)
                .unwrap_or_default()
                .into(),
        ])
    }

    pub async fn handle(
        params: CallToolRequestParams,
        handler: &McpHandler,
    ) -> Result<CallToolResult, CallToolError> {
        let args_value = serde_json::Value::Object(params.arguments.unwrap_or_default());
        let args: GetConsoleLogsTool = serde_json::from_value(args_value)
            .map_err(|e| CallToolError::from_message(e.to_string()))?;
        let session = handler.session(args.instance_id.clone()).await?;
        // Connected first: on an instance nothing has connected to yet (an
        // attached Chrome) the buffers are empty until the page's listeners
        // run, and the page's earlier messages are replayed on connection.
        let first = !session.is_connected().await;
        session.target(args.tab_id.clone()).await?;
        if first {
            session.settle_replayed_events().await;
        }
        let log_state = session.log_state(args.tab_id.clone())?;
        Ok(args.report(&log_state, None).await)
    }
}

/// Most lines of a message's stack (or other continuation lines) shown.
const STACK_LINES: usize = 5;

/// Most characters of one line of a message.
const LINE_MAX_CHARS: usize = 1000;

/// The default reply: a header, then one line per message (repeats in a
/// row folded), oldest first, then the notes.
fn summary(messages: &[super::ConsoleMessage], total: usize, notes: &[String]) -> String {
    let shown = messages.len();
    let header = if total > shown {
        format!("{shown} of {total} console message(s), oldest first (raise 'limit' for more):")
    } else {
        format!("{shown} console message(s), oldest first:")
    };
    let mut lines = vec![header];
    let mut rest = messages;
    while let Some(first) = rest.first() {
        let repeats = rest.iter().take_while(|m| same_message(m, first)).count();
        lines.push(message_lines(first, repeats));
        rest = &rest[repeats..];
    }
    lines.extend(notes.iter().map(|note| format!("Note: {note}")));
    lines.join("\n")
}

/// Whether `a` and `b` are the same message (a repeat).
fn same_message(a: &super::ConsoleMessage, b: &super::ConsoleMessage) -> bool {
    (&a.source, &a.level, &a.text, &a.url, a.line_number)
        == (&b.source, &b.level, &b.text, &b.url, b.line_number)
}

/// `[level] text @ url:line [xN]`, lines counted from 1, then the rest of
/// the text (a stack) indented, bounded.
fn message_lines(message: &super::ConsoleMessage, repeats: usize) -> String {
    let level = super::canonical_level(&message.level);
    let mut text = message.text.lines();
    let first = text.next().unwrap_or_default();
    // Uncaught: Chrome's exceptions, and Firefox's script errors (its
    // watcher labels them `javascript`; console.error is `console-api`).
    let thrown =
        message.source == "exception" || (message.source == "javascript" && level == "error");
    let uncaught = if thrown { uncaught_prefix(first) } else { "" };
    let at = match (&message.url, message.line_number) {
        (Some(url), Some(line)) => format!(" @ {url}:{}", line + 1),
        (Some(url), None) => format!(" @ {url}"),
        _ => String::new(),
    };
    let at = match message.target_type.as_deref() {
        Some(crate::handler::SERVICE_WORKER) => format!("{at} (service worker)"),
        _ => at,
    };
    let times = if repeats > 1 {
        format!(" [x{repeats}]")
    } else {
        String::new()
    };
    let first = cut(first, LINE_MAX_CHARS);
    let mut out = format!("[{level}] {uncaught}{first}{at}{times}");
    let more: Vec<&str> = text.collect();
    continuation(&mut out, &more);
    out
}

/// What an uncaught error's line begins with before its first line
/// `first`: `Uncaught `, unless it says so already (Firefox says
/// `uncaught exception: x` for a thrown value).
fn uncaught_prefix(first: &str) -> &'static str {
    match first.to_ascii_lowercase().starts_with("uncaught") {
        true => "",
        false => "Uncaught ",
    }
}

/// The first line of the uncaught error `message` as its line in the
/// reply begins it (`Uncaught ...`), at most `max` characters: an input
/// action's note quotes it (#210).
pub(crate) fn uncaught_headline(message: &super::ConsoleMessage, max: usize) -> String {
    let first = message.text.lines().next().unwrap_or_default();
    cut(&format!("{}{first}", uncaught_prefix(first)), max)
}

/// Appends a message's continuation `lines`, indented: its stack, then
/// each `Caused by:` line of an uncaught error's cause chain (always
/// shown) and the stack after it, at most [`STACK_LINES`] lines of each
/// stack.
fn continuation(out: &mut String, lines: &[&str]) {
    let mut rest = lines;
    loop {
        let is_cause = |line: &&str| line.trim_start().starts_with(super::CAUSED_BY);
        let (stack, next) = rest.split_at(rest.iter().position(is_cause).unwrap_or(rest.len()));
        for line in stack.iter().take(STACK_LINES) {
            out.push_str("\n    ");
            out.push_str(&cut(line.trim_start(), LINE_MAX_CHARS));
        }
        if stack.len() > STACK_LINES {
            let hidden = stack.len() - STACK_LINES;
            out.push_str(&format!(
                "\n    … {hidden} more line(s) (include_details: true shows them)"
            ));
        }
        let Some((cause, after)) = next.split_first() else {
            return;
        };
        out.push_str("\n    ");
        out.push_str(&cut(cause.trim_start(), LINE_MAX_CHARS));
        rest = after;
    }
}

/// `text` cut at `max` characters with an ellipsis.
fn cut(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ISSUE-80: Firefox's `uncaught exception: x` (a thrown string) is not
    /// prefixed `Uncaught` again.
    #[test]
    fn uncaught_is_not_repeated() {
        let thrown = super::super::ConsoleMessage {
            source: "exception".into(),
            level: "error".into(),
            text: "uncaught exception: str".into(),
            timestamp: 0.0,
            url: None,
            line_number: None,
            channel: Default::default(),
            document: None,
            uncaught: false,
            commit: 0,
            target_type: None,
        };
        assert_eq!(message_lines(&thrown, 1), "[error] uncaught exception: str");
    }

    /// #211 (Chrome): a message of the tab's service worker says so after
    /// its location; its details carry `target_type`, others nothing.
    #[test]
    fn service_worker_messages_say_so() {
        let logged = super::super::ConsoleMessage {
            source: "console-api".into(),
            level: "error".into(),
            text: "install failed".into(),
            url: Some("http://a/sw.js".into()),
            line_number: Some(2),
            target_type: Some(crate::handler::SERVICE_WORKER.into()),
            ..Default::default()
        };
        assert_eq!(
            message_lines(&logged, 1),
            "[error] install failed @ http://a/sw.js:3 (service worker)"
        );
        let details = serde_json::to_value(&logged).unwrap();
        assert_eq!(details["target_type"], "service_worker");
        let page = super::super::ConsoleMessage::default();
        assert!(
            serde_json::to_value(&page)
                .unwrap()
                .get("target_type")
                .is_none()
        );
    }

    #[test]
    fn every_cause_is_shown_with_its_stack_bounded() {
        let stack = |name: &str| {
            (1..=7)
                .map(|i| format!("\n    at {name}{i} (a.js:{i}:1)"))
                .collect::<String>()
        };
        let text = format!(
            "Error: outer{}\nCaused by: TypeError: inner{}\nCaused by: 'why'",
            stack("f"),
            stack("g")
        );
        let thrown = super::super::ConsoleMessage {
            source: "exception".into(),
            level: "error".into(),
            text,
            timestamp: 0.0,
            url: None,
            line_number: None,
            channel: Default::default(),
            document: None,
            uncaught: false,
            commit: 0,
            target_type: None,
        };
        let lines = message_lines(&thrown, 1);
        let shown: Vec<&str> = lines.lines().collect();
        assert_eq!(shown.len(), 1 + 5 + 1 + 1 + 5 + 1 + 1, "{lines}");
        assert_eq!(shown[0], "[error] Uncaught Error: outer");
        assert_eq!(shown[7], "    Caused by: TypeError: inner");
        assert_eq!(shown[8], "    at g1 (a.js:1:1)");
        assert_eq!(
            shown[6],
            "    … 2 more line(s) (include_details: true shows them)"
        );
        assert_eq!(shown[14], "    Caused by: 'why'");
    }

    /// AUD-OB-30: get_console_logs and get_network_logs connect first, so
    /// on an instance nothing has connected to yet (an attached Chrome)
    /// they read the page's buffers, not an empty session state.
    #[tokio::test]
    async fn observation_tools_connect_first() {
        use crate::handler::cdp_domains::network::get_network_logs::GetNetworkLogsTool;
        use crate::handler::cdp_domains::tests::{call, mock_handler, spawn_recording_mock};
        for name in ["get_console_logs", "get_network_logs"] {
            let mock = spawn_recording_mock().await;
            let handler = mock_handler(mock.http_port);
            let params = call(name, serde_json::json!({}));
            let reply = match name {
                "get_console_logs" => GetConsoleLogsTool::handle(params, &handler).await,
                _ => GetNetworkLogsTool::handle(params, &handler).await,
            };
            assert!(reply.is_ok(), "{name}: {:?}", reply.err());
            assert!(
                !mock.commands_named("Runtime.enable").is_empty(),
                "{name} read the buffers without connecting"
            );
            // And the mock's blank page sent no request to miss (#304)
            let text = crate::handler::cdp_domains::tests::reply_text(&reply.unwrap());
            assert!(!text.contains("not captured"), "{name}: {text}");
        }
    }
    use crate::handler::cdp_domains::log::{ConsoleMessage, LogState};
    use serde_json::{Value, json};
    use std::sync::Arc;
    use tokio::sync::Mutex;

    /// A buffer of `n` messages `m0..`, every third one an error.
    fn buffer(n: usize) -> Arc<Mutex<LogState>> {
        let mut state = LogState::default();
        for i in 0..n {
            state.push_message(ConsoleMessage {
                source: "console-api".into(),
                level: if i % 3 == 0 { "error" } else { "log" }.into(),
                text: format!("m{i}"),
                timestamp: 0.0,
                url: None,
                line_number: None,
                channel: Default::default(),
                document: None,
                uncaught: false,
                commit: 0,
                target_type: None,
            });
        }
        Arc::new(Mutex::new(state))
    }

    async fn read(state: &Arc<Mutex<LogState>>, mut args: Value) -> Value {
        args["include_details"] = json!(true);
        let tool: GetConsoleLogsTool = serde_json::from_value(args).unwrap();
        let reply = tool.report(state, None).await;
        serde_json::from_str(&reply.content[0].as_text_content().unwrap().text).unwrap()
    }

    fn texts(reply: &Value) -> Vec<&str> {
        reply["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["text"].as_str().unwrap())
            .collect()
    }

    fn message(
        source: &str,
        level: &str,
        text: &str,
        at: Option<(&str, Option<i64>)>,
    ) -> ConsoleMessage {
        ConsoleMessage {
            source: source.into(),
            level: level.into(),
            text: text.into(),
            timestamp: 0.0,
            url: at.map(|(url, _)| url.to_string()),
            line_number: at.and_then(|(_, line)| line),
            channel: Default::default(),
            document: None,
            uncaught: false,
            commit: 0,
            target_type: None,
        }
    }

    /// #468: a full console says in its reply, text or details, how many
    /// messages it left out, of the level asked for, before a browser's own note.
    #[tokio::test]
    async fn a_full_console_says_so_in_the_reply() {
        // Given a console that left 3 messages out, which are no errors
        let state = buffer(crate::handler::MAX_CONSOLE_MESSAGES + 3);
        let note = "3 older message(s) were left out: the log keeps 1000, the newest 500 errors among them";
        // When it is read, Then its notes say so
        let tool: GetConsoleLogsTool = serde_json::from_value(json!({})).unwrap();
        let reply = tool.report(&state, Some("another".into())).await;
        let text = &reply.content[0].as_text_content().unwrap().text;
        assert!(
            text.ends_with(&format!("\nNote: {note}\nNote: another")),
            "{text}"
        );
        assert_eq!(
            read(&state, json!({"limit": 1})).await["notes"],
            json!([note])
        );
        // And not those of a level that has them all
        let errors = read(&state, json!({"level_filter": "error"})).await;
        assert!(errors.get("notes").is_none(), "{errors}");
        // And a `clear` is the last that tells it
        let cleared = read(&state, json!({"clear": true, "level_filter": "log"})).await;
        assert_eq!(cleared["notes"], json!([note]));
        assert!(read(&state, json!({})).await.get("notes").is_none());
    }

    /// ISSUE-19: by default one line per message, `[level] text @
    /// url:line` (lines from 1), repeats folded, uncaught errors marked with
    /// their stack indented, and a header that says when older ones were
    /// left out.
    #[tokio::test]
    async fn default_reply_is_one_line_per_message() {
        // Given a log, a warning, a 404 twice and an uncaught error
        let mut state = LogState::default();
        let app = Some(("http://a/app.js", Some(2)));
        state.push_message(message("console-api", "log", "hello {n: 1}", app));
        state.push_message(message("console-api", "warning", "careful", None));
        for _ in 0..2 {
            let missing = Some(("http://a/x", None));
            state.push_message(message(
                "network",
                "error",
                "Failed to load resource: 404",
                missing,
            ));
        }
        let stack = "Error: boom\n    at f (http://a/app.js:3:5)\n    at g (http://a/app.js:9:1)";
        state.push_message(message("exception", "error", stack, app));
        let state = Arc::new(Mutex::new(state));
        let text = |args: Value| {
            let state = state.clone();
            async move {
                let tool: GetConsoleLogsTool = serde_json::from_value(args).unwrap();
                let reply = tool.report(&state, None).await;
                reply.content[0].as_text_content().unwrap().text.clone()
            }
        };
        // When read without options
        let all = text(json!({})).await;
        // Then each message is one line (the stack under its error)
        assert_eq!(
            all,
            "5 console message(s), oldest first:\n\
             [log] hello {n: 1} @ http://a/app.js:3\n\
             [warning] careful\n\
             [error] Failed to load resource: 404 @ http://a/x [x2]\n\
             [error] Uncaught Error: boom @ http://a/app.js:3\n\
             \x20   at f (http://a/app.js:3:5)\n\
             \x20   at g (http://a/app.js:9:1)"
        );
        // And a limit says how many were left out
        let last = text(json!({"limit": 1})).await;
        assert!(
            last.starts_with("1 of 5 console message(s), oldest first (raise 'limit' for more):\n[error] Uncaught"),
            "{last}"
        );
    }

    /// ISSUE-19: Firefox's script errors (labelled `javascript` by its
    /// watcher) are marked uncaught like Chrome's exceptions; its other
    /// messages are not.
    #[test]
    fn firefox_script_errors_are_uncaught() {
        let error = message(
            "javascript",
            "error",
            "ReferenceError: x is not defined",
            None,
        );
        assert_eq!(
            message_lines(&error, 1),
            "[error] Uncaught ReferenceError: x is not defined"
        );
        let warning = message("javascript", "warning", "unreachable code", None);
        assert_eq!(message_lines(&warning, 1), "[warning] unreachable code");
    }

    /// CON-05: `limit` returns the most recent matches, oldest first, and
    /// says when it cut.
    #[tokio::test]
    async fn limit_returns_the_latest_and_reports_truncation() {
        // Given 300 messages
        let state = buffer(300);
        // When read without and with a limit
        let default = read(&state, json!({})).await;
        let three = read(&state, json!({"limit": 3})).await;
        // Then 200 by default, the last ones, with the total
        assert_eq!(default["messages"].as_array().unwrap().len(), 200);
        assert_eq!(texts(&default)[0], "m100");
        assert_eq!(
            (default["total"].as_u64(), default["truncated"].as_bool()),
            (Some(300), Some(true))
        );
        assert_eq!(texts(&three), ["m297", "m298", "m299"]);
        // And nothing is cut when everything fits
        let all = read(&state, json!({"limit": 1000})).await;
        assert_eq!(all["truncated"], false);
    }

    /// AUD-OB-02: `warn` and `warning` name the same level, so one filter
    /// works on both browsers (Firefox's console API calls it `warn`).
    #[tokio::test]
    async fn warn_and_warning_filter_the_same_messages() {
        let mut state = LogState::default();
        for (level, text) in [("warning", "w"), ("log", "l")] {
            state.push_message(ConsoleMessage {
                source: "console-api".into(),
                level: level.into(),
                text: text.into(),
                timestamp: 0.0,
                url: None,
                line_number: None,
                channel: Default::default(),
                document: None,
                uncaught: false,
                commit: 0,
                target_type: None,
            });
        }
        let state = Arc::new(Mutex::new(state));
        for filter in ["warning", "warn", "WARN"] {
            let reply = read(&state, json!({"level_filter": filter})).await;
            assert_eq!(texts(&reply), ["w"], "{filter}");
        }
    }

    /// CON-06 (F-24): `clear` removes only the returned messages.
    #[tokio::test]
    async fn clear_removes_only_the_returned_messages() {
        // Given 7 messages, errors at m0, m3, m6
        let state = buffer(7);
        // When the last two errors are read with clear
        let read_errors = read(
            &state,
            json!({"level_filter": "error", "limit": 2, "clear": true}),
        )
        .await;
        assert_eq!(texts(&read_errors), ["m3", "m6"]);
        // Then the rest stays, in order
        let rest = read(&state, json!({})).await;
        assert_eq!(texts(&rest), ["m0", "m1", "m2", "m4", "m5"]);
    }
}
