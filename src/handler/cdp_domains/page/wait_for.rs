use crate::handler::McpHandler;
use crate::handler::cdp_domains::cdp_target::CdpTarget;
use crate::handler::cdp_domains::frame_scope::enter_frame;
use crate::handler::cdp_domains::page::leaving;
use crate::handler::debugging;
use crate::handler::frames::{FrameTables, unknown_frame};
use rust_mcp_sdk::{
    macros,
    schema::{CallToolError, CallToolRequestParams, CallToolResult},
};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::sync::Mutex;
use tokio::time::Instant;

#[macros::mcp_tool(
    name = "wait_for",
    description = "Waits until every condition given holds: visible text appears or disappears, an element reaches a state, or the URL contains a text. On timeout it fails naming what is missing.",
    read_only_hint = true
)]
#[derive(Debug, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema)]
pub struct WaitForTool {
    /// Default: 'default'.
    pub instance_id: Option<String>,
    /// Default: the active tab.
    pub tab_id: Option<String>,
    /// Visible text to wait for (case-sensitive).
    pub text: Option<String>,
    /// Visible text to wait to disappear, e.g. 'Loading'.
    pub text_gone: Option<String>,
    /// A snapshot ref (e12) or a CSS selector.
    pub selector: Option<String>,
    /// State 'selector' must reach ('hidden' = missing or without a visible box). Default: 'visible'.
    pub state: Option<WaitState>,
    /// Text the tab's URL must contain.
    pub url: Option<String>,
    /// 1 to 30000. Default: 5000.
    pub timeout_ms: Option<u64>,
}

/// The `state` argument.
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    ::serde::Deserialize,
    ::serde::Serialize,
    macros::JsonSchema,
)]
pub enum WaitState {
    /// In the DOM with a visible box.
    #[default]
    #[serde(rename = "visible")]
    Visible,
    /// Missing, or without a visible box.
    #[serde(rename = "hidden")]
    Hidden,
    /// In the DOM.
    #[serde(rename = "attached")]
    Attached,
    /// Not in the DOM.
    #[serde(rename = "detached")]
    Detached,
}

impl WaitState {
    fn name(self) -> &'static str {
        match self {
            Self::Visible => "visible",
            Self::Hidden => "hidden",
            Self::Attached => "attached",
            Self::Detached => "detached",
        }
    }
}

/// How long `wait_for` waits without `timeout_ms`.
const DEFAULT_TIMEOUT: Duration = Duration::from_millis(5000);

/// The longest `timeout_ms`: past it an MCP client may give up on the call.
const MAX_TIMEOUT_MS: u64 = 30_000;

/// How often the conditions are checked.
const POLL: Duration = Duration::from_millis(100);

/// Why one check of the conditions gave no outcome.
pub(crate) enum CheckError {
    /// The page did not answer this time (a navigation replaced its
    /// document): checked again on the next round.
    Retry(String),
    /// The check cannot succeed (an invalid selector): the wait ends.
    Stop(CallToolError),
}

/// One condition: its key in the check's outcome and how to name it.
type Condition = (&'static str, String);

/// The JavaScript of one check, by where it runs: the texts and the URL are
/// the page's, the selector's element is in the document its frame prefix
/// names (#365: with a `selector` in a frame of another origin the whole
/// check ran there, and `url` and `text` were the frame's).
pub(crate) struct Checks {
    /// In the tab's page.
    pub(crate) page: String,
    /// In the frame of another origin the selector is inside, if any: its
    /// number, and the check of the selector alone.
    pub(crate) frame: Option<(usize, String)>,
}

/// One outcome from the check of the page and, when the selector is in a
/// frame of another origin, the selector's state from the frame's check.
pub(crate) async fn checked(
    page: impl Future<Output = Result<Value, CheckError>>,
    frame: Option<impl Future<Output = Result<Value, CheckError>>>,
) -> Result<Value, CheckError> {
    let mut outcome = page.await?;
    if let Some(frame) = frame {
        let inside = frame.await?;
        for key in ["selector", "matches"] {
            if let Some(value) = inside.get(key) {
                outcome[key] = value.clone();
            }
        }
    }
    Ok(outcome)
}

impl WaitForTool {
    /// The conditions asked for, or why the arguments make no sense.
    fn conditions(&self) -> Result<Vec<Condition>, CallToolError> {
        let quote = crate::util::js::string_literal;
        let state = self.state.unwrap_or_default().name();
        let wanted: Vec<Condition> = [
            self.text
                .as_ref()
                .map(|t| ("text", format!("the text {} to appear", quote(t)))),
            self.text_gone
                .as_ref()
                .map(|t| ("text_gone", format!("the text {} to disappear", quote(t)))),
            self.selector
                .as_ref()
                .map(|s| ("selector", format!("{} to be {state}", quote(s)))),
            self.url
                .as_ref()
                .map(|u| ("url", format!("the URL to contain {}", quote(u)))),
        ]
        .into_iter()
        .flatten()
        .collect();
        let fail = |message: &str| Err(CallToolError::from_message(message));
        if wanted.is_empty() {
            return fail("wait_for needs at least one of 'text', 'text_gone', 'selector' or 'url'");
        }
        if self.state.is_some() && self.selector.is_none() {
            return fail(match self.text.is_some() {
                // An agent waiting for a text to go wrote it so.
                true => {
                    "'state' applies to 'selector', which is missing: to wait for a text to disappear, give it as 'text_gone'"
                }
                false => "'state' applies to 'selector', which is missing",
            });
        }
        Ok(wanted)
    }

    /// How long to wait, or why `timeout_ms` is refused.
    fn timeout(&self) -> Result<Duration, CallToolError> {
        crate::handler::arguments::wait(self.timeout_ms, DEFAULT_TIMEOUT, MAX_TIMEOUT_MS)
            .map_err(CallToolError::from_message)
    }

    /// Checks the arguments (before any browser work).
    pub(crate) fn check_arguments(&self) -> Result<(), CallToolError> {
        self.conditions()?;
        self.timeout()?;
        Ok(())
    }

    /// The JavaScript of one check (shared by every browser), or why the
    /// selector names no element (a frame alone).
    pub(crate) fn checks(&self) -> Result<Checks, CallToolError> {
        use crate::util::js::{WaitConditions, frame_mark, wait_check};
        let selector = self.selector.as_deref();
        let inside = selector.and_then(crate::handler::frames::in_frame);
        if let (Some(inside), Some(selector)) = (&inside, selector) {
            inside.element(selector)?;
        }
        let state = self.state.unwrap_or_default().name();
        let page = WaitConditions {
            text: self.text.as_deref(),
            text_gone: self.text_gone.as_deref(),
            selector: selector.filter(|_| inside.is_none()),
            state,
            url: self.url.as_deref(),
        };
        let frame = WaitConditions {
            text: None,
            text_gone: None,
            selector,
            state,
            url: None,
        };
        // Marked by each check: the frame may show its next page by then, whose
        // elements the selector named no more (it timed out with them shown).
        let marked = |number| format!("({}, {})", frame_mark(number), wait_check(&frame));
        Ok(Checks {
            page: wait_check(&page),
            frame: inside.map(|inside| (inside.frame, marked(inside.frame))),
        })
    }

    /// Runs `check` (one run of [`Self::checks`]) every [`POLL`]
    /// until the conditions hold (the reply) or the timeout passes (an
    /// error naming what is still missing, and what `paused` says of the
    /// debugger, when that holds what was looked at).
    pub(crate) async fn poll<F: Future<Output = Result<Value, CheckError>>>(
        &self,
        mut check: impl FnMut() -> F,
        paused: impl Future<Output = Option<String>>,
    ) -> Result<CallToolResult, CallToolError> {
        let wanted = self.conditions()?;
        let timeout = self.timeout()?;
        let started = tokio::time::Instant::now();
        let mut last = Err("no check finished in time".to_string());
        loop {
            let left = timeout.saturating_sub(started.elapsed());
            match tokio::time::timeout(left, check()).await {
                Ok(Ok(outcome)) if holds(&wanted, &outcome) => {
                    return Ok(waited(&wanted, &outcome, started.elapsed()));
                }
                Ok(Ok(outcome)) => last = Ok(outcome),
                Ok(Err(CheckError::Retry(error))) => last = Err(error),
                Ok(Err(CheckError::Stop(error))) => return Err(error),
                Err(_elapsed) => break,
            }
            let left = timeout.saturating_sub(started.elapsed());
            if left.is_zero() {
                break;
            }
            tokio::time::sleep(POLL.min(left)).await;
        }
        let (elapsed, paused) = (started.elapsed(), paused.await);
        Err(timed_out(&wanted, &last, elapsed, paused))
    }

    pub async fn handle(
        params: CallToolRequestParams,
        handler: &McpHandler,
    ) -> Result<CallToolResult, CallToolError> {
        let args: WaitForTool = crate::handler::parse_args(params)?;
        args.check_arguments()?;
        let checks = args.checks()?;
        let session = handler.session(args.instance_id.clone()).await?;
        let target = session.target(args.tab_id.clone()).await?;
        let entered = Mutex::default();
        let check = || {
            let inside = checks.frame.as_ref();
            let frame = inside.map(|frame| check_in(&target, &session.frames, frame, &entered));
            checked(check(&target, &checks.page), frame)
        };
        // The page, or the frame the selector is inside. On the heap, as few waits ask.
        let paused = Box::pin(async {
            if let Some(page) = target.paused_here().await {
                return Some(debugging::paused_wait("The page", &page));
            }
            let frame = entered.lock().await.frame.clone()?;
            let paused = frame.paused_here().await?;
            Some(debugging::paused_wait("The frame", &paused))
        });
        let waiting = args.poll(check, paused);
        let waited = target.race_interruptions("wait_for", waiting).await;
        let waited = waited
            .unwrap_or_else(|stopped| Err(CallToolError::from_message(stopped.during("wait_for"))));
        // As text: the error type is not `Send` across the await below.
        let error = match waited.map_err(|e| e.to_string()) {
            Ok(reply) => return Ok(reply),
            Err(error) => error,
        };
        let frames = match &checks.frame {
            Some((number, _)) => ids_of(&target, &session.frames, *number),
            None => Vec::new(),
        };
        let error = target.explained(error, &frames).await;
        Err(CallToolError::from_message(error))
    }
}

/// The ids of frame `number` of the page of `target` and of those it is in.
fn ids_of(target: &CdpTarget, tables: &FrameTables, number: usize) -> Vec<String> {
    let chain = |tab| tables.read(tab, |table| table.chain(number));
    let chain = target.tab_target_id().and_then(chain).and_then(Result::ok);
    chain.into_iter().flatten().map(|frame| frame.key).collect()
}

/// How long the frame of a wait may be missing from the page before it is gone:
/// Chrome has none for a moment, as its next page comes in another process.
const SWAP: Duration = Duration::from_secs(1);

/// The frame of another origin a wait looks in, from one check to the next.
#[derive(Default)]
struct Entered {
    /// Where its commands go, until it does not answer one.
    frame: Option<CdpTarget>,
    /// Since when the page has none.
    missing: Option<Instant>,
}

impl Entered {
    /// What `error`, of frame `number` not entered now, does to the wait: it
    /// ends when a snapshot gave no such number (it is not `known`), or the page
    /// has had none for [`SWAP`]. One on its way to a page is not missing.
    fn not_entered(&mut self, (number, known): (usize, bool), error: CallToolError) -> CheckError {
        let why = error.to_string();
        if why != unknown_frame(number).to_string() {
            self.missing = None;
            return CheckError::Retry(why);
        }
        let since = *self.missing.get_or_insert_with(Instant::now);
        match known && since.elapsed() < SWAP {
            true => CheckError::Retry(why),
            false => CheckError::Stop(error),
        }
    }
}

/// One check in a frame of another origin (its number, and the expression),
/// which is `entered` at the first, and again after one it did not answer: its
/// next page may be in another process. One the page does not have ends the
/// wait; one on its way to a page has not come yet.
async fn check_in(
    target: &CdpTarget,
    tables: &FrameTables,
    (number, expression): &(usize, String),
    entered: &Mutex<Entered>,
) -> Result<Value, CheckError> {
    let mut entered = entered.lock().await;
    let frame = match entered.frame.clone() {
        Some(frame) => frame,
        None => {
            let frame = enter_frame(target.clone(), tables, *number).await;
            let known = !ids_of(target, tables, *number).is_empty();
            let frame = frame.map_err(|error| entered.not_entered((*number, known), error))?;
            entered.frame.insert(frame).clone()
        }
    };
    entered.missing = None;
    let outcome = check(&frame, expression).await;
    if matches!(&outcome, Err(CheckError::Retry(why)) if !leaving::tells(why)) {
        entered.frame = None;
    }
    outcome
}

/// One check on Chrome: a failed command is retried (a navigation
/// destroyed the context), an exception ends the wait.
async fn check(target: &CdpTarget, expression: &str) -> Result<Value, CheckError> {
    let params = json!({"expression": expression, "returnByValue": true});
    let reply = target.evaluate_own(params).await;
    let reply =
        reply.map_err(|e| CheckError::Retry(crate::handler::cdp_failure("CDP Error", &e)))?;
    crate::handler::snippet_outcome(reply.result.unwrap_or_default()).map_err(CheckError::Stop)
}

/// Whether `outcome` says every condition holds.
fn holds(wanted: &[Condition], outcome: &Value) -> bool {
    wanted.iter().all(|(key, _)| outcome[key] == json!(true))
}

fn millis(elapsed: Duration) -> u64 {
    u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
}

fn named<'a>(conditions: impl Iterator<Item = &'a Condition>) -> String {
    conditions
        .map(|(_, name)| name.as_str())
        .collect::<Vec<_>>()
        .join(" and ")
}

/// The reply once the conditions hold.
fn waited(wanted: &[Condition], outcome: &Value, elapsed: Duration) -> CallToolResult {
    let ms = millis(elapsed);
    let body = json!({"elapsed_ms": ms, "url": outcome["href"]});
    let body = serde_json::to_string_pretty(&body).unwrap_or_default();
    let first = format!("Waited {ms} ms for {}.", named(wanted.iter()));
    CallToolResult::text_content(vec![format!("{first}\n{body}").into()])
}

/// What a timeout adds when the selector matched several elements and
/// the first was not visible (the check's `matches`): only the first
/// counts, as for the input tools. An agent waited 15 s for a list's
/// `li` while its products showed: the first `li` was an empty ad slot.
fn first_match_note(outcome: &Value) -> String {
    match outcome["matches"].as_u64() {
        Some(count @ 2..) if outcome["selector"] != json!(true) => format!(
            " The selector matches {count} elements and only the first counts, as for the input tools: it has no visible box. Make the selector name the one you want, or use its ref from snapshot."
        ),
        _ => String::new(),
    }
}

/// The error once the timeout passed: what the last check still missed,
/// or why no check answered, and what says that it is `paused`, if it is.
fn timed_out(
    wanted: &[Condition],
    last: &Result<Value, String>,
    elapsed: Duration,
    paused: Option<String>,
) -> CallToolError {
    let ms = millis(elapsed);
    let mut message = match last {
        Ok(outcome) => {
            let missing = named(wanted.iter().filter(|(key, _)| outcome[key] != json!(true)));
            let url = outcome["href"].as_str().unwrap_or("an unknown URL");
            let note = first_match_note(outcome);
            format!("Timed out after {ms} ms waiting for {missing}; the page is at {url}.{note}")
        }
        Err(error) => format!(
            "Timed out after {ms} ms waiting for {}: no check of the page finished ({error}).",
            named(wanted.iter())
        ),
    };
    if let Some(paused) = paused {
        message.push(' ');
        message.push_str(&paused);
    }
    CallToolError::from_message(message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    fn tool(args: Value) -> WaitForTool {
        serde_json::from_value(args).unwrap()
    }

    /// Polls `tool` with `outcomes` in turn, then a page where nothing
    /// holds; the result and how many checks ran.
    async fn run(
        tool: &WaitForTool,
        outcomes: Vec<Result<Value, CheckError>>,
    ) -> (Result<CallToolResult, CallToolError>, usize) {
        let mut queue = VecDeque::from(outcomes);
        let mut checks = 0;
        let nothing = json!({"href": "http://a/login", "text": false, "url": false});
        let check = || {
            checks += 1;
            let next = queue.pop_front().unwrap_or_else(|| Ok(nothing.clone()));
            std::future::ready(next)
        };
        let result = tool.poll(check, std::future::ready(None)).await;
        (result, checks)
    }

    fn text(result: &CallToolResult) -> String {
        crate::handler::cdp_domains::tests::reply_text(result)
    }

    /// ISSUE-2: arguments that cannot be waited for are refused before any
    /// browser work, naming the problem.
    #[test]
    fn senseless_arguments_are_refused() {
        let error = |args: Value| tool(args).check_arguments().unwrap_err().to_string();
        assert!(error(json!({})).contains("at least one of 'text'"));
        assert!(
            error(json!({"text": "a", "state": "hidden"}))
                .contains("'state' applies to 'selector'")
        );
        assert!(
            error(json!({"text": "a", "timeout_ms": 0})).contains("between 1 and 30000, got 0")
        );
        assert!(error(json!({"text": "a", "timeout_ms": 30_001})).contains("got 30001"));
        assert!(
            tool(json!({"selector": "#a", "state": "detached"}))
                .check_arguments()
                .is_ok()
        );
    }

    /// AUD-IN-31: a timeout on a selector matching several elements, the
    /// first of them not visible, says only the first counts; one
    /// matching a single element, or none, says nothing more.
    #[tokio::test]
    async fn a_timeout_on_several_matches_says_only_the_first_counts() {
        // Given a list whose first item has no visible box, of three
        let wait = tool(json!({"selector": "#list li", "timeout_ms": 1}));
        let each_check = |outcome: Value| (0..50).map(|_| Ok(outcome.clone())).collect();
        let three = json!({"href": "http://a/", "selector": false, "matches": 3});
        // When the wait times out
        let (result, _) = run(&wait, each_check(three)).await;
        // Then the error says how many matched and that the first counts
        let error = result.unwrap_err().to_string();
        assert!(
            error.contains("The selector matches 3 elements and only the first counts"),
            "{error}"
        );
        // And a single match says nothing more
        let one = json!({"href": "http://a/", "selector": false, "matches": 1});
        let (result, _) = run(&wait, each_check(one)).await;
        let error = result.unwrap_err().to_string();
        assert!(!error.contains("only the first counts"), "{error}");
    }

    /// AUD-IN-32: 'state' with a text and no selector points to text_gone,
    /// how a text is waited for to disappear.
    #[test]
    fn a_state_given_to_a_text_points_to_text_gone() {
        let error = tool(json!({"text": "Sync in Progress", "state": "hidden"}))
            .check_arguments()
            .unwrap_err()
            .to_string();
        assert!(error.contains("give it as 'text_gone'"), "{error}");
    }

    /// #365: with a selector in a frame of another origin only its state is
    /// checked in the frame: the texts and the URL are the page's, and so
    /// is the URL the reply gives.
    #[tokio::test]
    async fn a_framed_selector_leaves_the_text_and_url_to_the_page() {
        let literals = |text: &str, selector: &str, url: &str| {
            format!(
                "const text = {text}, gone = null, selector = {selector}, state = \"visible\", url = {url};"
            )
        };
        // Given a selector in frame 1, a text and a URL
        let framed = tool(json!({"selector": "f1e5", "text": "Top", "url": "/top"}));
        // Then the page is asked for the last two, and frame 1 for the first
        let checks = framed.checks().unwrap();
        let in_page = literals("\"Top\"", "null", "\"/top\"");
        assert!(checks.page.contains(&in_page), "{}", checks.page);
        let (number, frame) = checks.frame.unwrap();
        assert_eq!(number, 1);
        let in_frame = literals("null", "\"f1e5\"", "null");
        assert!(frame.contains(&in_frame), "{frame}");
        // Marked as frame 1, as its next page is not
        let mark = crate::util::js::frame_mark(1);
        assert!(frame.starts_with(&format!("({mark}, (")), "{frame}");
        // And the outcome is the page's with the frame's selector
        let page = json!({"href": "http://a/top", "text": true, "url": true});
        let inside = json!({"href": "http://b/child", "selector": false, "matches": 2});
        let outcome = checked(
            std::future::ready(Ok(page)),
            Some(std::future::ready(Ok(inside))),
        );
        assert_eq!(
            outcome.await.ok(),
            Some(
                json!({"href": "http://a/top", "text": true, "url": true, "selector": false, "matches": 2})
            )
        );
        // And a selector of the page is checked with the rest, in one check
        let plain = tool(json!({"selector": "#a", "text": "Top"})).checks();
        let plain = plain.unwrap();
        assert!(plain.frame.is_none());
        let whole = literals("\"Top\"", "\"#a\"", "null");
        assert!(plain.page.contains(&whole), "{}", plain.page);
        // And a frame alone names no element
        assert!(tool(json!({"selector": "f1"})).checks().is_err());
    }

    /// The answer to a `Runtime.evaluate` whose value is `value`.
    fn evaluated(value: Value) -> Value {
        json!({"result": {"result": {"type": "object", "value": value}}})
    }

    /// #442: a wait in a frame of another origin whose page is replaced goes on
    /// in the next one, entered again: the handle on the page left answers
    /// nothing. The page may have no such frame for a moment meanwhile; one it
    /// never had ends the wait at once.
    #[tokio::test]
    async fn a_wait_follows_its_frame_to_the_next_page() {
        use crate::handler::cdp_domains::frame_scope::tests::{
            FRAME_WORLD, page_with_a_frame, with_frame_one,
        };
        use crate::handler::cdp_domains::tests::call;
        use std::sync::atomic::{AtomicUsize, Ordering};
        // Given the frame f1, whose page is replaced after the first check
        let mock = page_with_a_frame().await;
        let asked = AtomicUsize::new(0);
        mock.respond_with("Runtime.evaluate", move |params| {
            let code = params["expression"].as_str().unwrap_or_default();
            if params["contextId"] != FRAME_WORLD {
                let iframe = json!({"type": "object", "objectId": "IFRAME"});
                return match params.get("returnByValue") {
                    None => json!({"result": {"result": iframe}}),
                    Some(_) => evaluated(json!({"href": "http://a/"})),
                };
            }
            if !code.contains("const text = ") {
                return evaluated(json!(1));
            }
            let gone = json!({"code": -32000, "message": "Execution context was destroyed."});
            match asked.fetch_add(1, Ordering::SeqCst) {
                0 => evaluated(json!({"href": "http://b/", "selector": false})),
                1 => json!({ "error": gone }),
                _ => evaluated(json!({"href": "http://b/2", "selector": true})),
            }
        });
        // which has none in between
        let looked = AtomicUsize::new(0);
        mock.respond_with("DOM.describeNode", move |_| {
            match looked.fetch_add(1, Ordering::SeqCst) {
                1 => json!({"error": {"code": -32000, "message": "No node found"}}),
                _ => {
                    json!({"node": {"frameId": "FRAME1", "contentDocument": {"backendNodeId": 7}}})
                }
            }
        });
        let handler = with_frame_one(mock).await;
        // When an element of the next page is waited for
        let wait = |selector: &str| json!({"selector": selector, "timeout_ms": 5000});
        let waited = WaitForTool::handle(call("wait_for", wait("f1 >>> #done")), &handler);
        let waited = text(&waited.await.unwrap());
        // Then it is found, the frame looked for until it is there again
        assert!(
            waited.contains("for \"f1 >>> #done\" to be visible"),
            "{waited}"
        );
        assert_eq!(mock.commands_named("DOM.describeNode").len(), 3);
        // And one in a frame that is not there is refused
        let started = std::time::Instant::now();
        let refused = WaitForTool::handle(call("wait_for", wait("f9 >>> #done")), &handler);
        let refused = refused.await.unwrap_err().to_string();
        assert!(refused.starts_with("Frame f9 is not known"), "{refused}");
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    /// #442: a frame is gone once the page has had none for a while, not while
    /// it is on its way to a page, which the wait may have found it on, nor in
    /// the moment its next page comes in another process.
    #[tokio::test(start_paused = true)]
    async fn a_frame_missing_for_a_moment_does_not_end_the_wait() {
        let mut entered = Entered::default();
        let mut ends = |known: bool, error: CallToolError| {
            let error = entered.not_entered((1, known), error);
            matches!(error, CheckError::Stop(_))
        };
        let waits = || CallToolError::from_message("The frame is on its way to http://b/");
        // One no snapshot gave ends the wait at once
        assert!(ends(false, unknown_frame(1)));
        // One on its way for long, then missing, does not
        assert!(!ends(true, waits()));
        tokio::time::advance(3 * SWAP).await;
        assert!(!ends(true, waits()));
        assert!(!ends(true, unknown_frame(1)));
        tokio::time::advance(SWAP / 2).await;
        assert!(!ends(true, unknown_frame(1)));
        // But for one still missing after a while
        tokio::time::advance(SWAP / 2).await;
        assert!(ends(true, unknown_frame(1)));
    }

    /// ISSUE-2: the conditions appear after a few checks: the reply says
    /// what held and how long it took, with the URL.
    #[tokio::test]
    async fn conditions_that_appear_end_the_wait() {
        // Given a text that shows on the third check
        let waiting = tool(json!({"text": "Welcome", "timeout_ms": 2000}));
        let shown = json!({"href": "http://a/home", "text": true});
        let pending = json!({"href": "http://a/login", "text": false});
        let outcomes = vec![Ok(pending.clone()), Ok(pending), Ok(shown)];
        // When the wait runs
        let (result, checks) = run(&waiting, outcomes).await;
        // Then it ends on that check
        let text = text(&result.unwrap());
        assert_eq!(checks, 3);
        assert!(text.starts_with("Waited "), "{text}");
        assert!(
            text.contains(" ms for the text \"Welcome\" to appear.\n"),
            "{text}"
        );
        let body: Value = serde_json::from_str(&text[text.find('{').unwrap()..]).unwrap();
        assert_eq!(body["url"], "http://a/home");
    }

    /// ISSUE-2: conditions that already hold answer on the first check.
    #[tokio::test]
    async fn conditions_already_holding_answer_at_once() {
        let waiting = tool(json!({"selector": "#done", "state": "attached"}));
        let held = json!({"href": "http://a/", "selector": true});
        let (result, checks) = run(&waiting, vec![Ok(held)]).await;
        assert!(result.is_ok());
        assert_eq!(checks, 1);
    }

    /// ISSUE-2: after the timeout the error names only what is still
    /// missing, and where the page is.
    #[tokio::test]
    async fn timeout_names_what_is_missing() {
        // Given a text that never shows on a page already at the URL
        let waiting = tool(json!({"text": "Welcome", "url": "/login", "timeout_ms": 250}));
        let pending = json!({"href": "http://a/login", "text": false, "url": true});
        // When the wait runs out
        let outcomes = std::iter::repeat_with(|| Ok(pending.clone())).take(10);
        let started = std::time::Instant::now();
        let (result, checks) = run(&waiting, outcomes.collect()).await;
        // Then the error names the text only, after about the timeout
        let error = result.unwrap_err().to_string();
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(checks > 1, "checked every {POLL:?}");
        assert!(error.starts_with("Timed out after "), "{error}");
        assert!(
            error.ends_with(
                " ms waiting for the text \"Welcome\" to appear; the page is at http://a/login."
            ),
            "{error}"
        );
    }

    /// #466 (Chrome): a wait on a page that was paused in the debugger before it, or for
    /// an element of a frame of another origin that was, says so once its time passes,
    /// and where. A frame that holds nothing of what is waited for is not named.
    #[tokio::test]
    async fn a_timeout_names_the_pause_of_before() {
        use crate::handler::cdp_domains::frame_scope::tests::{
            page_with_an_out_of_process_frame, with_a_watched_frame,
        };
        use crate::handler::debugging::PauseLocation;
        // Given a page and its frame f1 of another origin
        let mock = page_with_an_out_of_process_frame(Default::default()).await;
        let (handler, frame) = with_a_watched_frame(mock).await;
        let session = handler.session(None).await.unwrap();
        let state = session.debugger_state(None).unwrap();
        let in_frame = Some(frame);
        let at = PauseLocation {
            url: Some("http://a/app.js".into()),
            script_id: None,
            line: 7,
            column: 2,
        };
        let says = "is paused in the debugger at http://a/app.js line 7, column 2 (0-based): its code goes on only once it resumes (resume or step_over).";
        for (thread, selector, held) in [
            (None, "#done", Some("The page")),
            (None, "f1 >>> #done", Some("The page")),
            (in_frame.clone(), "f1 >>> #done", Some("The frame")),
            (in_frame, "#done", None),
        ] {
            // When one of them is paused, and an element waited for
            let mut paused = state.lock().await;
            paused.paused_call_frame_id = Some("c1".into());
            paused.paused_frame.clone_from(&thread);
            paused.paused_at = Some(at.clone());
            drop(paused);
            let wait = json!({"selector": selector, "timeout_ms": 500});
            let wait = crate::handler::cdp_domains::tests::call("wait_for", wait);
            let error = WaitForTool::handle(wait, &handler).await.unwrap_err();
            // Then the timeout names the pause of what it looks at
            let error = error.to_string();
            assert!(error.starts_with("Timed out after "), "{error}");
            match held {
                Some(held) => assert!(error.ends_with(&format!(" {held} {says}")), "{error}"),
                None => assert!(!error.contains("paused"), "{error}"),
            }
        }
    }

    /// ISSUE-2: a check the page did not answer is retried; a check that
    /// cannot succeed (an invalid selector) ends the wait with its error.
    #[tokio::test]
    async fn failed_checks_retry_or_stop() {
        let waiting = tool(json!({"text": "Welcome"}));
        let shown = json!({"href": "http://a/", "text": true});
        let gone = CheckError::Retry("Execution context was destroyed".into());
        let (result, checks) = run(&waiting, vec![Err(gone), Ok(shown)]).await;
        assert!(result.is_ok());
        assert_eq!(checks, 2);
        let invalid = CheckError::Stop(CallToolError::from_message(
            "SyntaxError: '##' is not valid",
        ));
        let (result, checks) = run(&waiting, vec![Err(invalid)]).await;
        assert_eq!(
            result.unwrap_err().to_string(),
            "SyntaxError: '##' is not valid"
        );
        assert_eq!(checks, 1);
    }

    /// ISSUE-2 (Chrome): the tool evaluates the shared check by value and
    /// answers from its outcome.
    #[tokio::test]
    async fn chrome_waits_through_the_shared_check() {
        // Given a page where the text shows
        let mock = crate::handler::cdp_domains::tests::spawn_recording_mock().await;
        let shown = json!({"href": "http://a/", "text": true});
        mock.respond_with(
            "Runtime.evaluate",
            move |_| json!({"result": {"result": {"type": "object", "value": shown.clone()}}}),
        );
        let handler = crate::handler::cdp_domains::tests::mock_handler(mock.http_port);
        // When wait_for runs
        let params =
            crate::handler::cdp_domains::tests::call("wait_for", json!({"text": "Welcome"}));
        let reply = WaitForTool::handle(params, &handler).await.unwrap();
        // Then it answered from the check, sent by value
        assert!(text(&reply).starts_with("Waited "), "{}", text(&reply));
        let sent = &mock.commands_named("Runtime.evaluate")[0].params;
        assert_eq!(sent["returnByValue"], true);
        assert!(
            sent["expression"]
                .as_str()
                .unwrap()
                .contains("const text = \"Welcome\"")
        );
    }
}
