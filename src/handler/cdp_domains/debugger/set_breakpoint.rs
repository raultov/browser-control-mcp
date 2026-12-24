use super::frames::{ChromeBreakpoint, frame_script_id, split_script_id};
use crate::handler::cdp_domains::cdp_target::CdpTarget;
use crate::handler::debugging::BreakpointSet;
use crate::handler::{DebuggerState, McpHandler, ScriptInfo};
use rust_mcp_sdk::{
    macros,
    schema::{CallToolError, CallToolRequestParams, CallToolResult},
};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::Mutex;

#[macros::mcp_tool(
    name = "set_breakpoint",
    description = "Sets a breakpoint at a 0-based line of a script, by url (on Chrome also by script id or hash from search_scripts). A url without a scheme ('app.js') names the loaded script ending with it (several: fails naming them; none: Chrome binds to each such script that loads, Firefox fails). 'condition' pauses only when it is truthy; 'log' makes a logpoint that writes to the console (get_console_logs, 'logpoint <url>:<line>:') instead of pausing. Returns {breakpoint_id, url, line_number, column_number, resolved}; resolved is false until a matching script loads. A line without code fails. The page's own debugger statements pause only while the tab has a breakpoint. Firefox: by url only.",
    destructive_hint = false
)]
#[derive(Debug, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema)]
pub struct SetBreakpointTool {
    /// Default: 'default'.
    pub instance_id: Option<String>,
    /// Default: the active tab.
    pub tab_id: Option<String>,
    /// Script hash from search_scripts (Chrome).
    pub script_hash: Option<String>,
    /// Script id from search_scripts (Chrome).
    pub script_id: Option<String>,
    /// Script URL.
    pub url: Option<String>,
    /// 0-based line.
    pub line_number: u32,
    /// 0-based column. Default: the first breakable one of the line.
    pub column_number: Option<u32>,
    /// Pause only when this JavaScript expression is truthy (evaluated in the paused frame).
    pub condition: Option<String>,
    /// Log this expression's value to the console each time the line runs, without pausing (a logpoint; with condition, only when it holds).
    pub log: Option<String>,
}

impl SetBreakpointTool {
    pub async fn handle(
        params: CallToolRequestParams,
        handler: &McpHandler,
    ) -> Result<CallToolResult, CallToolError> {
        let mut args: SetBreakpointTool = crate::handler::parse_args(params)?;
        let session = handler.session(args.instance_id.clone()).await?;
        if args.script_id.is_none() && args.url.is_none() && args.script_hash.is_none() {
            return Err(CallToolError::from_message(
                "Either script_id, url or script_hash must be provided",
            ));
        }
        let target = session.target(args.tab_id.clone()).await?;
        let state = session.debugger_state(args.tab_id.clone())?;
        let url_regex = args.resolve_url(&*state.lock().await)?;
        let placed = args.place(&target, &state, url_regex.as_deref()).await?;
        let reply = placed.reply;
        let no_code = args.no_code_there(&reply, &*state.lock().await);
        if let Some(why) = no_code {
            remove_everywhere(&target, &state, &placed.breakpoint).await;
            return Err(CallToolError::from_message(why));
        }
        let set = {
            let mut state = state.lock().await;
            let mut set = args.resolution(&reply, &state);
            let mut breakpoint = placed.breakpoint;
            (breakpoint.url, breakpoint.on_line) = (args.url.clone(), set.resolved);
            set.id = state.breakpoints.add(breakpoint);
            set
        };
        super::sync_pauses(&target, &state).await;
        Ok(set.reply())
    }

    /// Sets the breakpoint in Chrome (`url_regex`: see
    /// [`Self::resolve_url`]). Chrome reads no column as 0 and binds nothing
    /// before a script's start, so on the line an inline script starts on,
    /// after its `<script>` tag, it goes to that start (#381): at once in
    /// the script an id names, else when Chrome did not bind it on that line
    /// in another one (a script that ends there).
    async fn place(
        &self,
        target: &CdpTarget,
        state: &Arc<Mutex<DebuggerState>>,
        url_regex: Option<&str>,
    ) -> Result<Placed, CallToolError> {
        let (method, mut params) = self.command(url_regex).ok_or_else(|| {
            CallToolError::from_message("Either script_id, url or script_hash must be provided")
        })?;
        let start = self.start_on_line(&*state.lock().await);
        if let Some(id) = &self.script_id {
            if let Some(column) = start {
                params["location"]["columnNumber"] = json!(column);
            }
            return place_in_script(target, state, id, params).await;
        }
        let placed = place_everywhere(target, state, method, params.clone()).await?;
        let line = self
            .bound_at(&placed.reply)
            .and_then(|at| number(at, "lineNumber"));
        let Some(column) = start.filter(|_| line != Some(self.line_number)) else {
            return Ok(placed);
        };
        remove_everywhere(target, state, &placed.breakpoint).await;
        params["columnNumber"] = json!(column);
        place_everywhere(target, state, method, params).await
    }

    /// The column where the first script named starts on the requested line,
    /// when that is past the column asked for (0 without one).
    fn start_on_line(&self, state: &DebuggerState) -> Option<u32> {
        let from = self.column_number.unwrap_or(0);
        let on_line = |script: &&ScriptInfo| {
            u32::try_from(script.start_line).is_ok_and(|line| line == self.line_number)
        };
        self.scripts_named(state)
            .filter(on_line)
            .filter_map(|script| u32::try_from(script.start_column).ok())
            .filter(|column| *column > from)
            .min()
    }

    /// The loaded scripts the arguments name: by id, by URL, or by hash.
    fn scripts_named<'a>(
        &'a self,
        state: &'a DebuggerState,
    ) -> impl Iterator<Item = &'a ScriptInfo> {
        let named = move |(id, script): &(&String, &ScriptInfo)| match (&self.script_id, &self.url)
        {
            (Some(named), _) => *id == named,
            (None, Some(url)) => &script.url == url,
            (None, None) => self.script_hash.as_ref() == Some(&script.hash),
        };
        state.scripts.iter().filter(named).map(|(_, script)| script)
    }

    /// Why the breakpoint Chrome set (`reply`) is refused: the line has no
    /// code. Chrome binds it to the next one that has (#372: only the
    /// changed number in the reply told), or to none past the last.
    fn no_code_there(&self, reply: &Value, state: &DebuggerState) -> Option<String> {
        if let Some(last) = self.past_loaded_end(reply, state) {
            return Some(format!(
                "There is no code at or after line {} in the loaded script with this URL (its last line is {last}): nothing was set. Pick a line with code ('search_scripts' finds it).",
                self.line_number
            ));
        }
        let next = self.bound_at(reply)?;
        let line = number(next, "lineNumber").filter(|line| *line != self.line_number)?;
        let script = self.script().unwrap_or("the script");
        let why =
            crate::handler::debugging::no_position(script, self.line_number, self.column_number);
        let column = number(next, "columnNumber").unwrap_or_default();
        // Past the last one of its script, Chrome goes back to it.
        let which = match line > self.line_number {
            true => "next",
            false => "previous",
        };
        Some(format!(
            "{why}: nothing was set. The {which} one is at line_number {line}, column_number {column}."
        ))
    }

    /// Where `reply` says that Chrome bound the breakpoint (`locations` for
    /// one by URL, `actualLocation` by script id): on the requested line, in
    /// the scripts it bound in, else the first place.
    fn bound_at<'a>(&self, reply: &'a Value) -> Option<&'a Value> {
        let bound = reply["locations"].as_array().into_iter().flatten();
        let bound = bound.chain(reply.get("actualLocation"));
        let asked = |at: &&Value| number(at, "lineNumber") == Some(self.line_number);
        bound.clone().find(asked).or_else(|| bound.clone().next())
    }

    /// What names the script: its URL, else its id or its hash.
    fn script(&self) -> Option<&str> {
        let named = self.url.as_deref().or(self.script_id.as_deref());
        named.or(self.script_hash.as_deref())
    }

    /// The last line of the loaded scripts with the requested URL (or
    /// hash), when Chrome bound the breakpoint to none of them: it then
    /// never fires, unless another script with that URL loads later.
    fn past_loaded_end(&self, reply: &Value, state: &crate::handler::DebuggerState) -> Option<i32> {
        if bound(reply) || self.script_id.is_some() {
            return None;
        }
        self.scripts_named(state).map(|s| s.end_line).max()
    }

    /// Where Chrome bound the breakpoint ([`Self::bound_at`]), else the
    /// requested place, unresolved until a matching script loads.
    fn resolution(&self, reply: &Value, state: &crate::handler::DebuggerState) -> BreakpointSet {
        let resolved = self.bound_at(reply);
        let number = |key: &str| resolved.and_then(|at| number(at, key));
        let script_url = resolved
            .and_then(|l| l["scriptId"].as_str())
            .or(self.script_id.as_deref())
            .and_then(|id| state.scripts.get(id))
            .map(|script| script.url.clone())
            .filter(|url| !url.is_empty());
        BreakpointSet {
            id: String::new(),
            url: self.url.clone().or(script_url),
            line: number("lineNumber").unwrap_or(self.line_number),
            column: number("columnNumber").or(self.column_number),
            resolved: resolved.is_some(),
            condition: self.condition.clone(),
            log: self.log.clone(),
            note: None,
        }
    }

    /// A relative `url` made the loaded script's that ends with it; with
    /// none loaded, the `urlRegex` that matches each one that loads
    /// (ISSUE-87; Chrome binds a `urlRegex` breakpoint to every script it
    /// matches, #320). Several are refused.
    fn resolve_url(&mut self, state: &DebuggerState) -> Result<Option<String>, CallToolError> {
        let Some(url) = self.url.clone().filter(|_| self.script_id.is_none()) else {
            return Ok(None);
        };
        let loaded = state.scripts.values().map(|script| script.url.as_str());
        let resolved = crate::handler::debugging::resolve_script_url(&url, loaded)
            .map_err(CallToolError::from_message)?;
        match resolved {
            Some(found) => {
                self.url = Some(found);
                Ok(None)
            }
            None => Ok(Some(suffix_regex(&url))),
        }
    }

    /// The condition Chrome is given for `condition` and `log`.
    fn condition(&self) -> Option<String> {
        self.condition_at(self.script().unwrap_or("?"))
    }

    /// The breakpoint condition for `condition` and `log`, a logpoint
    /// labelled `<script>:<line>` (see `debugging::breakpoint_condition`).
    pub(crate) fn condition_at(&self, script: &str) -> Option<String> {
        let label = format!("{script}:{}", self.line_number);
        crate::handler::debugging::breakpoint_condition(
            self.condition.as_deref(),
            self.log.as_deref(),
            &label,
        )
    }

    fn command(&self, url_regex: Option<&str>) -> Option<(&'static str, serde_json::Value)> {
        let (method, mut location, wrap) = if let Some(id) = &self.script_id {
            ("Debugger.setBreakpoint", json!({"scriptId": id}), true)
        } else if let Some(regex) = url_regex {
            (
                "Debugger.setBreakpointByUrl",
                json!({"urlRegex": regex}),
                false,
            )
        } else if let Some(url) = &self.url {
            ("Debugger.setBreakpointByUrl", json!({"url": url}), false)
        } else {
            let hash = self.script_hash.as_ref()?;
            (
                "Debugger.setBreakpointByUrl",
                json!({"scriptHash": hash}),
                false,
            )
        };
        if let Some(map) = location.as_object_mut() {
            map.insert("lineNumber".into(), json!(self.line_number));
            if let Some(col) = self.column_number {
                map.insert("columnNumber".into(), json!(col));
            }
        }
        let mut params = if wrap {
            json!({ "location": location })
        } else {
            location
        };
        if let Some(condition) = self.condition() {
            params["condition"] = json!(condition);
        }
        Some((method, params))
    }
}

/// The number `key` of a CDP location.
fn number(at: &Value, key: &str) -> Option<u32> {
    at[key].as_u64().and_then(|n| u32::try_from(n).ok())
}

/// The `urlRegex` of the scripts whose URL path ends with `tail` (a file
/// name or a relative path), query and fragment aside.
fn suffix_regex(tail: &str) -> String {
    let tail = tail.trim_start_matches("./").trim_start_matches('/');
    let mut escaped = String::new();
    for c in tail.chars() {
        if "\\.^$|?*+()[]{}".contains(c) {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    format!("(^|/){escaped}([?#].*)?$")
}

/// A breakpoint Chrome set, and the reply that says where it bound (its
/// script ids as the tab names them).
struct Placed {
    breakpoint: ChromeBreakpoint,
    reply: Value,
}

/// The id of the breakpoint a reply of Chrome's sets, or the error saying
/// it set none.
fn native_of(reply: &Value) -> Result<String, CallToolError> {
    super::frames::breakpoint_id(reply).ok_or_else(|| {
        CallToolError::from_message("Chrome set no breakpoint (its reply has no breakpointId)")
    })
}

/// Whether a reply of `Debugger.setBreakpointByUrl` bound the breakpoint.
fn bound(reply: &Value) -> bool {
    reply["locations"].as_array().is_some_and(|l| !l.is_empty())
}

/// Sets the breakpoint `params` (`Debugger.setBreakpoint`, by script id)
/// in the session of script `id`: the tab's, or its frame's (with Chrome's
/// id there).
async fn place_in_script(
    target: &CdpTarget,
    state: &Arc<Mutex<DebuggerState>>,
    id: &str,
    mut params: Value,
) -> Result<Placed, CallToolError> {
    let routed = state.lock().await.script_target(id, target);
    let (on, raw) = routed.ok_or_else(|| {
        CallToolError::from_message(format!(
            "The frame of script '{id}' is gone: run 'search_scripts' again."
        ))
    })?;
    params["location"]["scriptId"] = json!(raw);
    let response = crate::handler::send_or(&on, "Debugger.setBreakpoint", params, FAILURE).await?;
    let mut reply = response.result.unwrap_or_default();
    let native = native_of(&reply)?;
    if let Some(script) = reply.pointer_mut("/actualLocation/scriptId") {
        *script = json!(id);
    }
    let session = split_script_id(id)
        .0
        .and(on.page_tab())
        .map(|frame| frame.session_id().to_string());
    let breakpoint = ChromeBreakpoint {
        natives: vec![(session, native)],
        ..Default::default()
    };
    Ok(Placed { breakpoint, reply })
}

/// Sets the breakpoint `params` (by URL or hash) in the tab and in each of
/// its debugged frames; the reply is the tab's, or the first frame's that
/// bound it when the tab's did not.
async fn place_everywhere(
    target: &CdpTarget,
    state: &Arc<Mutex<DebuggerState>>,
    method: &str,
    params: Value,
) -> Result<Placed, CallToolError> {
    let response = crate::handler::send_or(target, method, params.clone(), FAILURE).await?;
    let mut reply = response.result.unwrap_or_default();
    let mut breakpoint = ChromeBreakpoint {
        natives: vec![(None, native_of(&reply)?)],
        by_url: Some(params.clone()),
        ..Default::default()
    };
    let frames = state.lock().await.debugged_frames();
    for frame in frames {
        let sent = frame.tab.send_raw_command(method, params.clone()).await;
        let Some(mut in_frame) = sent.ok().and_then(|response| response.result) else {
            continue;
        };
        let Some(native) = super::frames::breakpoint_id(&in_frame) else {
            continue;
        };
        let session = frame.tab.session_id().to_string();
        breakpoint.natives.push((Some(session), native));
        if !bound(&reply) && bound(&in_frame) {
            let locations = in_frame["locations"].as_array_mut().into_iter().flatten();
            for location in locations {
                let raw = location["scriptId"].as_str().unwrap_or_default();
                location["scriptId"] = json!(frame_script_id(frame.number, raw));
            }
            reply = in_frame;
        }
    }
    Ok(Placed { breakpoint, reply })
}

/// Sets the breakpoints by URL that wait for a script on the line `script`
/// (just parsed in the session of `on`, `frame` its id, `None` for the
/// tab's) starts on at its start, where Chrome binds none
/// ([`ChromeBreakpoint::at_start_of`], #381): from then on Chrome binds them
/// there itself as the page loads again.
pub(crate) async fn bind_at_start(
    on: &CdpTarget,
    script: &ScriptInfo,
    state: &Arc<Mutex<DebuggerState>>,
    frame: Option<&str>,
) {
    let waiting: Vec<(String, Value)> = {
        let mut state = state.lock().await;
        let breakpoints = state.breakpoints.iter_mut();
        breakpoints
            .filter_map(|(id, breakpoint)| {
                let params = breakpoint.at_start_of(script)?;
                // Only the first script of the line, as on a loaded page.
                breakpoint.on_line = true;
                Some((id.clone(), params))
            })
            .collect()
    };
    for (id, params) in waiting {
        let sent = on.send_raw_command("Debugger.setBreakpointByUrl", params);
        let reply = sent.await.ok().and_then(|response| response.result);
        let Some(native) = reply.as_ref().and_then(super::frames::breakpoint_id) else {
            continue;
        };
        if let Some(breakpoint) = state.lock().await.breakpoints.get_mut(&id) {
            let native = (frame.map(str::to_string), native);
            breakpoint.natives.push(native);
            continue;
        }
        // Removed meanwhile.
        let remove = json!({ "breakpointId": native });
        let _ = on
            .send_raw_command("Debugger.removeBreakpoint", remove)
            .await;
    }
}

/// Removes `breakpoint` wherever it was set (best effort).
async fn remove_everywhere(
    target: &CdpTarget,
    state: &Arc<Mutex<DebuggerState>>,
    breakpoint: &ChromeBreakpoint,
) {
    for (_, native) in breakpoint
        .natives
        .iter()
        .filter(|(frame, _)| frame.is_none())
    {
        let remove = json!({"breakpointId": native});
        let _ = target
            .send_raw_command("Debugger.removeBreakpoint", remove)
            .await;
    }
    let frames = state.lock().await.debugged_frames();
    super::frames::remove_from_frames(breakpoint, &frames).await;
}

/// The error prefix of a breakpoint Chrome refused.
const FAILURE: &str = "Failed to set breakpoint";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::cdp_domains::tests::{
        call, mock_handler, reply_text, spawn_recording_mock,
    };
    use rust_mcp_sdk::schema::CallToolRequestParams;

    type MockDevTools = cdp_browser_lite::test_support::mock_devtools::MockDevTools;

    #[tokio::test]
    async fn test_set_breakpoint_validation() {
        let handler = McpHandler::new_test();

        // Missing all identifiers
        let params: CallToolRequestParams = serde_json::from_value(json!({
            "name": "set_breakpoint",
            "arguments": {
                "line_number": 10
            }
        }))
        .unwrap();
        let result = SetBreakpointTool::handle(params, &handler).await;
        assert!(result.is_err());
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("Either script_id, url or script_hash must be provided")
        );
    }

    /// DBG-01 / DBG-02 (Chrome): set_breakpoint answers an MCP id with the
    /// resolved 0-based location; remove_breakpoint takes that id.
    #[tokio::test]
    async fn breakpoints_get_mcp_ids_and_resolved_locations() {
        use crate::handler::cdp_domains::debugger::remove_breakpoint::RemoveBreakpointTool;
        // Given a Chrome that binds app.js:3 to column 2
        let mock = spawn_recording_mock().await;
        mock.respond_with("Debugger.setBreakpointByUrl", |_| {
            json!({"breakpointId": "1:3:0:http://a/app.js", "locations": [{"scriptId": "7", "lineNumber": 3, "columnNumber": 2}]})
        });
        let handler = mock_handler(mock.http_port);
        // When set_breakpoint runs
        let args = json!({"url": "http://a/app.js", "line_number": 3});
        let reply = SetBreakpointTool::handle(call("set_breakpoint", args), &handler)
            .await
            .unwrap();
        // Then the reply has the MCP id and the bound location
        let text = reply_text(&reply);
        let body: Value = serde_json::from_str(&text[text.find('{').unwrap()..]).unwrap();
        assert_eq!(
            body,
            json!({"breakpoint_id": "bp-1", "url": "http://a/app.js", "line_number": 3, "column_number": 2, "resolved": true})
        );
        // And remove_breakpoint bp-1 removes the CDP breakpoint, once
        let remove = || call("remove_breakpoint", json!({"breakpoint_id": "bp-1"}));
        let removed = RemoveBreakpointTool::handle(remove(), &handler)
            .await
            .unwrap();
        assert!(reply_text(&removed).contains("\"removed\": \"bp-1\""));
        let sent = &mock.commands_named("Debugger.removeBreakpoint")[0].params;
        assert_eq!(sent["breakpointId"], "1:3:0:http://a/app.js");
        let again = RemoveBreakpointTool::handle(remove(), &handler)
            .await
            .unwrap_err();
        assert_eq!(again.to_string(), "No breakpoint 'bp-1'. Breakpoints: none");
    }

    /// AUD-EV-07: without breakpoints the page's `debugger;` statements
    /// are skipped (anti-debugging pages froze every tool); the first
    /// breakpoint turns pauses on and removing the last turns them off.
    #[tokio::test]
    async fn pauses_are_skipped_without_breakpoints() {
        use crate::handler::cdp_domains::debugger::remove_breakpoint::RemoveBreakpointTool;
        let mock = spawn_recording_mock().await;
        mock.respond_with(
            "Debugger.setBreakpointByUrl",
            |_| json!({"breakpointId": "1:3:0:http://a/app.js", "locations": []}),
        );
        let handler = mock_handler(mock.http_port);
        let skips = || -> Vec<Value> {
            mock.commands_named("Debugger.setSkipAllPauses")
                .into_iter()
                .map(|c| c.params["skip"].clone())
                .collect()
        };
        // When the first breakpoint is set (connecting enables the debugger)
        let args = json!({"url": "http://a/app.js", "line_number": 3});
        SetBreakpointTool::handle(call("set_breakpoint", args), &handler)
            .await
            .unwrap();
        // Then pauses were skipped after Debugger.enable, then turned on
        assert_eq!(skips(), [json!(true), json!(false)]);
        // And removing it skips them again
        let remove = call("remove_breakpoint", json!({"breakpoint_id": "bp-1"}));
        RemoveBreakpointTool::handle(remove, &handler)
            .await
            .unwrap();
        assert_eq!(skips(), [json!(true), json!(false), json!(true)]);
    }

    /// AUD-DB-07: a line after the end of the loaded script with that URL
    /// fails, saying where it ends, and the breakpoint is removed (it said
    /// `resolved: false`, "until a script loads", for a script loaded
    /// already). With no such script loaded the breakpoint waits for one.
    #[tokio::test]
    async fn line_past_a_loaded_script_fails() {
        let mock = spawn_recording_mock().await;
        mock.respond_with(
            "Debugger.setBreakpointByUrl",
            |_| json!({"result": {"breakpointId": "1:9999:0:http://a/app.js", "locations": []}}),
        );
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        session.target(None).await.unwrap();
        let script = crate::handler::ScriptInfo {
            hash: "h".into(),
            start_line: 0,
            start_column: 0,
            end_line: 20,
            url: "http://a/app.js".into(),
        };
        let state = session.debugger_state(None).unwrap();
        state.lock().await.scripts.insert("7".into(), script);
        let args = json!({"url": "http://a/app.js", "line_number": 9999});
        let error = SetBreakpointTool::handle(call("set_breakpoint", args), &handler)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("no code at or after line 9999"), "{error}");
        assert!(error.contains("its last line is 20"), "{error}");
        let removed = &mock.commands_named("Debugger.removeBreakpoint")[0].params;
        assert_eq!(removed["breakpointId"], "1:9999:0:http://a/app.js");
        assert!(state.lock().await.breakpoints.is_empty());
        // A URL no loaded script has still waits
        let args = json!({"url": "http://a/later.js", "line_number": 3});
        let reply = SetBreakpointTool::handle(call("set_breakpoint", args), &handler).await;
        assert!(reply.is_ok(), "{:?}", reply.err());
    }

    /// #372 (Chrome): a line without code fails, naming the next place with
    /// code, and the breakpoint Chrome moved there is removed (it succeeded
    /// on the later line), by URL and by script id; one bound on its line in
    /// one of several scripts is set there.
    #[tokio::test]
    async fn a_line_without_code_fails() {
        let mock = spawn_recording_mock().await;
        let moved = json!({"scriptId": "7", "lineNumber": 3, "columnNumber": 2});
        let actual = moved.clone();
        mock.respond_with(
            "Debugger.setBreakpointByUrl",
            move |_| json!({"breakpointId": "1:2:0:x", "locations": [moved]}),
        );
        mock.respond_with(
            "Debugger.setBreakpoint",
            move |_| json!({"breakpointId": "4:2:0:7", "actualLocation": actual}),
        );
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        session.target(None).await.unwrap();
        // Given line 2, a comment: Chrome binds line 3 instead
        let (url, id) = ("http://a/app.js", "7");
        for (args, script, native) in [
            (json!({"url": url, "line_number": 2}), url, "1:2:0:x"),
            (json!({"script_id": id, "line_number": 2}), id, "4:2:0:7"),
        ] {
            // When a breakpoint is asked there
            let error = SetBreakpointTool::handle(call("set_breakpoint", args), &handler)
                .await
                .unwrap_err()
                .to_string();
            // Then it fails saying where the code is, and nothing stays set
            assert_eq!(
                error,
                format!(
                    "line_number 2 of {script} has no breakable position: nothing was set. The next one is at line_number 3, column_number 2."
                )
            );
            let removed = mock.commands_named("Debugger.removeBreakpoint");
            assert_eq!(removed.last().unwrap().params["breakpointId"], native);
        }
        let state = session.debugger_state(None).unwrap();
        assert!(state.lock().await.breakpoints.is_empty());
        // And the location on the line is the one told
        let tool: SetBreakpointTool =
            serde_json::from_value(json!({"url": url, "line_number": 2})).unwrap();
        let at = |line: u32| json!({"scriptId": "7", "lineNumber": line, "columnNumber": 0});
        let reply = json!({"locations": [at(3), at(2)]});
        assert_eq!(tool.bound_at(&reply), Some(&at(2)));
        assert_eq!(tool.no_code_there(&reply, &*state.lock().await), None);
    }

    /// Where a Chrome showing `http://a/` binds a breakpoint at `line` and
    /// `column`: line 1 has two inline scripts, at columns 8 and 60, line 4
    /// the tag of one whose code is on line 5, and line 7 the end of that
    /// one, without code, and another at column 18.
    fn binds(line: &Value, column: &Value) -> Option<Value> {
        let at = |script: &str, line: u64, column: u64| json!({"scriptId": script, "lineNumber": line, "columnNumber": column});
        match (line.as_u64(), column.as_u64()) {
            (Some(1), Some(8..60)) => Some(at("7", 1, 25)),
            (Some(4), Some(8..)) => Some(at("9", 5, 2)),
            (Some(7), None) => Some(at("9", 6, 11)),
            (Some(7), Some(18..)) => Some(at("10", 7, 35)),
            _ => None,
        }
    }

    /// A handler on a Chrome that shows the page of [`binds`], its scripts
    /// loaded.
    async fn inline_scripts() -> (&'static MockDevTools, McpHandler) {
        let mock = spawn_recording_mock().await;
        mock.respond_with("Debugger.setBreakpointByUrl", |params| {
            let (line, column) = (&params["lineNumber"], &params["columnNumber"]);
            let id = format!("1:{line}:{}:x", column.as_u64().unwrap_or(0));
            let locations: Vec<Value> = binds(line, column).into_iter().collect();
            json!({"breakpointId": id, "locations": locations})
        });
        mock.respond_with("Debugger.setBreakpoint", |params| {
            let at = &params["location"];
            let refusal = json!({"code": -32000, "message": "Could not resolve breakpoint"});
            binds(&at["lineNumber"], &at["columnNumber"]).map_or_else(
                || json!({"error": refusal}),
                |actual| json!({"breakpointId": "4:1:8:7", "actualLocation": actual}),
            )
        });
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        session.target(None).await.unwrap();
        let state = session.debugger_state(None).unwrap();
        for (id, line, column) in [("7", 1, 8), ("8", 1, 60), ("9", 4, 8), ("10", 7, 18)] {
            let script = ScriptInfo {
                hash: format!("h{id}"),
                start_line: line,
                start_column: column,
                end_line: line,
                url: "http://a/".into(),
            };
            state.lock().await.scripts.insert(id.into(), script);
        }
        (mock, handler)
    }

    /// The ids of the breakpoints Chrome was told to remove.
    fn removed(mock: &MockDevTools) -> Vec<Value> {
        let sent = mock.commands_named("Debugger.removeBreakpoint");
        sent.iter()
            .map(|c| c.params["breakpointId"].clone())
            .collect()
    }

    /// What `set_breakpoint` with `args` answers: the line and column it was
    /// set at, or the error.
    async fn set_at(handler: &McpHandler, args: Value) -> Result<(Value, Value), String> {
        let reply = SetBreakpointTool::handle(call("set_breakpoint", args), handler).await;
        let text = reply_text(&reply.map_err(|e| e.to_string())?);
        let body: Value = serde_json::from_str(&text[text.find('{').unwrap()..]).unwrap();
        Ok((body["line_number"].clone(), body["column_number"].clone()))
    }

    /// #381 (Chrome): on the line where an inline script starts, after its
    /// `<script>` tag, a breakpoint without a column (or with one before the
    /// script) goes to the script's start. Chrome reads no column as 0,
    /// binds nothing before a script's start, and the tool said that the
    /// line had no code. When only a later line has code, the error names it.
    #[tokio::test]
    async fn a_breakpoint_on_the_line_an_inline_script_starts_on() {
        // Given a page with inline scripts
        let (mock, handler) = inline_scripts().await;
        // When a breakpoint is asked on line 1 by URL, by hash, by script
        // id, or from a column before the script
        for args in [
            json!({"url": "http://a/", "line_number": 1}),
            json!({"script_hash": "h7", "line_number": 1}),
            json!({"script_id": "7", "line_number": 1}),
            json!({"url": "http://a/", "line_number": 1, "column_number": 3}),
        ] {
            // Then it is set where the first script's code is
            let set = set_at(&handler, args.clone()).await;
            assert_eq!(set, Ok((json!(1), json!(25))), "{args}");
        }
        // And the ones Chrome bound nowhere were removed
        assert_eq!(removed(mock), ["1:1:0:x", "1:1:0:x", "1:1:3:x"]);
        // And on line 7, where Chrome binds the end of another script on its
        // line 6, it goes to the script that starts there
        let on = |line: u32| json!({"url": "http://a/", "line_number": line});
        assert_eq!(set_at(&handler, on(7)).await, Ok((json!(7), json!(35))));
        // And on line 4, whose code is on the next one, the error says where
        let error = set_at(&handler, on(4)).await.unwrap_err();
        assert_eq!(
            error,
            "line_number 4 of http://a/ has no breakable position: nothing was set. The next one is at line_number 5, column_number 2."
        );
    }

    /// A handler with a breakpoint set by `args` before its page loads,
    /// which Chrome binds in no script, and what loads scripts of
    /// `http://a/page.html`: `(id, first line, first column)` each.
    async fn waiting_breakpoint(
        args: Value,
    ) -> (
        &'static MockDevTools,
        McpHandler,
        impl Fn(&[(&str, i32, i32)]),
    ) {
        let mock = spawn_recording_mock().await;
        mock.respond_with("Debugger.setBreakpointByUrl", |params| {
            let (line, column) = (&params["lineNumber"], &params["columnNumber"]);
            let id = format!("1:{line}:{}:x", column.as_u64().unwrap_or(0));
            json!({"breakpointId": id, "locations": []})
        });
        let handler = mock_handler(mock.http_port);
        let reply = SetBreakpointTool::handle(call("set_breakpoint", args), &handler).await;
        let text = reply_text(&reply.unwrap());
        assert!(
            text.starts_with("Breakpoint set, but not bound yet"),
            "{text}"
        );
        let load = |scripts: &[(&str, i32, i32)]| {
            for (id, line, column) in scripts {
                let parsed = json!({"scriptId": id, "hash": "h", "url": "http://a/page.html", "startLine": line, "startColumn": column, "endLine": line});
                emit(mock, "Debugger.scriptParsed", parsed);
            }
        };
        (mock, handler, load)
    }

    /// Emits `event` on the tab's session.
    fn emit(mock: &MockDevTools, event: &str, params: Value) {
        let session = mock.commands_named("Debugger.enable")[0].session_id.clone();
        mock.emit(event, params, session.as_deref());
    }

    /// The columns Chrome was told to set breakpoints at, once the tab knows
    /// script `id` (waited for at most 2 s): what the scripts before it have
    /// Chrome do is told by then, as they are taken in turn.
    async fn columns_once_known(mock: &MockDevTools, handler: &McpHandler, id: &str) -> Vec<Value> {
        let state = handler.default_session.debugger_state(None).unwrap();
        for _ in 0..100 {
            if state.lock().await.scripts.get(id).is_some() {
                let sent = mock.commands_named("Debugger.setBreakpointByUrl");
                return sent
                    .iter()
                    .map(|c| c.params["columnNumber"].clone())
                    .collect();
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        panic!("script {id} was not recorded");
    }

    /// #381 (Chrome): a breakpoint set before the page loads, on the line an
    /// inline script starts on, goes to that script's start as it loads:
    /// Chrome bound it nowhere, though the reply said that it waited for
    /// one. It goes to the first of that line only, once per document, and
    /// `remove_breakpoint` removes it there too.
    #[tokio::test]
    async fn a_waiting_breakpoint_goes_to_the_script_starting_on_its_line() {
        use crate::handler::cdp_domains::debugger::remove_breakpoint::RemoveBreakpointTool;
        for url in ["http://a/page.html", "page.html"] {
            // Given a breakpoint on line 1 of a page not loaded yet
            let args = json!({"url": url, "line_number": 1});
            let (mock, handler, load) = waiting_breakpoint(args).await;
            // When the page's scripts load: one on line 0, two on line 1
            load(&[("5", 0, 40), ("7", 1, 8), ("8", 1, 60), ("9", 2, 8)]);
            // Then it is set at the start of the first one on its line
            let columns = columns_once_known(mock, &handler, "9").await;
            assert_eq!(columns, [Value::Null, json!(8)], "{url}");
            // And a new document, whose script starts elsewhere, gets it too
            emit(mock, "Runtime.executionContextsCleared", json!({}));
            load(&[("15", 0, 40), ("17", 1, 20), ("18", 1, 60), ("19", 2, 8)]);
            let columns = columns_once_known(mock, &handler, "19").await;
            assert_eq!(columns, [Value::Null, json!(8), json!(20)], "{url}");
            // And removing it removes each
            let remove = call("remove_breakpoint", json!({"breakpoint_id": "bp-1"}));
            RemoveBreakpointTool::handle(remove, &handler)
                .await
                .unwrap();
            assert_eq!(removed(mock), ["1:1:0:x", "1:1:8:x", "1:1:20:x"], "{url}");
        }
    }

    /// #381 (Chrome): a waiting breakpoint Chrome bound on its line as a
    /// script loaded stays there, though another script starts on it too.
    #[tokio::test]
    async fn a_breakpoint_chrome_bound_on_its_line_stays_there() {
        // Given a breakpoint on line 3, waiting for its page
        let args = json!({"url": "http://a/page.html", "line_number": 3});
        let (mock, handler, load) = waiting_breakpoint(args).await;
        // When Chrome binds it in the script that ends on that line, and
        // another one starts there
        load(&[("7", 1, 8)]);
        let location = json!({"scriptId": "7", "lineNumber": 3, "columnNumber": 7});
        let resolved = json!({"breakpointId": "1:3:0:x", "location": location});
        emit(mock, "Debugger.breakpointResolved", resolved);
        load(&[("8", 3, 8), ("9", 4, 8)]);
        // Then it is set once
        let columns = columns_once_known(mock, &handler, "9").await;
        assert_eq!(columns, [Value::Null]);
    }

    /// ISSUE-87 (Chrome): a condition and a logpoint are sent as the
    /// breakpoint's condition (the logpoint logs and never pauses), and the
    /// reply says what was set.
    #[tokio::test]
    async fn conditions_and_logpoints_are_sent() {
        let mock = spawn_recording_mock().await;
        mock.respond_with("Debugger.setBreakpointByUrl", |_| {
            json!({"breakpointId": "1:3:0:http://a/app.js", "locations": [{"scriptId": "7", "lineNumber": 3, "columnNumber": 2}]})
        });
        let handler = mock_handler(mock.http_port);
        // When a logpoint with a condition is set
        let args =
            json!({"url": "http://a/app.js", "line_number": 3, "condition": "n > 1", "log": "sum"});
        let reply = SetBreakpointTool::handle(call("set_breakpoint", args), &handler)
            .await
            .unwrap();
        // Then Chrome gets the condition that logs and never pauses
        let sent = &mock.commands_named("Debugger.setBreakpointByUrl")[0].params;
        let expected = crate::handler::debugging::breakpoint_condition(
            Some("n > 1"),
            Some("sum"),
            "http://a/app.js:3",
        );
        assert_eq!(sent["condition"], json!(expected.unwrap()));
        // And the reply says it is a logpoint, with both
        let text = reply_text(&reply);
        assert!(text.starts_with("Logpoint set"), "{text}");
        assert!(
            text.contains("\"condition\": \"n > 1\"") && text.contains("\"log\": \"sum\""),
            "{text}"
        );
    }

    /// ISSUE-87 (Chrome): a relative URL names the loaded script that ends
    /// with it; with none loaded it waits for one by its end (`urlRegex`),
    /// and the reply says it is not bound yet (it was silently never bound).
    #[tokio::test]
    async fn relative_urls_are_resolved() {
        let mock = spawn_recording_mock().await;
        // (a loaded script binds it; a URL regex no loaded script matches does not)
        mock.respond_with("Debugger.setBreakpointByUrl", |params| {
            let locations = match params.get("url") {
                Some(_) => json!([{"scriptId": "7", "lineNumber": 1, "columnNumber": 0}]),
                None => json!([]),
            };
            json!({"breakpointId": "1:1:0:x", "locations": locations})
        });
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        session.target(None).await.unwrap();
        let script = crate::handler::ScriptInfo {
            hash: "h".into(),
            start_line: 0,
            start_column: 0,
            end_line: 20,
            url: "http://a/js/dbg67.js".into(),
        };
        let state = session.debugger_state(None).unwrap();
        state.lock().await.scripts.insert("7".into(), script);
        // When a loaded script's file name is given
        let args = json!({"url": "dbg67.js", "line_number": 1});
        SetBreakpointTool::handle(call("set_breakpoint", args), &handler)
            .await
            .unwrap();
        // Then its URL is sent
        let sent = mock.commands_named("Debugger.setBreakpointByUrl");
        assert_eq!(sent[0].params["url"], "http://a/js/dbg67.js");
        // When a file name no loaded script ends with is given
        let args = json!({"url": "later.js", "line_number": 1});
        let reply = SetBreakpointTool::handle(call("set_breakpoint", args), &handler)
            .await
            .unwrap();
        // Then it waits for one ending with it, and says so
        let sent = &mock.commands_named("Debugger.setBreakpointByUrl")[1].params;
        assert_eq!(sent["urlRegex"], r"(^|/)later\.js([?#].*)?$");
        assert!(sent.get("url").is_none());
        assert!(reply_text(&reply).starts_with("Breakpoint set, but not bound yet"));
    }
}
