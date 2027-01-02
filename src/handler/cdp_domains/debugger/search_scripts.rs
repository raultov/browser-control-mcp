use crate::handler::cdp_domains::cdp_target::CdpTarget;
use crate::handler::{
    DebuggerState, MAX_SCRIPTS, McpHandler, Place, ScriptInfo, extract_from_value, places_of,
};
use rust_mcp_sdk::{
    macros,
    schema::{CallToolError, CallToolRequestParams, CallToolResult},
};
use serde_json::json;
use std::collections::HashSet;

#[macros::mcp_tool(
    name = "search_scripts",
    description = "Searches the tab's loaded scripts for a text and returns each match's script url, id, hash, 0-based line and column and a preview, to find where to set a breakpoint. Scripts of frames of another origin are searched too (on Chrome their ids name the frame: '2.17' is frame 2's script 17).",
    read_only_hint = true
)]
#[derive(Debug, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema)]
pub struct SearchScriptsTool {
    /// Default: 'default'.
    pub instance_id: Option<String>,
    /// Default: the active tab.
    pub tab_id: Option<String>,
    /// Text to find. '' returns the script count, '@source' the first 1000 characters of each script, 'debug' their lengths and errors.
    pub query: String,
}

/// A script by its id, and where it is read: the session it is in, and Chrome's
/// id of it there.
type Loaded = ((CdpTarget, String), String, ScriptInfo);

impl SearchScriptsTool {
    pub async fn handle(
        params: CallToolRequestParams,
        handler: &McpHandler,
    ) -> Result<CallToolResult, CallToolError> {
        let args: SearchScriptsTool = crate::handler::parse_args(params)?;
        let session = handler.session(args.instance_id.clone()).await?;
        let debugger_state = session.debugger_state(args.tab_id.clone())?;

        // Check empty query BEFORE connecting — this is a pure state query
        if args.query.is_empty() {
            let state = debugger_state.lock().await;
            let count = state.scripts.len();
            let note = left_out_note(&state).map(|note| format!("\n[Note] {note}"));
            let note = note.unwrap_or_default();
            return Ok(CallToolResult::text_content(vec![
                format!("Total cached scripts: {count}{note}").into(),
            ]));
        }

        let target = session.target(args.tab_id.clone()).await?;
        // Those of the page that comes, when the tab is on its way to one; of
        // the page it shows, which the debugger still tells, if none does.
        let left = target.page_answers(None).await.err();
        // Each script is read in its session: the tab's, or its frame's.
        let (scripts, left_out): (Vec<Loaded>, _) = {
            let state = debugger_state.lock().await;
            let scripts = state.scripts.clone().into_iter();
            let scripts = scripts
                .filter_map(|(id, script)| Some((state.script_target(&id, &target)?, id, script)));
            (scripts.collect(), left_out_note(&state))
        };
        let mut report = SearchReport::default();
        let known = args.read(scripts, &mut report).await;
        if !matches!(args.query.as_str(), "debug" | "@source")
            && let Ok(page) = crate::handler::snippet_value(&target, INLINE_SCRIPTS).await
        {
            report.add_released_inline(&args.query, &page, |text| known.contains(text));
        }
        let left = left.map(|leaving| leaving.note());
        report.notes.extend(left_out.into_iter().chain(left));
        Ok(CallToolResult::text_content(vec![
            report.text(&args.query).into(),
        ]))
    }

    /// Searches `scripts` into `report`; the sources read.
    async fn read(&self, scripts: Vec<Loaded>, report: &mut SearchReport) -> HashSet<String> {
        let mut known = HashSet::new();
        for ((on, raw), script_id, script) in scripts {
            let reply = on
                .send_raw_command("Debugger.getScriptSource", json!({"scriptId": raw}))
                .await;
            match reply {
                Ok(reply) => {
                    let source = extract_from_value(&reply.result, "scriptSource");
                    let read = (script_id.as_str(), &script, source);
                    known.extend(report.add_read(&self.query, read, &reply.result));
                }
                Err(e) => report.add_error(&script_id, format!("{:?}", e)),
            }
        }
        known
    }
}

/// What a search says of the scripts that the tab left out for newer ones: they
/// are not searched.
fn left_out_note(state: &DebuggerState) -> Option<String> {
    let kept = format!("{MAX_SCRIPTS}, those with a URL the longest");
    let count = state.scripts_left_out.values().sum();
    crate::util::bounded::left_out(count, "script(s)", &kept)
}

/// The page's inline scripts: `{url, texts}`.
pub(crate) const INLINE_SCRIPTS: &str = crate::util::js::of_document!(
    "{ url: location.href, texts: Array.from(native(document, 'scripts')).filter(s => !s.src).map(s => s.text) }"
);

/// What a match in an inline script the debugger no longer holds says.
const RELEASED_NOTE: &str = "an inline script of the page that the debugger no longer holds (it already ran and the browser released it, as after coming back to the page from the back-forward cache): reload the page to set a breakpoint in it; the line counts from the script's first line";

/// One script's id, content hash, URL and source text.
#[derive(Clone, Copy)]
pub(crate) struct ScriptText<'a> {
    pub(crate) id: &'a str,
    pub(crate) hash: &'a str,
    /// What `set_breakpoint` takes as `url`; empty for a script without one
    /// (Chrome's of an `eval`).
    pub(crate) url: &'a str,
    pub(crate) source: &'a str,
    /// Where the source starts in its resource (line, column): an inline
    /// script's source is its body only, while breakpoints by URL count
    /// lines of the whole document. `(0, 0)` for a whole resource.
    pub(crate) start: (u32, u32),
}

/// Characters of a long line `search_scripts` previews on each side of a
/// match: a minified script is one line of megabytes.
const PREVIEW_CONTEXT: usize = 100;

/// The line of the match of `query` at `at` in `source`: the whole line,
/// trimmed, or for a line over `4 * PREVIEW_CONTEXT` characters the match
/// with [`PREVIEW_CONTEXT`] characters on each side, `…` where it was cut.
/// No more of the line than that is read.
fn line_preview(source: &str, at: Place, query: &str) -> String {
    let rest = |from: usize| {
        let rest = source.get(from..).unwrap_or_default().chars();
        rest.take_while(|c| !crate::handler::is_line_end(*c))
    };
    let whole = 4 * PREVIEW_CONTEXT;
    let line: Vec<char> = rest(at.line_start).take(whole + 1).collect();
    if line.len() <= whole {
        return line.iter().collect::<String>().trim().to_string();
    }
    let keep_after = query.chars().count() + PREVIEW_CONTEXT;
    let before = source.get(at.line_start..at.byte).unwrap_or_default();
    let ahead: Vec<char> = before.chars().rev().take(PREVIEW_CONTEXT + 1).collect();
    let behind: Vec<char> = rest(at.byte).take(keep_after + 1).collect();
    let mut preview = String::new();
    if ahead.len() > PREVIEW_CONTEXT {
        preview.push('…');
    }
    preview.extend(ahead.iter().take(PREVIEW_CONTEXT).rev());
    preview.extend(behind.iter().take(keep_after));
    if behind.len() > keep_after {
        preview.push('…');
    }
    preview
}

/// Longest script URL a match gives whole, to set a breakpoint with; a
/// longer one, as a `data:` script's, is its source over again.
const URL_MAX_CHARS: usize = 2000;
/// What a match gives of a longer one, to tell the script.
const CUT_URL_CHARS: usize = 200;

/// `url` as a match gives it: whole, or its start and a note of the cut. It
/// is in every match, so 50 in a `data:` script of 200 KB made a reply of
/// 13 MB (#421).
fn listed_url(url: &str) -> String {
    let whole = url.chars().nth(URL_MAX_CHARS).is_none();
    let most = if whole { URL_MAX_CHARS } else { CUT_URL_CHARS };
    crate::util::text::capped(url, most)
}

/// Most matches `search_scripts` lists (more only when more scripts than
/// that have one: each script keeps its first). A short text matches
/// thousands of times in a minified script.
const MAX_MATCHES: usize = 50;

/// Places in scripts: the script's URL or hash, the line and the column.
type Places = std::collections::HashSet<(String, u32, u32)>;

/// Matches and errors of one `search_scripts` call. The query language is
/// shared by every browser: `@source` dumps the first 1000 characters of
/// each script, `debug` lists lengths, anything else is a text search
/// reporting every match, up to [`MAX_MATCHES`] (#368: only the first of
/// each script was, and nothing said so).
#[derive(Default)]
pub(crate) struct SearchReport {
    /// The rows of each script that has any, in the order they were read.
    scripts: Vec<Vec<serde_json::Value>>,
    /// The most rows a script kept, once some were left out.
    cut_at: Option<usize>,
    /// The places listed, when each is listed once ([`Self::once_per_place`]).
    places: Option<Places>,
    pub(crate) errors: Vec<String>,
    /// What the reply says of what was not searched.
    notes: Vec<String>,
}

impl SearchReport {
    /// A report listing one match per place: the first. Firefox gives every
    /// inline script of a page its whole document as source, so one read
    /// without its span repeats the others' matches (#222).
    pub(crate) fn once_per_place() -> Self {
        Self {
            places: Some(Places::new()),
            ..Self::default()
        }
    }

    /// Every row, script by script.
    pub(crate) fn rows(&self) -> impl Iterator<Item = &serde_json::Value> {
        self.scripts.iter().flatten()
    }

    /// Keeps the rows of one script. Past [`MAX_MATCHES`] in all, every
    /// script keeps its first ones only, as many as leave room for the
    /// others': a text one script is full of does not hide where another
    /// has it.
    fn keep(&mut self, rows: Vec<serde_json::Value>) {
        if rows.is_empty() {
            return;
        }
        self.scripts.push(rows);
        let listed = |most: usize| -> usize {
            let kept = self.scripts.iter().map(|rows| rows.len().min(most));
            kept.sum()
        };
        let mut fewer = (1..=MAX_MATCHES).rev();
        let most = fewer.find(|most| listed(*most) <= MAX_MATCHES).unwrap_or(1);
        for rows in &mut self.scripts {
            if rows.len() > most {
                rows.truncate(most);
                self.cut_at = Some(most);
            }
        }
    }

    /// Applies `query` to one script's source.
    pub(crate) fn add_source(&mut self, query: &str, script: &ScriptText<'_>) {
        let ScriptText {
            id,
            hash,
            url,
            source,
            start: (start_line, start_column),
        } = *script;
        // Firefox's hash is the URL too.
        let (listed_hash, url) = (listed_url(hash), listed_url(url));
        let url = (!url.is_empty()).then_some(url);
        let rows = match query {
            "@source" => {
                vec![json!({"id": id, "source": source.chars().take(1000).collect::<String>()})]
            }
            "debug" => vec![json!({"id": id, "source_len": source.len()})],
            _ => {
                let places = &mut self.places;
                let found = places_of(source, query).take(MAX_MATCHES + 1);
                let rows = found.filter_map(|at| {
                    let (line, column) = at.line_column();
                    let column = if line == 0 {
                        column.saturating_add(start_column)
                    } else {
                        column
                    };
                    let line = line.saturating_add(start_line);
                    let repeated = places
                        .as_mut()
                        .is_some_and(|seen| !seen.insert((hash.to_string(), line, column)));
                    (!repeated).then(|| {
                        json!({
                            "scriptId": id,
                            "scriptHash": listed_hash,
                            "url": url,
                            "lineNumber": line,
                            "columnNumber": column,
                            "linePreview": line_preview(source, at, query)
                        })
                    })
                });
                rows.collect()
            }
        };
        self.keep(rows);
    }

    /// Applies `query` to the source the debugger gave for a cached script
    /// (`read`: its id, its info, its source if any; `result`: the reply,
    /// quoted when it has no source); the source, when there is one.
    fn add_read(
        &mut self,
        query: &str,
        (id, script, source): (&str, &crate::handler::ScriptInfo, Option<&str>),
        result: &Option<serde_json::Value>,
    ) -> Option<String> {
        let Some(source) = source else {
            self.errors
                .push(format!("No scriptSource for {id}: {result:?}"));
            return None;
        };
        let offset = |n: i32| u32::try_from(n).unwrap_or(0);
        let text = ScriptText {
            id,
            hash: &script.hash,
            url: &script.url,
            source,
            start: (offset(script.start_line), offset(script.start_column)),
        };
        self.add_source(query, &text);
        Some(source.to_string())
    }

    /// Searches the page's inline scripts (`page`: [`INLINE_SCRIPTS`]'s
    /// answer) whose text the debugger does not hold (`held`): a browser
    /// does not announce again a script it released (Chrome, while its page
    /// sat in the back-forward cache; Firefox, once it ran and was
    /// collected), though its `<script>` is still there (ISSUE-62).
    pub(crate) fn add_released_inline(
        &mut self,
        query: &str,
        page: &serde_json::Value,
        held: impl Fn(&str) -> bool,
    ) {
        let url = listed_url(page["url"].as_str().unwrap_or_default());
        let texts = page["texts"].as_array().into_iter().flatten();
        for text in texts.filter_map(serde_json::Value::as_str) {
            if held(text) {
                continue;
            }
            let rows = places_of(text, query).take(MAX_MATCHES + 1).map(|at| {
                let (line, column) = at.line_column();
                json!({
                    "scriptId": null,
                    "url": url,
                    "lineInScript": line,
                    "columnNumber": column,
                    "linePreview": line_preview(text, at, query),
                    "note": RELEASED_NOTE,
                })
            });
            self.keep(rows.collect());
        }
    }

    /// Records a failed source fetch; a script that no longer exists is not an error.
    pub(crate) fn add_error(&mut self, id: &str, message: String) {
        if !message.contains("No script for id") {
            self.errors.push(format!("Err for {}: {}", id, message));
        }
    }

    /// The tool's text output: for `debug`, JSON, its notes in it.
    pub(crate) fn text(&self, query: &str) -> String {
        if query == "debug" {
            let rows: Vec<&serde_json::Value> = self.rows().collect();
            let mut report = json!({"scripts": rows, "errors": self.errors});
            if !self.notes.is_empty() {
                report["notes"] = json!(self.notes);
            }
            return serde_json::to_string_pretty(&report).unwrap_or_default();
        }
        let notes = self.notes.iter().map(|note| format!("\n[Note] {note}"));
        std::iter::once(self.matches()).chain(notes).collect()
    }

    /// The matches, as [`Self::text`] starts with them.
    fn matches(&self) -> String {
        let rows: Vec<&serde_json::Value> = self.rows().collect();
        if rows.is_empty() && self.errors.is_empty() {
            return "No matches found.".to_string();
        }
        if rows.is_empty() {
            return format!("No matches found. Errors encountered: {:?}", self.errors);
        }
        let listed = serde_json::to_string_pretty(&rows).unwrap_or_default();
        match self.cut_at {
            Some(most) => format!(
                "{listed}\n[Note] More matches were left out: at most {most} per script are listed, its first ones. Search a longer text to narrow them."
            ),
            None => listed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `n`th row of `report`.
    fn row(report: &SearchReport, n: usize) -> &serde_json::Value {
        report.rows().nth(n).unwrap()
    }

    /// The report of a search for `needle` in `sources`, script ids `s0`,
    /// `s1`...
    fn searched(sources: &[&str]) -> SearchReport {
        let mut report = SearchReport::default();
        for (n, source) in sources.iter().enumerate() {
            let script = ScriptText {
                id: &format!("s{n}"),
                hash: "h",
                url: "",
                source,
                start: (0, 0),
            };
            report.add_source("needle", &script);
        }
        report
    }

    /// #368: every match of a script is a row (only its first was, and
    /// nothing said so): on another line, and twice on one.
    #[test]
    fn every_match_of_a_script_is_listed() {
        // Given a script with the text on lines 0 and 2, twice on the last
        let report = searched(&["needle();\n// filler\n  needle(needle);"]);
        // Then each is listed where it is, with its line, and no note
        let places: Vec<_> = report
            .rows()
            .map(|row| {
                (
                    &row["lineNumber"],
                    &row["columnNumber"],
                    &row["linePreview"],
                )
            })
            .collect();
        let (first, last) = (json!("needle();"), json!("needle(needle);"));
        assert_eq!(
            places,
            [
                (&json!(0), &json!(0), &first),
                (&json!(2), &json!(2), &last),
                (&json!(2), &json!(9), &last)
            ]
        );
        assert!(!report.text("needle").contains("[Note]"));
    }

    /// #421: each match names its script's URL, as `set_breakpoint` takes it
    /// (Chrome's gave only its id and hash), `null` for a script without one;
    /// a `data:` script's, its source over again, is cut in each match.
    #[test]
    fn a_match_names_its_scripts_url() {
        // Given a script of each: with a URL, without, and with a long one
        let long = |length: usize| format!("data:,{}", "x".repeat(length - 6));
        let (whole, cut) = (long(URL_MAX_CHARS), long(URL_MAX_CHARS + 1));
        let listed = |hash: &str, url: &str| {
            let mut report = SearchReport::default();
            let script = ScriptText {
                id: "1",
                hash,
                url,
                source: "needle",
                start: (0, 0),
            };
            report.add_source("needle", &script);
            let row = row(&report, 0);
            (row["scriptHash"].clone(), row["url"].clone())
        };
        // Then the first is named by its URL, and the second by none
        let app = "http://a/app.js?v=1";
        assert_eq!(listed("h", app), (json!("h"), json!(app)));
        assert_eq!(listed("h", ""), (json!("h"), json!(null)));
        // And a long one is whole up to the limit, then cut, saying so, in
        // Firefox's hash too
        assert_eq!(listed("h", &whole), (json!("h"), json!(whole)));
        let (hash, url) = listed(&cut, &cut);
        let start = &cut[..CUT_URL_CHARS];
        let note = format!("{start}… [cut: the first 200 of 2001 characters]");
        assert_eq!((hash, url), (json!(note), json!(note)));
    }

    /// #368: the matches are capped, and the reply says so: a script full
    /// of them leaves room for the others', whichever is read first, and
    /// each script keeps its first however many have one.
    #[test]
    fn many_matches_are_cut_and_the_reply_says_so() {
        let full = "needle;".repeat(400);
        let count = |report: &SearchReport, id: &str| {
            report.rows().filter(|row| row["scriptId"] == id).count()
        };
        // Given one script full of matches: its first are listed
        let report = searched(&[&full]);
        assert_eq!(count(&report, "s0"), MAX_MATCHES);
        assert_eq!(row(&report, 1)["columnNumber"], 7);
        let text = report.text("needle");
        assert!(text.contains("at most 50 per script"), "{text}");
        // And with two other scripts, all of the short one's
        for sources in [[&*full, "needle", &full], ["needle", &full, &full]] {
            let report = searched(&sources);
            let short = if sources[1] == "needle" { "s1" } else { "s0" };
            assert_eq!((count(&report, short), count(&report, "s2")), (1, 24));
            assert!(report.text("needle").contains("at most 24 per script"));
        }
        // And exactly as many as fit are not cut
        let report = searched(&["needle;".repeat(MAX_MATCHES).as_str()]);
        assert!(!report.text("needle").contains("[Note]"));
        // And more scripts than that keep one each
        let report = searched(&vec!["needle"; MAX_MATCHES + 10]);
        assert_eq!(report.rows().count(), MAX_MATCHES + 10);
        assert!(!report.text("needle").contains("[Note]"));
    }

    /// #368: a script of megabytes on one line, full of matches, is
    /// searched reading it once.
    #[test]
    fn matches_in_a_long_line_are_found_at_once() {
        let source = format!("{}{}", "é".repeat(3_000_000), "needle;".repeat(400));
        let start = std::time::Instant::now();
        let report = searched(&[&source]);
        assert_eq!(report.rows().count(), MAX_MATCHES);
        assert_eq!(row(&report, 49)["columnNumber"], 3_000_000 + 49 * 7);
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
    }

    /// ISSUE-66: the `debug` report is JSON, as every other reply (it was
    /// Rust's `Debug` format: `Object {"id": String("5")}`).
    #[test]
    fn debug_report_is_json() {
        // Given one script read and one that failed
        let mut report = SearchReport::default();
        let script = ScriptText {
            id: "5",
            hash: "h",
            url: "",
            source: "let a = 1;",
            start: (0, 0),
        };
        report.add_source("debug", &script);
        report.add_error("6", "boom".into());
        // When the report is written
        let text = report.text("debug");
        // Then it is JSON with the lengths and errors
        let body: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(body["scripts"], json!([{"id": "5", "source_len": 10}]));
        assert_eq!(body["errors"], json!(["Err for 6: boom"]));
    }
    use crate::handler::ScriptInfo;
    use crate::handler::cdp_domains::tests::spawn_mock_chrome_server;
    use crate::handler::chrome_instance::MockChromeManager;
    use rust_mcp_sdk::schema::CallToolRequestParams;
    use serde_json::json;
    use std::sync::Arc;
    use tokio::sync::Mutex;

    #[tokio::test]
    async fn test_search_scripts_empty_query_returns_cached_count() {
        let handler = McpHandler::new_test();

        // Prepopulate 3 scripts in state
        {
            let mut st = handler.default_session.debugger_state.lock().await;
            for i in 0..3 {
                st.scripts.insert(
                    format!("script-{}", i),
                    ScriptInfo {
                        hash: format!("hash-{}", i),
                        start_line: 0,
                        start_column: 0,
                        end_line: 0,
                        url: String::new(),
                    },
                );
            }
        }

        let params: CallToolRequestParams = serde_json::from_value(json!({
            "name": "search_scripts",
            "arguments": {
                "query": ""
            }
        }))
        .unwrap();

        let result = SearchScriptsTool::handle(params, &handler).await;
        assert!(result.is_ok());
        let res = result.unwrap();
        let res_json = serde_json::to_value(&res).unwrap();
        let text = res_json["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("Total cached scripts: 3"));
    }

    #[tokio::test]
    async fn test_search_scripts_empty_query_with_no_scripts() {
        let handler = McpHandler::new_test();
        let params: CallToolRequestParams = serde_json::from_value(json!({
            "name": "search_scripts",
            "arguments": {
                "query": ""
            }
        }))
        .unwrap();

        let result = SearchScriptsTool::handle(params, &handler).await;
        assert!(result.is_ok());
        let res = result.unwrap();
        let res_json = serde_json::to_value(&res).unwrap();
        let text = res_json["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("Total cached scripts: 0"));
    }

    #[tokio::test]
    async fn test_search_scripts_missing_query_fails_deserialization() {
        let handler = McpHandler::new_test();
        let params: CallToolRequestParams = serde_json::from_value(json!({
            "name": "search_scripts",
            "arguments": {}
        }))
        .unwrap();

        let result = SearchScriptsTool::handle(params, &handler).await;
        assert!(result.is_err());
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("missing field `query`")
        );
    }

    /// ISSUE-62 (Chrome): an inline script the debugger no longer holds
    /// (it ran and was released while its page sat in the back-forward
    /// cache: Chrome does not announce it again) is still found in the
    /// page's `<script>` elements, marked so; one the debugger holds is
    /// reported once, from the debugger.
    #[tokio::test]
    async fn released_inline_scripts_are_found_in_the_page() {
        use crate::handler::cdp_domains::tests::{mock_handler, reply_text, spawn_recording_mock};
        let mock = spawn_recording_mock().await;
        mock.respond_with(
            "Debugger.getScriptSource",
            |_| json!({"result": {"scriptSource": "function keep() { return 'hello-kept'; }"}}),
        );
        mock.respond_with("Runtime.evaluate", |_| {
            let page = json!({"url": "http://a/", "texts": ["function keep() { return 'hello-kept'; }", "\nconsole.log('hello-released');"]});
            json!({"result": {"result": {"type": "object", "value": page}}})
        });
        let handler = mock_handler(mock.http_port);
        let script = ScriptInfo {
            hash: "h".into(),
            start_line: 3,
            start_column: 8,
            end_line: 3,
            url: "http://a/".into(),
        };
        handler
            .default_session
            .debugger_state
            .lock()
            .await
            .scripts
            .insert("7".into(), script);
        let search = |query: &str| {
            let params =
                crate::handler::cdp_domains::tests::call("search_scripts", json!({"query": query}));
            SearchScriptsTool::handle(params, &handler)
        };
        let found: serde_json::Value =
            serde_json::from_str(&reply_text(&search("hello").await.unwrap())).unwrap();
        let rows = found.as_array().unwrap();
        assert_eq!(rows.len(), 2, "{found}");
        assert_eq!(rows[0]["scriptId"], "7");
        // With the URL set_breakpoint takes (#421)
        assert_eq!(rows[0]["url"], "http://a/");
        let released = &rows[1];
        assert_eq!(released["scriptId"], serde_json::Value::Null);
        assert_eq!(
            (released["url"].clone(), released["lineInScript"].clone()),
            (json!("http://a/"), json!(1))
        );
        assert!(
            released["note"]
                .as_str()
                .unwrap()
                .contains("reload the page"),
            "{released}"
        );
    }

    /// #442: on a tab on its way to a page that does not come, the scripts of
    /// the page it still shows are searched, and the reply says so.
    #[tokio::test]
    async fn a_tab_on_its_way_says_whose_scripts_are_searched() {
        use crate::handler::cdp_domains::page::leaving::Leaving;
        use crate::handler::cdp_domains::tests::{call, reply_text, spawn_recording_mock};
        let mock = spawn_recording_mock().await;
        let handler = crate::handler::cdp_domains::tests::mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        session.target(None).await.unwrap();
        let state = session.dialog_state(None).unwrap();
        state.lock().await.leaves = Some(Leaving::silent("http://b.test/slow"));
        let search = call("search_scripts", json!({"query": "needle"}));
        let reply = SearchScriptsTool::handle(search, &handler).await.unwrap();
        let text = reply_text(&reply);
        let note = "\n[Note] The tab is on its way to http://b.test/slow, which has not answered";
        assert!(text.contains(note), "{text}");
    }

    #[tokio::test]
    async fn test_search_scripts_handle() {
        let port = spawn_mock_chrome_server().await;

        let mut handler = McpHandler::new_test();
        Arc::get_mut(&mut handler.default_session)
            .unwrap()
            .chrome_manager = Arc::new(Mutex::new(MockChromeManager::new(port)));

        {
            let mut st = handler.default_session.debugger_state.lock().await;
            st.scripts.insert(
                "mock-script-id".to_string(),
                ScriptInfo {
                    hash: "mock-hash".to_string(),
                    start_line: 0,
                    start_column: 0,
                    end_line: 0,
                    url: String::new(),
                },
            );
        }

        let params: CallToolRequestParams = serde_json::from_value(json!({
            "name": "search_scripts",
            "arguments": {
                "query": "something"
            }
        }))
        .unwrap();

        let result = SearchScriptsTool::handle(params, &handler).await;
        assert!(result.is_ok(), "Handle should succeed: {:?}", result.err());

        let call_result = result.unwrap();
        assert!(!call_result.content.is_empty());
    }

    /// Registers a real tab over the mock DevTools server and returns its id,
    /// so tests can exercise `session.debugger_state(tab_id)` resolution.
    async fn register_mock_tab(handler: &crate::handler::McpHandler) -> String {
        use cdp_browser_lite::BrowserClient;
        use std::time::Duration;

        let session = handler.session(None).await.expect("default session");
        let port = crate::handler::cdp_domains::tests::spawn_mock_chrome_server().await;
        let browser =
            BrowserClient::connect(&format!("127.0.0.1:{}", port), Duration::from_secs(5))
                .await
                .expect("BrowserClient connect to mock");
        let tab = browser.attach("T-page-1").await.expect("attach to mock");
        session
            .tabs
            .write()
            .unwrap()
            .register_tab(
                tab,
                crate::handler::chrome_instance::tab_registry::NewTab::new(
                    None,
                    "https://example.test",
                ),
                false,
            )
            .expect("register tab")
    }

    #[tokio::test]
    async fn test_search_scripts_reads_tab_state_not_session_state() {
        let handler = McpHandler::new_test();
        let session = handler.session(None).await.unwrap();

        // Session-level decoy scripts that must NOT be picked up.
        {
            let st = session.debugger_state(None).unwrap();
            let mut st = st.lock().await;
            st.scripts.insert(
                "SESSION-script".to_string(),
                ScriptInfo {
                    hash: "session-hash".to_string(),
                    start_line: 0,
                    start_column: 0,
                    end_line: 0,
                    url: String::new(),
                },
            );
        }

        // Tab-level script that MUST be picked up.
        let tab_id = register_mock_tab(&handler).await;
        let tab_state = session.debugger_state(Some(tab_id.clone())).unwrap();
        {
            let mut st = tab_state.lock().await;
            st.scripts.insert(
                "TAB-script".to_string(),
                ScriptInfo {
                    hash: "tab-hash".to_string(),
                    start_line: 0,
                    start_column: 0,
                    end_line: 0,
                    url: String::new(),
                },
            );
        }

        let params: CallToolRequestParams = serde_json::from_value(json!({
            "name": "search_scripts",
            "arguments": {
                "tab_id": tab_id,
                "query": ""
            }
        }))
        .unwrap();

        let result = SearchScriptsTool::handle(params, &handler)
            .await
            .expect("empty query is a pure state read");
        let res_json = serde_json::to_value(&result).unwrap();
        let text = res_json["content"][0]["text"].as_str().unwrap();
        assert!(
            text.contains("Total cached scripts: 1"),
            "must count only the TAB script, got: {text}"
        );
    }

    /// AUD-DB-08: a match in a long line (minified code) previews only the
    /// text around it, marked as cut, never the whole line.
    #[test]
    fn long_line_preview_is_a_window_around_the_match() {
        // Given a 1.6 MB single-line script with a match in the middle
        let filler = "é".repeat(800_000);
        let source = format!("{filler}needle(){filler}\nnext();");
        let script = ScriptText {
            id: "1",
            hash: "h",
            url: "",
            source: &source,
            start: (0, 0),
        };
        let mut report = SearchReport::default();
        // When it is searched
        report.add_source("needle", &script);
        // Then the preview holds the match with PREVIEW_CONTEXT characters on each side
        let preview = row(&report, 0)["linePreview"].as_str().unwrap();
        let before = "é".repeat(PREVIEW_CONTEXT);
        let after = "é".repeat(PREVIEW_CONTEXT - 2);
        assert_eq!(preview, format!("…{before}needle(){after}…"));
        assert_eq!(row(&report, 0)["columnNumber"], 800_000);
        // And a short line is still shown whole
        let short = ScriptText {
            source: "a();\n  needle(1);\n",
            ..script
        };
        report.add_source("needle", &short);
        assert_eq!(row(&report, 1)["linePreview"], "needle(1);");
    }

    /// #230: in a script whose lines end with a lone CR (or U+2028,
    /// U+2029), a match is on the line the debugger counts, and its
    /// preview is that line, not the whole file.
    #[test]
    fn a_lone_cr_ends_a_line() {
        // Given a script whose lines end with a lone CR
        let script = ScriptText {
            id: "1",
            hash: "h",
            url: "",
            source: "var s = 1;\rfunction needleCR() {\r  return 22;\r}\r",
            start: (0, 0),
        };
        let mut report = SearchReport::default();
        // When it is searched
        report.add_source("return 22", &script);
        // Then the match is on line 2, column 2, previewed alone
        let found = row(&report, 0);
        assert_eq!(
            (&found["lineNumber"], &found["columnNumber"]),
            (&json!(2), &json!(2))
        );
        assert_eq!(found["linePreview"], "return 22;");
        // And U+2028 and U+2029 end lines too, a CRLF once
        let separators = ScriptText {
            source: "a;\u{2028}b;\u{2029}c;\r\n  needle();\r\nnext();",
            ..script
        };
        report.add_source("needle", &separators);
        let found = row(&report, 1);
        assert_eq!(
            (&found["lineNumber"], &found["columnNumber"]),
            (&json!(3), &json!(2))
        );
        assert_eq!(found["linePreview"], "needle();");
    }

    /// AUD-DB-02: matches in an inline script are reported in document
    /// lines (where `set_breakpoint` by URL counts), not script lines.
    #[test]
    fn inline_script_matches_are_in_document_lines() {
        // Given an inline script whose body starts at line 14, column 8 of the page
        let source = "\nfunction inlineTarget(v) {\n  const w = v + 100;\n}";
        let script = ScriptText {
            id: "45",
            hash: "h",
            url: "",
            source,
            start: (14, 8),
        };
        let mut report = SearchReport::default();
        // When a line below the first and a match on the first line are searched
        report.add_source("const w", &script);
        let first_line = ScriptText {
            source: "var x = 1;",
            start: (3, 8),
            ..script
        };
        report.add_source("x =", &first_line);
        // Then lines are shifted by the start line, and only the first line's
        // columns by the start column
        assert_eq!(
            (
                &row(&report, 0)["lineNumber"],
                &row(&report, 0)["columnNumber"],
            ),
            (&json!(16), &json!(2))
        );
        assert_eq!(row(&report, 0)["linePreview"], "const w = v + 100;");
        assert_eq!(
            (
                &row(&report, 1)["lineNumber"],
                &row(&report, 1)["columnNumber"],
            ),
            (&json!(3), &json!(12))
        );
    }

    /// #468 (Chrome): a page that runs code without end leaves out what it
    /// runs, not the files it is made of, and a search says how many scripts it
    /// does not search; not those of the page before.
    #[tokio::test]
    async fn a_page_that_runs_code_without_end_keeps_its_files() {
        use crate::handler::cdp_domains::debugger::process_debugger_event;
        use crate::handler::cdp_domains::tests::{call, spawn_recording_mock};
        use crate::handler::cdp_domains::tests::{make_event, mock_handler, reply_text};
        // Given a page with a file that ran 2001 pieces of code
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let state = handler.default_session.debugger_state.clone();
        let parsed = async |id: usize, url: &str| {
            let frame = json!({"functionName": "f", "scriptId": "1", "url": "http://a/app.js", "lineNumber": 0, "columnNumber": 0});
            let script = json!({"scriptId": id.to_string(), "hash": "h", "url": url, "stackTrace": {"callFrames": [frame]}});
            process_debugger_event(&make_event("Debugger.scriptParsed", script), &state).await;
        };
        parsed(1, "http://a/app.js").await;
        for id in 0..=MAX_SCRIPTS {
            parsed(id + 2, "").await;
        }
        // Then the file is kept, and the first pieces are left out, as told
        let kept = state.lock().await.scripts.clone();
        assert_eq!(kept.len(), MAX_SCRIPTS);
        assert!(kept.contains_key("1") && !kept.contains_key("3") && kept.contains_key("4"));
        let note = "[Note] 2 older script(s) were left out: the log keeps 2000, those with a URL the longest";
        let search = async |query: &str| {
            let call = call("search_scripts", json!({"query": query}));
            reply_text(&SearchScriptsTool::handle(call, &handler).await.unwrap())
        };
        assert_eq!(
            search("").await,
            format!("Total cached scripts: 2000\n{note}")
        );
        assert!(search("nowhere").await.ends_with(note));
        // And `debug`, in its JSON
        let debug: serde_json::Value = serde_json::from_str(&search("debug").await).unwrap();
        assert_eq!(debug["notes"], json!([note.trim_start_matches("[Note] ")]));
        // And the next page's are its own
        let cleared = make_event("Runtime.executionContextsCleared", json!({}));
        process_debugger_event(&cleared, &state).await;
        assert_eq!(search("").await, "Total cached scripts: 0");
    }

    #[tokio::test]
    async fn test_search_scripts_unknown_tab_errors() {
        let handler = McpHandler::new_test();
        let params: CallToolRequestParams = serde_json::from_value(json!({
            "name": "search_scripts",
            "arguments": { "query": "", "tab_id": "tab-nope" }
        }))
        .unwrap();
        let err = SearchScriptsTool::handle(params, &handler)
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("not found"),
            "expected tab-not-found error, got: {err}"
        );
    }
}
