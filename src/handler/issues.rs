//! The problems the browser diagnoses but the console hides or words
//! vaguely: a cookie blocked and why, a CORS or CSP block, mixed content...
//! (ISSUE-60). Chrome reports them as structured issues (the `Audits`
//! domain, its DevTools Issues panel), kept per tab next to the console;
//! Firefox has no such panel, and reports them as security messages of
//! its console, read as issues here. `get_issues` lists them.

use crate::handler::cdp_domains::cdp_target::CdpTarget;
use crate::handler::cdp_domains::log::{ConsoleMessage, LogState};
use crate::handler::cdp_domains::own_world;
use crate::util::js::NATIVE;
use crate::util::outline::{ELEMENT_LOCATORS, element_helpers};
use rust_mcp_sdk::{
    macros,
    schema::{CallToolError, CallToolRequestParams, CallToolResult},
};
use serde_json::{Value, json};

/// Most issues a tab keeps (the oldest are forgotten).
pub(crate) const MAX_ISSUES: usize = 200;

/// Longest summary of an issue (characters).
const SUMMARY_MAX_CHARS: usize = 300;

/// Most distinct reports of one issue told apart from repeats, the last ones:
/// Chrome sends those of a page's forms again, up to 100 at a time.
const MAX_REPORTS: usize = 1000;

/// Most elements listed for one issue.
const MAX_ELEMENTS: usize = 10;

/// Most nodes kept for one issue: a page that draws its fields anew gives a
/// node each time, and those of before are not in the page any more (#467).
const MAX_NODES: usize = 50;

/// An element an issue is about.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Node {
    /// Chrome's backend node id.
    id: u64,
    /// The page the tab showed as it was reported, by the unique id Chrome gives
    /// its main frame's JavaScript context (`None` before that came): another page
    /// may come in another process, which numbers its nodes from 1 again. Of a page
    /// the tab goes back to, Chrome reports the issues again before its commit, but
    /// after that context, which is the one it had.
    page: Option<String>,
}

/// One problem the browser reported, folded with its other reports.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub(crate) struct Issue {
    /// Chrome's issue code (`CookieIssue`, `CorsIssue`...).
    pub(crate) code: String,
    /// What it is, in words, for the common Chrome codes (ISSUE-85).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) title: Option<String>,
    /// What it says, on one line.
    pub(crate) summary: String,
    /// The resource it is about, when it names one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) url: Option<String>,
    /// The browser's own details (Chrome's `*IssueDetails`; Firefox's text),
    /// of its last report: one of an earlier page names a request of that one.
    pub(crate) details: Value,
    /// How many distinct reports it has (on Chrome, a report sent again
    /// with the same details is not counted).
    pub(crate) count: u32,
    /// The elements of the page it is about (`ref`, `selector`, `snippet`),
    /// resolved when listed (Chrome, the tab's own issues).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) elements: Vec<Value>,
    /// Whether the page has more of them than `elements` lists.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(crate) more_elements: bool,
    /// Those elements as they were reported, at most [`MAX_NODES`].
    #[serde(skip)]
    nodes: Vec<Node>,
    /// The id of the request its last reports are about (Chrome), and how many they
    /// are.
    #[serde(skip)]
    request: Option<(String, u32)>,
    /// The details of its last reports (Chrome), [`hashed`], at most
    /// [`MAX_REPORTS`]: one seen already is Chrome sending it again, not
    /// another occurrence (ISSUE-85).
    #[serde(skip)]
    reports: std::collections::VecDeque<u64>,
}

/// The hash of `value`, for what is only compared.
fn hashed(value: impl std::hash::Hash) -> u64 {
    use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
    BuildHasherDefault::<DefaultHasher>::default().hash_one(value)
}

impl Issue {
    /// `[code] title: summary @ url [xN]`, then the elements it is about.
    fn line(&self) -> String {
        let at = self
            .url
            .as_deref()
            .map(|url| format!(" @ {url}"))
            .unwrap_or_default();
        let times = match self.count {
            0 | 1 => String::new(),
            n => format!(" [x{n}]"),
        };
        let title = self
            .title
            .as_deref()
            .map(|title| format!("{title}: "))
            .unwrap_or_default();
        let line = format!("[{}] {title}{}{at}{times}", self.code, self.summary);
        match self.elements.is_empty() {
            true => line,
            false => format!("{line}\n    elements: {}", self.element_list()),
        }
    }

    /// `selector [ref=eN], ...`, `and more` after them when the page has; an
    /// element without a selector (in a frame of another origin) by its
    /// opening tag.
    fn element_list(&self) -> String {
        let named = self.elements.iter().map(|element| {
            let text = |key: &str| element[key].as_str();
            let selector = text("selector").or(text("snippet")).unwrap_or("?");
            match element["ref"].as_str() {
                Some(r) => format!("{selector} [ref={r}]"),
                None => selector.to_string(),
            }
        });
        let more = self.more_elements.then(|| "and more".to_string());
        named.chain(more).collect::<Vec<_>>().join(", ")
    }

    /// Folds `other`, an issue with the same code, summary and URL: counted
    /// unless it is a report seen already, and its elements added.
    fn fold(&mut self, other: Issue) {
        let mut fresh = other.reports.is_empty();
        for report in other.reports {
            let seen = self.reports.iter().position(|seen| *seen == report);
            fresh |= seen.is_none();
            if let Some(seen) = seen {
                self.reports.remove(seen);
            }
            self.reports.push_back(report);
            if self.reports.len() > MAX_REPORTS {
                self.reports.pop_front();
            }
        }
        if fresh {
            self.count = self.count.saturating_add(other.count);
        }
        match (&mut self.request, other.request) {
            (Some((id, times)), Some((same, _))) if *id == same => *times += u32::from(fresh),
            (request, last) => *request = last,
        }
        self.details = other.details;
        for node in other.nodes {
            // One sent again is of a page gone back to, whose elements those of
            // another one may have taken the place of: it takes none of its own.
            if fresh || self.nodes.iter().any(|kept| kept.page != node.page) {
                self.add_node(node);
            }
        }
    }

    /// Whether `other` is a report of the same problem.
    fn is_same(&self, other: &Issue) -> bool {
        self.code == other.code && self.summary == other.summary && self.url == other.url
    }

    /// Forgets its nodes: they are of a frame in a process of its own, where
    /// its ids are another's (ISSUE-85).
    pub(crate) fn forget_nodes(&mut self) {
        self.nodes.clear();
    }

    /// Whether it has nodes to name.
    #[cfg(test)]
    pub(crate) fn names_elements(&self) -> bool {
        !self.nodes.is_empty()
    }

    /// Keeps `node`, past [`MAX_NODES`] in the place of the oldest one of
    /// another page, else of the oldest after the first ones of this page,
    /// which are listed first: of the first ones alone, none was in the page
    /// any more once it was loaded again some times (#467).
    fn add_node(&mut self, node: Node) {
        if self.nodes.contains(&node) {
            return;
        }
        if self.nodes.len() >= MAX_NODES {
            let earlier = self.nodes.iter().position(|kept| kept.page != node.page);
            self.nodes.remove(earlier.unwrap_or(MAX_ELEMENTS));
        }
        self.nodes.push(node);
    }
}

/// The issue of a Chrome `Audits.issueAdded` (its `params`): its code and
/// its one `*IssueDetails` object.
pub(crate) fn from_chrome(params: &Value) -> Option<Issue> {
    let issue = params.get("issue")?;
    let code = issue.get("code")?.as_str()?.to_string();
    let details = issue
        .get("details")
        .and_then(Value::as_object)
        .and_then(|details| details.values().next())
        .cloned()
        .unwrap_or(Value::Null);
    let (summary, url) = summarize(&code, &details);
    let summary = crate::util::text::capped(&summary, SUMMARY_MAX_CHARS);
    let ids = ["/violatingNodeId", "/nodeId"]
        .iter()
        .filter_map(|pointer| details.pointer(pointer).and_then(Value::as_u64));
    let nodes = ids.take(1).map(|id| Node { id, page: None }).collect();
    let request = text_at(&details, "/request/requestId").map(|id| (id.to_string(), 1));
    Some(Issue {
        title: title(&code, &details).map(str::to_string),
        summary,
        url,
        reports: [hashed(details.to_string())].into(),
        details,
        count: 1,
        nodes,
        request,
        code,
        ..Default::default()
    })
}

/// What an issue of `code` is, in words, for the common codes (a
/// `GenericIssue` by its `errorType`).
fn title(code: &str, details: &Value) -> Option<&'static str> {
    if code == "GenericIssue" {
        return form_title(text_at(details, "/errorType")?);
    }
    Some(match code {
        "CookieIssue" => "A cookie was blocked or warned",
        "CorsIssue" => "A cross-origin request was blocked (CORS)",
        "ContentSecurityPolicyIssue" => "The Content Security Policy blocked something",
        "MixedContentIssue" => "An insecure (http) resource on a secure page",
        "DeprecationIssue" => "A deprecated feature was used",
        "LowTextContrastIssue" => "Text contrast is too low",
        "QuirksModeIssue" => "The page renders in quirks mode (no <!doctype html>)",
        "HeavyAdIssue" => "An ad used too many resources and was removed",
        "SharedArrayBufferIssue" => "SharedArrayBuffer needs cross-origin isolation",
        "BlockedByResponseIssue" => "A resource was blocked by its response headers",
        _ => return None,
    })
}

/// What a `GenericIssue` of `kind` (its `errorType`) is, for the form ones.
fn form_title(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "FormEmptyIdAndNameAttributesForInputError" => "A form field has neither an id nor a name",
        "FormDuplicateIdForInputError" => "Form fields share an id",
        "FormLabelForMatchesNonExistingIdError" => "A <label for> names no element",
        "FormLabelForNameError" => "A <label for> names a field's name instead of its id",
        "FormInputWithNoLabelError" => "A form field has no label",
        "FormLabelHasNeitherForNorNestedInputError" => "A <label> has no for and no field inside",
        "FormAriaLabelledByToNonExistingIdError" => "aria-labelledby names no element",
        "FormAutocompleteAttributeEmptyError" => "An autocomplete attribute is empty",
        "FormInputHasWrongButWellIntendedAutocompleteValueError" => {
            "An autocomplete value is misspelled"
        }
        "FormInputAssignedAutocompleteValueToIdOrNameAttributeError" => {
            "An autocomplete value is in the field's id or name instead"
        }
        _ => return None,
    })
}

/// What an issue of `code` with `details` says, and the resource it is
/// about: the common codes by hand, the others by their short fields.
fn summarize(code: &str, details: &Value) -> (String, Option<String>) {
    match code {
        "CookieIssue" => cookie_summary(details),
        "CorsIssue" => {
            let error = text_at(details, "/corsErrorStatus/corsError").unwrap_or("CORS error");
            let summary = match text_at(details, "/corsErrorStatus/failedParameter") {
                Some(parameter) => format!("{error} ({parameter})"),
                None => error.to_string(),
            };
            (summary, owned(text_at(details, "/request/url")))
        }
        "ContentSecurityPolicyIssue" => {
            let directive = text_at(details, "/violatedDirective").unwrap_or("a directive");
            let report = match details["isReportOnly"].as_bool() {
                Some(true) => " (report only)",
                _ => "",
            };
            let blocked = text_at(details, "/blockedURL");
            let url = blocked.or(text_at(details, "/sourceCodeLocation/url"));
            (format!("{directive} blocked it{report}"), owned(url))
        }
        "MixedContentIssue" => {
            let status = text_at(details, "/resolutionStatus").unwrap_or("mixed content");
            let kind = text_at(details, "/resourceType").map(|k| format!(" {k}"));
            let summary = format!("{status}{}", kind.unwrap_or_default());
            (summary, owned(text_at(details, "/insecureURL")))
        }
        _ => generic_summary(details),
    }
}

/// The non-empty text at `pointer` in `details`.
fn text_at<'a>(details: &'a Value, pointer: &str) -> Option<&'a str> {
    details
        .pointer(pointer)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

fn owned(text: Option<&str>) -> Option<String> {
    text.map(str::to_string)
}

/// A `CookieIssue`: its exclusion and warning reasons, the operation and
/// the cookie, and the URL it was set or read for.
fn cookie_summary(details: &Value) -> (String, Option<String>) {
    let reasons: Vec<&str> = ["/cookieExclusionReasons", "/cookieWarningReasons"]
        .iter()
        .filter_map(|p| details.pointer(p).and_then(Value::as_array))
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let cookie = text_at(details, "/cookie/name")
        .or(text_at(details, "/rawCookieLine"))
        .unwrap_or("?");
    let operation = text_at(details, "/operation").unwrap_or("cookie");
    let url = text_at(details, "/cookieUrl").or(text_at(details, "/request/url"));
    let summary = format!("{}: {operation} cookie \"{cookie}\"", reasons.join(", "));
    (summary, owned(url))
}

/// Most short fields a summary of an issue of another code lists.
const GENERIC_FIELDS: usize = 3;

/// An issue of another code: its first short text fields (not ids, not
/// URLs) and its first URL.
fn generic_summary(details: &Value) -> (String, Option<String>) {
    let mut leaves = Vec::new();
    collect_leaves(details, "", &mut leaves, 0);
    let is_url = |key: &str| key.to_ascii_lowercase().ends_with("url");
    let url = leaves
        .iter()
        .find(|(key, _)| is_url(key))
        .map(|(_, v)| v.clone());
    let words: Vec<String> = leaves
        .into_iter()
        .filter(|(key, value)| {
            let id = key.ends_with("Id") || key.ends_with("id");
            !id && !is_url(key) && value.len() <= 80
        })
        .take(GENERIC_FIELDS)
        .map(|(_, value)| value)
        .collect();
    (words.join(", "), url)
}

/// The text leaves of `value` (two levels deep), with their keys.
fn collect_leaves(value: &Value, key: &str, out: &mut Vec<(String, String)>, depth: u32) {
    match value {
        Value::String(text) if !text.is_empty() => out.push((key.to_string(), text.clone())),
        Value::Object(fields) if depth <= 2 => {
            for (name, field) in fields {
                collect_leaves(field, name, out, depth + 1);
            }
        }
        Value::Array(items) if depth <= 2 => {
            for item in items {
                collect_leaves(item, key, out, depth + 1);
            }
        }
        _ => {}
    }
}

/// The issue a Firefox console message reports, if it is one of its
/// security messages (cookies, CSP, mixed content, CORS); a message BiDi
/// reports without a stack (`other`) only when it reads as one.
pub(crate) fn from_firefox(message: &ConsoleMessage) -> Option<Issue> {
    if !matches!(message.source.as_str(), "security" | "other") {
        return None;
    }
    let text = message.text.as_str();
    let lower = text.to_lowercase();
    let code = if lower.starts_with("cookie") {
        "CookieIssue"
    } else if lower.starts_with("content-security-policy")
        || lower.contains("content security policy")
    {
        "ContentSecurityPolicyIssue"
    } else if lower.starts_with("cross-origin request blocked") {
        "CorsIssue"
    } else if lower.contains("mixed") && lower.contains("content") {
        "MixedContentIssue"
    } else if message.source == "other" && lower.contains("deprecated") {
        // Firefox's own deprecation warnings (not the page's console).
        "DeprecationIssue"
    } else if message.source == "security" {
        "SecurityIssue"
    } else {
        return None;
    };
    Some(Issue {
        code: code.to_string(),
        summary: crate::util::text::capped(text, SUMMARY_MAX_CHARS),
        url: message.url.clone(),
        details: json!({"level": message.level, "text": text}),
        count: 1,
        ..Default::default()
    })
}

/// The issues kept for a tab.
#[derive(Debug, Default)]
pub(crate) struct IssueBuffer {
    issues: std::collections::VecDeque<Issue>,
    /// The page the tab shows (see [`Node::page`]).
    page: Option<String>,
    /// How many the tab left out for newer ones, past [`MAX_ISSUES`], since a
    /// `clear` told it or it moved to the site it is at.
    left_out: u64,
    /// Those reported since Chrome cleared the contexts of the page before, until
    /// the one that comes commits: of a page the tab goes back to they come before
    /// that, and are its own.
    coming: Option<Box<IssueBuffer>>,
    /// The id of the request of the document that commits: what its response has
    /// wrong (a cookie that is blocked) is reported before that, as the page left is
    /// still the tab's.
    document: Option<String>,
}

impl IssueBuffer {
    /// Keeps `issue`, which the page shown reported, folding it into an equal
    /// one kept before.
    pub(crate) fn push(&mut self, mut issue: Issue) {
        if let Some(coming) = &mut self.coming {
            coming.push(issue.clone());
        }
        for node in &mut issue.nodes {
            node.page.clone_from(&self.page);
            // Another process gives its nodes the same ids.
            let of_this_page = |report: &mut u64| *report = hashed((*report, &self.page));
            issue.reports.iter_mut().for_each(of_this_page);
        }
        if let Some(kept) = self.issues.iter_mut().find(|kept| kept.is_same(&issue)) {
            kept.fold(issue);
            return;
        }
        self.issues.push_back(issue);
        self.leave_out();
    }

    /// Leaves out the oldest ones past [`MAX_ISSUES`].
    fn leave_out(&mut self) {
        while self.issues.len() > MAX_ISSUES {
            self.issues.pop_front();
            self.left_out += 1;
        }
    }

    /// Notes that another page comes, a new one or one the tab goes back to,
    /// which [`Self::note_page`] tells.
    pub(crate) fn note_coming(&mut self) {
        self.page = None;
        self.coming = Some(Box::default());
    }

    /// Notes that the tab shows `page` (see [`Node::page`]).
    pub(crate) fn note_page(&mut self, page: &str) {
        self.page = Some(page.to_string());
        if let Some(coming) = &mut self.coming {
            coming.note_page(page);
        }
    }

    /// Notes that the document that commits is that of `request`.
    pub(crate) fn note_document(&mut self, request: Option<&str>) {
        self.document = request.map(str::to_string);
    }

    /// Notes that the page that came has committed. One of another site has its
    /// own issues alone.
    pub(crate) fn note_commit(&mut self, another_site: bool) {
        let (coming, document) = (self.coming.take(), self.document.take());
        if !another_site {
            return;
        }
        let before = std::mem::take(&mut self.issues);
        *self = coming.map(|coming| *coming).unwrap_or_default();
        for mut issue in before.into_iter().rev() {
            match &issue.request {
                Some((request, times)) if Some(request) == document.as_ref() => {
                    issue.count = *times;
                }
                _ => continue,
            }
            match self.issues.iter_mut().find(|kept| kept.is_same(&issue)) {
                Some(kept) => *kept = issue,
                None => self.issues.push_front(issue),
            }
        }
        self.leave_out();
    }

    /// The issues, oldest first, each with the elements that the page shown
    /// reported.
    pub(crate) fn list(&self) -> Vec<Issue> {
        let mut issues: Vec<Issue> = self.issues.iter().cloned().collect();
        for issue in &mut issues {
            issue.nodes.retain(|node| node.page == self.page);
        }
        issues
    }

    /// What a reply says of the issues it left out.
    fn note(&self) -> Option<String> {
        left_out_note(self.left_out, "issue(s)")
    }

    /// Forgets the issues `code` matches (every one without a code), which a
    /// reply listed.
    pub(crate) fn clear(&mut self, code: Option<&str>) {
        self.issues.retain(|issue| !code_matches(code, &issue.code));
        self.left_out = 0;
        if let Some(coming) = &mut self.coming {
            coming.clear(code);
        }
    }
}

/// What a reply says of the `count` older issues, or reports of one (`what`),
/// that a tab left out.
fn left_out_note(count: u64, what: &str) -> Option<String> {
    let kept = format!("the newest {MAX_ISSUES}");
    crate::util::bounded::left_out(count, what, &kept)
}

/// What a reply says of the messages read as issues that a Firefox tab left
/// out, which [`firefox_issues`] forgets with `clear`.
pub(crate) fn firefox_note(log: &LogState) -> Option<String> {
    left_out_note(log.issues_left_out, "report(s)")
}

/// Whether issue code `code` is the one `filter` asks for (a
/// case-insensitive substring; every code without a filter).
fn code_matches(filter: Option<&str>, code: &str) -> bool {
    filter.is_none_or(|filter| code.to_lowercase().contains(&filter.to_lowercase()))
}

#[macros::mcp_tool(
    name = "get_issues",
    description = "Lists the problems the browser diagnosed in the tab that the console hides or words vaguely: blocked cookies, CORS and Content-Security-Policy blocks, mixed content, deprecations, and on Chrome every code of its DevTools Issues panel. One line each, oldest first, with the elements involved as refs. For console messages use get_console_logs."
)]
#[derive(Debug, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema)]
pub struct GetIssuesTool {
    /// Default: 'default'.
    pub instance_id: Option<String>,
    /// Default: the active tab.
    pub tab_id: Option<String>,
    /// Only the issues whose code contains this (case-insensitive), e.g. 'Cookie'.
    pub code: Option<String>,
    /// The browser's details of each issue, as JSON. Default: false.
    pub include_details: Option<bool>,
    /// Remove the returned issues. Default: false.
    pub clear: Option<bool>,
}

impl GetIssuesTool {
    /// The reply listing `issues` (filtered already), with `notes` last.
    pub(crate) fn reply(&self, issues: &[Issue], notes: &[String]) -> CallToolResult {
        let text = if self.include_details == Some(true) {
            let mut body = json!({"issues": issues});
            if !notes.is_empty() {
                body["notes"] = json!(notes);
            }
            serde_json::to_string_pretty(&body).unwrap_or_default()
        } else {
            let mut lines = vec![match issues.len() {
                0 => "0 issue(s): the browser diagnosed no problem in this tab.".to_string(),
                n => format!("{n} issue(s), oldest first:"),
            }];
            lines.extend(issues.iter().map(Issue::line));
            lines.extend(notes.iter().map(|note| format!("Note: {note}")));
            lines.join("\n")
        };
        CallToolResult::text_content(vec![text.into()])
    }

    /// `get_issues` on a Chrome instance: the tab's `Audits` issues.
    pub async fn handle(
        params: CallToolRequestParams,
        handler: &crate::handler::McpHandler,
    ) -> Result<CallToolResult, CallToolError> {
        let args: Self = crate::handler::parse_args(params)?;
        let session = handler.session(args.instance_id.clone()).await?;
        // Connected first (Audits.enable replays the page's issues).
        let first = !session.is_connected().await;
        let target = session.target(args.tab_id.clone()).await?;
        if first {
            session.settle_replayed_events().await;
        }
        let log = session.log_state(args.tab_id.clone())?;
        let code = args.code.as_deref();
        let (mut issues, note) = {
            let mut log = log.lock().await;
            let listed = (log.issues.list(), log.issues.note());
            if args.clear == Some(true) {
                log.issues.clear(code);
            }
            listed
        };
        issues.retain(|issue| code_matches(code, &issue.code));
        let key = target.page_tab().map(|tab| tab.target_id().to_string());
        let refs = crate::handler::frames::TabRefs::page(&session.frames, key.as_deref());
        resolve_elements(&target, refs, &mut issues).await;
        let notes: Vec<String> = note.into_iter().collect();
        Ok(args.reply(&issues, &notes))
    }
}

/// Most elements `get_issues` lists in one reply, shared among its issues: at
/// least one of each all the same.
const MAX_LISTED: usize = 100;

/// What the object group of the elements one `get_issues` call resolves is
/// named after: each call has its own, released after it (#275).
const LOCATE_GROUP: &str = "browser-control-mcp-issues";

/// Fills the elements of `issues` that are in the page of `target` from their
/// backend node ids: their ref, selector and opening tag, as `audit_page` gives
/// them, their refs numbered as `refs` says. A node that is gone with its
/// document no longer resolves (ISSUE-85), and one that the page took out of it
/// is not in the page: neither takes the place of one that is (#467).
async fn resolve_elements(
    target: &CdpTarget,
    refs: crate::handler::frames::TabRefs<'_>,
    issues: &mut [Issue],
) {
    let mut waiting = issues.iter().filter(|i| !i.nodes.is_empty()).count();
    if waiting == 0 {
        return;
    }
    let locate = own_world::outgoing(&locate_function(refs.floor()));
    let tag = own_world::named(TAG_FUNCTION);
    let group = crate::handler::cdp_domains::object_group::unique(LOCATE_GROUP);
    let world = target.own_world().await;
    let mut left = MAX_LISTED;
    for issue in issues.iter_mut().filter(|i| !i.nodes.is_empty()) {
        // What the issues before did not take is the others'.
        let most = (left / waiting).clamp(1, MAX_ELEMENTS);
        waiting -= 1;
        for (object, ours) in handles((target, world), &issue.nodes, &group).await {
            let function = if ours { &locate } else { &tag };
            let Some(mut element) = located(target, &object, function).await else {
                continue;
            };
            refs.saw(&element);
            if issue.elements.len() == most {
                issue.more_elements = true;
                break;
            }
            if let Some(fields) = element.as_object_mut() {
                fields.remove("refs");
            }
            issue.elements.push(element);
        }
        left = left.saturating_sub(issue.elements.len());
    }
    let release = json!({ "objectGroup": group });
    target.queue_raw_command("Runtime.releaseObjectGroup", release);
}

/// The page function `get_issues` runs on an element (`this`), numbering
/// new refs above `floor`: `{ref, selector, snippet, refs}`, or `null` for one
/// that is not in the page, nor in an iframe of it, any more. An element of
/// a same-origin iframe runs in the iframe's window, whose own map
/// numbered its ref (`e3` named an element of the page, #272): the helpers
/// keep it in the map of the page above it instead (`window` there), as
/// `snapshot` does, and its selector runs from there through each
/// `<iframe>` (`iframe >>> label`). Up a frame of another origin no page
/// is reached: such an element has no ref or selector, only its tag.
pub(crate) fn locate_function(floor: u64) -> String {
    let helpers = element_helpers(floor);
    format!(
        "function() {{ if (this.nodeType !== 1 || !this.isConnected) return null; {NATIVE} \
         const frames = []; let view = viewOf(this); if (!view) return null; \
         for (let n = 0; n < 32; n++) {{ let frame = null; try {{ frame = view.frameElement; }} catch (e) {{}} \
           if (!frame) break; frames.unshift(frame); view = viewOf(frame); }} \
         const window = view; {helpers} {ELEMENT_LOCATORS} \
         if (view !== view.top) return {{ ref: null, selector: null, snippet: snippetOf(this) }}; \
         return {{ ref: refOf(this), selector: frames.concat(this).map(selectorOf).join(' >>> '), snippet: snippetOf(this), refs: refCount() }}; }}"
    )
}

/// The page function `get_issues` runs on an element (`this`) of a frame of another
/// origin: its opening tag, or `null` when it is not in the frame any more. It runs
/// among the scripts of that frame ([`handle`]), and names nothing that they may have
/// their own of (`js::builtins`).
pub(crate) const TAG_FUNCTION: &str = concat!(
    "function() { ",
    crate::util::js::native!(),
    crate::util::js::slice_text!(),
    crate::util::outline::opening_tag!(),
    " if (native(this, 'nodeType') !== 1 || !native(this, 'isConnected')) return null; \
     return { ref: null, selector: null, snippet: snippetOf(this) }; }"
);

/// The [`handle`]s of `nodes`, in their order, but for those that are gone: asked
/// for at once, as most may be.
async fn handles(
    (target, world): (&CdpTarget, Option<u64>),
    nodes: &[Node],
    group: &str,
) -> Vec<(String, bool)> {
    let mut asked = tokio::task::JoinSet::new();
    for (at, node) in nodes.iter().enumerate() {
        let (target, node, group) = (target.clone(), node.id, group.to_string());
        asked.spawn(async move { Some((at, handle((&target, world), node, &group).await?)) });
    }
    let mut handles = std::collections::BTreeMap::new();
    while let Some(answered) = asked.join_next().await {
        handles.extend(answered.ok().flatten());
    }
    handles.into_values().collect()
}

/// The handle of backend node `node`, held in `group`, if Chrome still has the
/// node, and whether it is where the refs of the page of `target` are kept: in
/// `world`, the server's there, unless the page has none. On a node of a frame of
/// another origin Chrome gives that one no handle, and the one it has is among the
/// scripts of its own page.
async fn handle(
    (target, world): (&CdpTarget, Option<u64>),
    node: u64,
    group: &str,
) -> Option<(String, bool)> {
    let in_its_own = json!({"backendNodeId": node, "objectGroup": group});
    let in_world = world.map(|world| {
        let mut resolve = in_its_own.clone();
        resolve["executionContextId"] = json!(world);
        (resolve, true)
    });
    let in_its_own = (in_its_own, world.is_none());
    for (resolve, ours) in in_world.into_iter().chain([in_its_own]) {
        let resolved = target.send_raw_command("DOM.resolveNode", resolve).await;
        let object = resolved.ok().and_then(|reply| reply.result);
        if let Some(id) = object.and_then(|o| o["object"]["objectId"].as_str().map(str::to_string))
        {
            return Some((id, ours));
        }
    }
    None
}

/// The element `object` located by `locate` (`{ref, selector, snippet}`), if
/// it is in the page.
async fn located(target: &CdpTarget, object: &str, locate: &str) -> Option<Value> {
    // `silent`: what it reads may be the page's to throw at (#460)
    let call = json!({"objectId": object, "functionDeclaration": locate,
        "returnByValue": true, "silent": true});
    let reply = target
        .send_raw_command("Runtime.callFunctionOn", call)
        .await;
    let value = reply.ok()?.result?["result"]["value"].clone();
    value.is_object().then_some(value)
}

/// The issues of a Firefox tab (the messages of `log` read as issues, kept
/// apart from its console: `LogState::issue_messages`), folded, after its
/// last `clear`; `clear` moves that mark past them.
pub(crate) fn firefox_issues(args: &GetIssuesTool, log: &mut LogState) -> Vec<Issue> {
    let code = args.code.as_deref();
    let mut folded = IssueBuffer::default();
    let mut returned: std::collections::BTreeMap<String, f64> = Default::default();
    for message in &log.issue_messages {
        let Some(issue) = from_firefox(message).filter(|i| code_matches(code, &i.code)) else {
            continue;
        };
        // Up to the millisecond of the last one returned: the other feed's
        // copy of it, coming later, is stamped in that one (#288).
        let cleared = log.issues_cleared_at.get(&issue.code);
        if cleared.is_some_and(|at| message.timestamp.floor() <= at.floor()) {
            continue;
        }
        let last = returned
            .entry(issue.code.clone())
            .or_insert(message.timestamp);
        *last = last.max(message.timestamp);
        folded.push(issue);
    }
    if args.clear == Some(true) {
        log.issues_left_out = 0;
        log.issues_cleared_at.extend(returned);
        let marks = &log.issues_cleared_at;
        log.issue_messages.retain(|message| {
            from_firefox(message).is_some_and(|issue| {
                marks
                    .get(&issue.code)
                    .is_none_or(|at| message.timestamp.floor() > at.floor())
            })
        });
    }
    folded.list()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::cdp_domains::log::Channel;

    fn text_of(reply: &CallToolResult) -> String {
        match &reply.content[0] {
            rust_mcp_sdk::schema::ContentBlock::TextContent(t) => t.text.clone(),
            _ => String::new(),
        }
    }

    /// ISSUE-60 (Chrome): the common issues are summarized by what they
    /// say (the cookie's reasons and operation, the CORS error, the CSP
    /// directive), with the resource they are about; another code by its
    /// short fields; the details are kept.
    #[test]
    fn chrome_issues_are_summarized() {
        let issue = |code: &str, details: Value| {
            from_chrome(&json!({"issue": {"code": code, "details": details}})).unwrap()
        };
        let cookie = issue(
            "CookieIssue",
            json!({"cookieIssueDetails": {"cookie": {"domain": "a", "name": "srv", "path": "/"},
            "cookieExclusionReasons": ["ExcludeSameSiteNoneInsecure"], "cookieWarningReasons": [], "cookieUrl": "http://a/x", "operation": "SetCookie"}}),
        );
        assert_eq!(
            cookie.line(),
            "[CookieIssue] A cookie was blocked or warned: ExcludeSameSiteNoneInsecure: SetCookie cookie \"srv\" @ http://a/x"
        );
        assert_eq!(cookie.details["cookie"]["name"], "srv");
        let cors = issue(
            "CorsIssue",
            json!({"corsIssueDetails": {"corsErrorStatus": {"corsError": "MissingAllowOriginHeader", "failedParameter": ""},
            "request": {"requestId": "1.4", "url": "http://b/api"}, "isWarning": false}}),
        );
        assert_eq!(
            cors.line(),
            "[CorsIssue] A cross-origin request was blocked (CORS): MissingAllowOriginHeader @ http://b/api"
        );
        let csp = issue(
            "ContentSecurityPolicyIssue",
            json!({"contentSecurityPolicyIssueDetails": {"blockedURL": "http://a/img",
            "violatedDirective": "img-src", "isReportOnly": true, "sourceCodeLocation": {"url": "http://a/", "lineNumber": -1}}}),
        );
        assert_eq!(
            csp.line(),
            "[ContentSecurityPolicyIssue] The Content Security Policy blocked something: img-src blocked it (report only) @ http://a/img"
        );
        let mixed = issue(
            "MixedContentIssue",
            json!({"mixedContentIssueDetails": {"resolutionStatus": "MixedContentBlocked",
            "resourceType": "Image", "insecureURL": "http://a/i.png", "mainResourceURL": "https://a/"}}),
        );
        assert_eq!(
            mixed.line(),
            "[MixedContentIssue] An insecure (http) resource on a secure page: MixedContentBlocked Image @ http://a/i.png"
        );
    }

    /// ISSUE-60 (Chrome): an issue of another code is summarized by its
    /// short fields and first URL; one without a code is no issue.
    #[test]
    fn other_chrome_issues_are_summarized() {
        let issue = |code: &str, details: Value| {
            from_chrome(&json!({"issue": {"code": code, "details": details}})).unwrap()
        };
        let other = issue(
            "DeprecationIssue",
            json!({"deprecationIssueDetails": {"type": "UnloadHandler", "affectedFrame": {"frameId": "F"},
            "sourceCodeLocation": {"url": "http://a/app.js", "lineNumber": 3}}}),
        );
        assert_eq!(
            other.line(),
            "[DeprecationIssue] A deprecated feature was used: UnloadHandler @ http://a/app.js"
        );
        assert!(from_chrome(&json!({"issue": {}})).is_none());
    }

    /// ISSUE-60: an issue reported again is folded into the first; the
    /// buffer is bounded; `clear` with a code forgets only those.
    #[test]
    fn issues_are_folded_and_bounded() {
        let issue = |code: &str, summary: &str| Issue {
            code: code.into(),
            summary: summary.into(),
            url: None,
            details: Value::Null,
            count: 1,
            ..Default::default()
        };
        let mut buffer = IssueBuffer::default();
        buffer.push(issue("CookieIssue", "a"));
        buffer.push(issue("CookieIssue", "a"));
        buffer.push(issue("CorsIssue", "b"));
        let kept = buffer.list();
        assert_eq!((kept.len(), kept[0].count), (2, 2));
        assert_eq!(kept[0].line(), "[CookieIssue] a [x2]");
        for n in 0..MAX_ISSUES {
            buffer.push(issue("X", &n.to_string()));
        }
        assert_eq!(buffer.list().len(), MAX_ISSUES);
        buffer.clear(Some("x"));
        assert!(buffer.list().is_empty());
    }

    /// A Firefox console message of `source`.
    fn message(source: &str, text: &str) -> ConsoleMessage {
        ConsoleMessage {
            source: source.into(),
            level: "error".into(),
            text: text.into(),
            timestamp: 1.0,
            url: Some("http://a/".into()),
            line_number: None,
            channel: Channel::Watcher,
            document: None,
            uncaught: false,
            commit: 0,
            target_type: None,
        }
    }

    /// ISSUE-60 (Firefox): its security messages are read as issues with
    /// Chrome's codes; other messages are not issues.
    #[test]
    fn firefox_security_messages_are_issues() {
        let code = |source: &str, text: &str| from_firefox(&message(source, text)).map(|i| i.code);
        assert_eq!(
            code(
                "security",
                "Cookie “a” rejected because it has the “SameSite=None” attribute"
            )
            .as_deref(),
            Some("CookieIssue")
        );
        assert_eq!(
            code(
                "other",
                "Cookie “srv” has been rejected because it is in a cross-site context"
            )
            .as_deref(),
            Some("CookieIssue")
        );
        assert_eq!(
            code(
                "security",
                "Content-Security-Policy: The page’s settings blocked the loading of a resource"
            )
            .as_deref(),
            Some("ContentSecurityPolicyIssue")
        );
        assert_eq!(
            code(
                "security",
                "Cross-Origin Request Blocked: The Same Origin Policy disallows reading"
            )
            .as_deref(),
            Some("CorsIssue")
        );
        assert_eq!(
            code(
                "security",
                "Blocked loading mixed active content “http://a/x.js”"
            )
            .as_deref(),
            Some("MixedContentIssue")
        );
        assert_eq!(
            code("security", "Something else secure").as_deref(),
            Some("SecurityIssue")
        );
        assert_eq!(code("console-api", "Cookie monster"), None);
        assert_eq!(code("other", "Gecko platform message"), None);
    }

    /// ISSUE-60 (Firefox): an issue's summary is the message's text, and its
    /// URL the message's.
    #[test]
    fn firefox_issues_keep_the_message() {
        let issue = from_firefox(&message("security", "Cookie “a” rejected")).unwrap();
        assert_eq!(
            (issue.summary.as_str(), issue.url.as_deref()),
            ("Cookie “a” rejected", Some("http://a/"))
        );
    }

    /// ISSUE-60 (Firefox): the issues come from the tab's console, folded;
    /// `clear` hides those returned from the next call.
    #[test]
    fn firefox_issues_follow_the_console() {
        let mut log = LogState::of_firefox();
        let mut push = |text: &str, at: f64| {
            log.push_message(ConsoleMessage {
                source: "security".into(),
                level: "error".into(),
                text: text.into(),
                timestamp: at,
                url: None,
                line_number: None,
                channel: Channel::Watcher,
                document: None,
                uncaught: false,
                commit: 0,
                target_type: None,
            });
        };
        push("Cookie “a” rejected", 1.0);
        push("Cookie “a” rejected", 2.0);
        push("Cross-Origin Request Blocked: x", 3.0);
        let cookies: GetIssuesTool =
            serde_json::from_value(json!({"clear": true, "code": "cookie"})).unwrap();
        let issues = firefox_issues(&cookies, &mut log);
        assert_eq!((issues.len(), issues[0].count), (1, 2));
        assert!(firefox_issues(&cookies, &mut log).is_empty());
        // And clearing one code keeps the others
        let all: GetIssuesTool = serde_json::from_value(json!({})).unwrap();
        let left: Vec<String> = firefox_issues(&all, &mut log)
            .into_iter()
            .map(|i| i.code)
            .collect();
        assert_eq!(left, ["CorsIssue"]);
    }

    /// #288 (Firefox): a console `clear` leaves the issues: the messages
    /// that read as issues are kept apart for get_issues, until its own
    /// `clear` or a move to another site; a Chrome tab, whose issues come
    /// from its Issues panel, keeps no message apart.
    #[test]
    fn a_console_clear_leaves_the_issues() {
        let csp = |at: f64| ConsoleMessage {
            timestamp: at,
            ..message(
                "security",
                "Content-Security-Policy: blocked an inline script",
            )
        };
        let all: GetIssuesTool = serde_json::from_value(json!({})).unwrap();
        let clear: GetIssuesTool = serde_json::from_value(json!({"clear": true})).unwrap();
        let codes = |args: &GetIssuesTool, log: &mut LogState| -> Vec<String> {
            firefox_issues(args, log)
                .into_iter()
                .map(|i| i.code)
                .collect()
        };
        // Given a Firefox tab's console with a CSP report and a log
        let mut log = LogState::of_firefox();
        log.on_document_committed("http://a/", None);
        log.push_message(csp(1.0));
        log.push_message(ConsoleMessage {
            timestamp: 2.0,
            ..message("console-api", "hello")
        });
        // When get_console_logs returns both with clear
        log.clear_returned(&[0, 1]);
        // Then the console is empty, and get_issues still lists the report
        assert!(log.messages.is_empty());
        assert_eq!(codes(&all, &mut log), ["ContentSecurityPolicyIssue"]);
        // And get_issues' own clear removes it
        assert_eq!(codes(&clear, &mut log), ["ContentSecurityPolicyIssue"]);
        assert!(codes(&all, &mut log).is_empty());
        assert!(log.issue_messages.is_empty());
        // And one the console cleared goes when the tab moves to another site
        log.push_message(csp(3.0));
        log.clear_returned(&[0]);
        log.on_document_committed("http://b.test/", None);
        assert!(codes(&all, &mut log).is_empty());
        // And a Chrome tab keeps none apart
        let mut chrome = LogState::default();
        chrome.push_message(csp(1.0));
        chrome.clear_returned(&[0]);
        assert!(chrome.messages.is_empty() && chrome.issue_messages.is_empty());
    }

    /// #288 (Firefox): the other feed's copy of a message that comes after
    /// a `clear` is that message, not a new issue: Firefox stamps it in the
    /// same millisecond (BiDi cuts the stamp there, the watcher keeps the
    /// microseconds), and one whose first copy a console `clear` removed
    /// joins it among the issues, not the console.
    #[test]
    fn a_late_copy_from_the_other_feed_is_no_new_issue() {
        let copy = |at: f64, channel: Channel| ConsoleMessage {
            timestamp: at,
            channel,
            ..message(
                "security",
                "Content-Security-Policy: blocked an inline script",
            )
        };
        let all: GetIssuesTool = serde_json::from_value(json!({})).unwrap();
        let clear: GetIssuesTool = serde_json::from_value(json!({"clear": true})).unwrap();
        // Given BiDi's copy, which get_issues returns with clear
        let mut log = LogState::of_firefox();
        log.push_deduplicated(copy(1000.0, Channel::Primary));
        assert_eq!(firefox_issues(&clear, &mut log).len(), 1);
        // When the watcher's copy comes after
        log.push_deduplicated(copy(1000.4, Channel::Watcher));
        // Then it is cleared too
        assert!(firefox_issues(&all, &mut log).is_empty());
        // And given BiDi's copy of another, removed by a console clear
        log.push_deduplicated(copy(2000.0, Channel::Primary));
        let last = log.messages.len() - 1;
        log.clear_returned(&[last]);
        // When the watcher's copy comes after
        log.push_deduplicated(copy(2000.4, Channel::Watcher));
        // Then it joins the one kept among the issues: the console stays
        // clear, and get_issues lists one report
        assert!(log.messages.iter().all(|m| m.timestamp < 2000.0));
        assert_eq!(log.issue_messages.len(), 1);
        assert_eq!(log.issue_messages[0].channel, Channel::Both);
        let listed = firefox_issues(&all, &mut log);
        assert_eq!((listed.len(), listed[0].count), (1, 1));
    }

    /// What can happen to a message of a Firefox tab once the first of its
    /// two copies came (one per feed): the second copy comes, a console
    /// `clear`, an issues `clear`, or the page logs past the console's
    /// bound.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Then {
        SecondCopy,
        ConsoleClear,
        IssuesClear,
        Bound,
    }

    /// Every order of `steps`.
    fn orders(steps: &[Then]) -> Vec<Vec<Then>> {
        if steps.is_empty() {
            return vec![Vec::new()];
        }
        let mut all = Vec::new();
        for (at, first) in steps.iter().enumerate() {
            let mut rest = steps.to_vec();
            rest.remove(at);
            for mut order in orders(&rest) {
                order.insert(0, *first);
                all.push(order);
            }
        }
        all
    }

    /// The console lines and the issues of `text` once `log` went through
    /// `steps` after the first copy of it came from `first`.
    fn after((source, text): (&str, &str), first: Channel, steps: &[Then]) -> (usize, u32) {
        let copy = |at: f64, channel: Channel| ConsoleMessage {
            timestamp: at,
            channel,
            ..message(source, text)
        };
        let all: GetIssuesTool = serde_json::from_value(json!({})).unwrap();
        let clear: GetIssuesTool = serde_json::from_value(json!({"clear": true})).unwrap();
        let second = match first {
            Channel::Primary => Channel::Watcher,
            _ => Channel::Primary,
        };
        let mut log = LogState::of_firefox();
        log.push_deduplicated(copy(1000.0, first));
        for step in steps {
            match step {
                Then::SecondCopy => log.push_deduplicated(copy(1000.4, second)),
                Then::ConsoleClear => {
                    let returned: Vec<usize> = (0..log.messages.len()).collect();
                    log.clear_returned(&returned);
                }
                Then::IssuesClear => drop(firefox_issues(&clear, &mut log)),
                Then::Bound => {
                    for n in 0..crate::handler::MAX_CONSOLE_MESSAGES {
                        let filler = ConsoleMessage {
                            timestamp: 2000.0 + n as f64,
                            channel: Channel::Primary,
                            ..message("console-api", &format!("m{n}"))
                        };
                        log.push_deduplicated(filler);
                    }
                }
            }
        }
        let lines = log.messages.iter().filter(|m| m.text == text).count();
        let issues = firefox_issues(&all, &mut log);
        let issues = issues.iter().filter(|i| i.summary == text);
        (lines, issues.map(|i| i.count).sum())
    }

    /// #288, #292, #300 (Firefox): whatever removes the first copy of a
    /// message before the other feed's copy comes (a console `clear`, an
    /// issues `clear`, the console's bound), in every order, before or
    /// after that copy, the console lists the message once until its own
    /// `clear` or bound removes it, and `get_issues` lists an issue once
    /// until its own `clear`: a late copy brings back neither (#300: after
    /// both clears it came back to the console, a CSP report and the
    /// Quirks Mode warning alike).
    #[test]
    fn a_message_is_listed_once_whatever_removes_its_first_copy() {
        let issue = (
            "security",
            "Content-Security-Policy: blocked an inline script",
        );
        let plain = ("console-api", "This page is in Quirks Mode.");
        let removals = [Then::ConsoleClear, Then::IssuesClear, Then::Bound];
        let mut cases = 0;
        for subset in 0..8_u8 {
            let chosen: Vec<Then> = (0..3)
                .filter(|bit| subset & (1 << bit) != 0)
                .map(|bit| removals[bit])
                .chain([Then::SecondCopy])
                .collect();
            for steps in orders(&chosen) {
                for first in [Channel::Primary, Channel::Watcher] {
                    cases += 1;
                    let left_console =
                        !steps.contains(&Then::ConsoleClear) && !steps.contains(&Then::Bound);
                    let left_issues = !steps.contains(&Then::IssuesClear);
                    let wanted = (usize::from(left_console), u32::from(left_issues));
                    let got = after(issue, first, &steps);
                    assert_eq!(
                        got, wanted,
                        "{issue:?}, first from {first:?}, then {steps:?}"
                    );
                    let got = after(plain, first, &steps);
                    assert_eq!(
                        got,
                        (wanted.0, 0),
                        "{plain:?}, first from {first:?}, then {steps:?}"
                    );
                }
            }
        }
        assert_eq!(cases, 98);
    }

    /// #292 (Firefox): the issues are kept apart from the console as they
    /// come, so the console's bound leaves them: a report stays listed
    /// after the page logs 1100 messages. And a report repeated past the
    /// issues' own bound makes room by its oldest copy, not by another
    /// report.
    #[test]
    fn the_console_bound_leaves_the_issues() {
        let at = |source: &str, text: &str, ms: f64| ConsoleMessage {
            timestamp: ms,
            ..message(source, text)
        };
        let all: GetIssuesTool = serde_json::from_value(json!({})).unwrap();
        let codes = |log: &mut LogState| -> Vec<String> {
            firefox_issues(&all, log)
                .into_iter()
                .map(|i| i.code)
                .collect()
        };
        // Given a Firefox tab with a CSP report
        let mut log = LogState::of_firefox();
        let csp = "Content-Security-Policy: blocked an inline script";
        log.push_deduplicated(at("security", csp, 1.0));
        // When the page logs 1100 messages
        for n in 0..1100 {
            log.push_deduplicated(at("console-api", &format!("m{n}"), 2.0 + f64::from(n)));
        }
        // Then the console dropped the report, and get_issues lists it
        assert_eq!(log.messages.len(), crate::handler::MAX_CONSOLE_MESSAGES);
        assert!(log.messages.iter().all(|m| m.text != csp));
        assert_eq!(codes(&mut log), ["ContentSecurityPolicyIssue"]);
        assert_eq!(firefox_note(&log), None);
        // And a cookie report repeated past the bound leaves it
        for n in 0..MAX_ISSUES + 50 {
            let ms = 5000.0 + n as f64;
            log.push_deduplicated(at("security", "Cookie “a” rejected", ms));
        }
        assert_eq!(
            codes(&mut log),
            ["ContentSecurityPolicyIssue", "CookieIssue"]
        );
        assert!(log.issue_messages.len() <= MAX_ISSUES);
        // And the reply says how many reports were left out, until a `clear`
        let note = "51 older report(s) were left out: the log keeps the newest 200";
        assert_eq!(firefox_note(&log).as_deref(), Some(note));
        let clear: GetIssuesTool = serde_json::from_value(json!({"clear": true})).unwrap();
        firefox_issues(&clear, &mut log);
        assert_eq!(firefox_note(&log), None);
        // And a move to another site keeps the new page's report that came
        // before the commit, as it keeps its console message
        let mut moved = LogState::of_firefox();
        moved.on_document_committed("http://a/", None);
        moved.push_deduplicated(at("security", "Cookie “old” rejected", 10.0));
        moved.push_deduplicated(at("security", csp, 30.0));
        moved.on_document_committed("http://b.test/", Some(20.0));
        assert_eq!(codes(&mut moved), ["ContentSecurityPolicyIssue"]);
    }

    /// A Chrome form issue about backend node `node`.
    fn form_issue(kind: &str, node: u64) -> Issue {
        let details = json!({"genericIssueDetails": {"errorType": kind, "violatingNodeId": node, "violatingNodeAttribute": "id"}});
        from_chrome(&json!({"issue": {"code": "GenericIssue", "details": details}})).unwrap()
    }

    /// The backend node ids of `issue`.
    fn ids(issue: &Issue) -> Vec<u64> {
        issue.nodes.iter().map(|node| node.id).collect()
    }

    /// ISSUE-85 (Chrome): Chrome sends its form issues twice, with the same
    /// details: a repeat is not counted (the counts were doubled); each
    /// distinct report is, and keeps the element it is about.
    #[test]
    fn identical_chrome_reports_count_once() {
        // Given Chrome's two reports of each of two duplicate-id fields
        let mut buffer = IssueBuffer::default();
        for node in [6, 7, 6, 7] {
            buffer.push(form_issue("FormDuplicateIdForInputError", node));
        }
        // Then one issue counts the two fields, and keeps both
        let kept = buffer.list();
        assert_eq!((kept.len(), kept[0].count), (1, 2));
        assert_eq!(ids(&kept[0]), [6, 7]);
        // And its line says what it is about, not only Chrome's code
        assert_eq!(
            kept[0].line(),
            "[GenericIssue] Form fields share an id: FormDuplicateIdForInputError, id [x2]"
        );
        // And once cleared, a report seen before counts again
        buffer.clear(None);
        buffer.push(form_issue("FormDuplicateIdForInputError", 6));
        assert_eq!(buffer.list()[0].count, 1);
    }

    /// #467: a page with 100 such fields, which Chrome reports twice one after
    /// the other, counts each once, and once more when it is loaded again (past
    /// 100 reports every copy counted: 300 for 200).
    #[test]
    fn a_page_loaded_again_counts_its_reports_once_more() {
        let mut buffer = IssueBuffer::default();
        for (page, first) in [("L1", 3), ("L2", 156)] {
            buffer.note_page(page);
            for node in (first..first + 100).chain(first..first + 100) {
                buffer.push(form_issue("FormDuplicateIdForInputError", node));
            }
        }
        assert_eq!(buffer.list()[0].count, 200);
    }

    /// #467: an issue lists the elements of the page shown, however many pages
    /// reported it before (those of the first 10 reports were kept, all gone
    /// with their pages), and those of a page the tab goes back to, before
    /// Chrome reports them again.
    #[test]
    fn an_issue_keeps_the_elements_of_the_page_shown() {
        // Given a page with a field without a name, loaded 13 times
        let mut buffer = IssueBuffer::default();
        for load in 1..=13 {
            buffer.note_page(&format!("L{load}"));
            buffer.push(form_issue("FormDuplicateIdForInputError", load * 7));
        }
        // Then the issue has the last one's
        assert_eq!(ids(&buffer.list()[0]), [91]);
        assert_eq!(buffer.list()[0].count, 13);
        // And on a page without one, none, also before its context is told; and back on
        // the one before, its own
        buffer.note_coming();
        assert!(buffer.list()[0].nodes.is_empty());
        buffer.note_page("other");
        assert!(buffer.list()[0].nodes.is_empty());
        buffer.note_page("L12");
        assert_eq!(ids(&buffer.list()[0]), [84]);
    }

    /// #467: the reports that Chrome sends again as the tab goes back to a page are
    /// not counted, and name its elements also when those of the page left had taken
    /// their place.
    #[test]
    fn a_page_gone_back_to_has_its_elements() {
        for many in [40, MAX_NODES as u64 + 1] {
            // Given a page with some more elements than are listed, and one with many
            let mut buffer = IssueBuffer::default();
            let pages = [("some", 15), ("many", many)];
            let mut show = |page: &str, nodes: u64| {
                buffer.note_page(page);
                for node in 1..=nodes {
                    buffer.push(form_issue("FormDuplicateIdForInputError", node));
                }
                let kept = &buffer.list()[0];
                let mut ids = ids(kept);
                ids.sort_unstable();
                (kept.count, ids)
            };
            let (count, _) = pages.map(|(page, nodes)| show(page, nodes))[1];
            // When the tab goes back to each, and Chrome sends its reports again
            let [some, again] = pages.map(|(page, nodes)| show(page, nodes));
            // Then none is counted again, and each page has all its elements, or as
            // many as are kept
            assert_eq!(some, (count, (1..=15).collect()));
            let all = usize::try_from(many).unwrap().min(MAX_NODES);
            assert_eq!((again.0, again.1.len()), (count, all));
        }
    }

    /// #467: the page in another process (the one before crashed) numbers its
    /// nodes from 1 again: its element is its own, and another report, and the
    /// one of before is not listed as the element that has its id now.
    #[test]
    fn a_page_in_another_process_has_its_own_elements() {
        let mut buffer = IssueBuffer::default();
        for page in ["before", "after"] {
            buffer.note_page(page);
            buffer.push(form_issue("FormDuplicateIdForInputError", 5));
        }
        let kept = &buffer.list()[0];
        assert_eq!((kept.count, ids(kept)), (2, vec![5]));
        buffer.note_page("clean");
        assert!(buffer.list()[0].nodes.is_empty());
    }

    /// #467: a page that draws its fields anew, a node each time, keeps the
    /// first ones, listed first, and the newest, which are in the page; those
    /// of earlier pages make room before them.
    #[test]
    fn a_page_that_draws_anew_keeps_its_newest_elements() {
        // Given 5 elements of an earlier page, then 200 of the page shown
        let mut buffer = IssueBuffer::default();
        buffer.note_page("earlier");
        for node in 1..=5 {
            buffer.push(form_issue("FormDuplicateIdForInputError", node));
        }
        buffer.note_page("shown");
        for node in 1001..=1200 {
            buffer.push(form_issue("FormDuplicateIdForInputError", node));
        }
        // Then its first 10 are kept, and its newest
        let kept = ids(&buffer.list()[0]);
        assert_eq!(
            kept[..MAX_ELEMENTS],
            [1001, 1002, 1003, 1004, 1005, 1006, 1007, 1008, 1009, 1010]
        );
        assert_eq!(kept.len(), MAX_NODES);
        assert_eq!((kept[MAX_ELEMENTS], kept[MAX_NODES - 1]), (1161, 1200));
        // And one that Chrome sends again takes the place of none of them
        buffer.push(form_issue("FormDuplicateIdForInputError", 1100));
        assert_eq!(ids(&buffer.list()[0]), kept);
    }

    /// #467: a tab that left issues out for newer ones says how many, until a
    /// `clear` told it or it moves to another site.
    #[test]
    fn a_tab_says_how_many_issues_it_left_out() {
        let issue = |n: usize| Issue {
            code: "X".into(),
            summary: n.to_string(),
            count: 1,
            ..Default::default()
        };
        let mut buffer = IssueBuffer::default();
        (0..MAX_ISSUES).for_each(|n| buffer.push(issue(n)));
        assert_eq!(buffer.note(), None);
        (0..3).for_each(|n| buffer.push(issue(MAX_ISSUES + n)));
        let note = "3 older issue(s) were left out: the log keeps the newest 200";
        assert_eq!(buffer.note().as_deref(), Some(note));
        buffer.clear(Some("y"));
        assert_eq!(buffer.note(), None);
        (0..2).for_each(|n| buffer.push(issue(2 * MAX_ISSUES + n)));
        assert!(buffer.note().is_some());
        buffer.note_commit(false);
        assert!(buffer.note().is_some());
        buffer.note_commit(true);
        assert_eq!(buffer.note(), None);
        // And so does a page with more than that of its own before it commits
        let of_its_document = |n: usize| Issue {
            request: Some(("L2".into(), 1)),
            ..issue(n)
        };
        (0..MAX_ISSUES).for_each(|n| buffer.push(of_its_document(n)));
        buffer.note_coming();
        (0..=MAX_ISSUES)
            .step_by(MAX_ISSUES)
            .for_each(|n| buffer.push(issue(n)));
        buffer.note_document(Some("L2"));
        buffer.note_commit(true);
        assert_eq!(buffer.list().len(), MAX_ISSUES);
        assert_eq!(
            buffer.note().as_deref(),
            Some(note.replace('3', "1").as_str())
        );
    }

    /// Found with #467: as the tab goes back to a page of another site, Chrome
    /// reports its issues before it commits it, and they are all that is kept of
    /// what came before that: they went with those of the site left, and
    /// `get_issues` gave none.
    #[test]
    fn a_page_of_another_site_gone_back_to_has_its_issues() {
        let mut buffer = IssueBuffer::default();
        let mut shows = |page: &str, another_site: bool, restored: bool| {
            let report = |buffer: &mut IssueBuffer| {
                buffer.note_page(page);
                // Twice, as Chrome does
                for _ in 0..2 {
                    buffer.push(form_issue("FormDuplicateIdForInputError", 5));
                }
            };
            buffer.note_coming();
            if restored {
                report(&mut buffer);
            }
            buffer.note_commit(another_site);
            if !restored {
                report(&mut buffer);
            }
            let kept = buffer.list();
            (kept.len(), kept[0].count, ids(&kept[0]))
        };
        // Given a page, and one of another site with the same issue
        assert_eq!(shows("one", false, false), (1, 1, vec![5]));
        assert_eq!(shows("another", true, false), (1, 1, vec![5]));
        // When the tab goes back to the first, Then it has its own, and it alone
        assert_eq!(shows("one", true, true), (1, 1, vec![5]));
        // And a page of its site adds to it, one gone back to only once
        assert_eq!(shows("two", false, false), (1, 2, vec![5]));
        assert_eq!(shows("one", false, true), (1, 2, vec![5]));
        // And a `clear` as it comes takes its own too
        buffer.note_coming();
        buffer.push(form_issue("FormDuplicateIdForInputError", 6));
        buffer.clear(None);
        buffer.note_commit(true);
        assert!(buffer.list().is_empty());
    }

    /// #467: an issue tells a report sent again from a new one among its last
    /// [`MAX_REPORTS`], which one sent again is one of; no more are kept.
    #[test]
    fn a_report_sent_again_is_told_among_the_last() {
        // Given as many reports as are told apart, the first of them sent again
        let mut buffer = IssueBuffer::default();
        let mut push = |node: u64| {
            buffer.push(form_issue("FormDuplicateIdForInputError", node));
            (buffer.issues[0].count, buffer.issues[0].reports.len())
        };
        let most = MAX_REPORTS as u64;
        let counted = (1..=most).chain([1]).map(&mut push).last();
        assert_eq!(counted, Some((1000, MAX_REPORTS)));
        // When a new one comes, and both are sent again
        assert_eq!(push(most + 1), (1001, MAX_REPORTS));
        // Then neither is counted
        assert_eq!(push(1), (1001, MAX_REPORTS));
        assert_eq!(push(most + 1), (1001, MAX_REPORTS));
    }

    /// ISSUE-85: the common codes carry a title; others do not.
    #[test]
    fn common_issues_have_a_title() {
        let titled = |code: &str, details: Value| {
            from_chrome(&json!({"issue": {"code": code, "details": {"d": details}}}))
                .unwrap()
                .title
        };
        assert_eq!(
            titled(
                "GenericIssue",
                json!({"errorType": "FormLabelForMatchesNonExistingIdError"})
            )
            .as_deref(),
            Some("A <label for> names no element")
        );
        assert_eq!(
            titled("DeprecationIssue", json!({"type": "X"})).as_deref(),
            Some("A deprecated feature was used")
        );
        assert_eq!(titled("SomeNewIssue", json!({})), None);
    }

    /// ISSUE-85: the elements an issue is about follow its line (selector
    /// and ref), and are in its details.
    #[test]
    fn replies_list_the_elements() {
        let mut issue = form_issue("FormDuplicateIdForInputError", 6);
        issue.elements = vec![
            json!({"ref": "e5", "selector": "form > input:nth-of-type(3)", "snippet": "<input id=\"dup\">"}),
        ];
        let args: GetIssuesTool = serde_json::from_value(json!({})).unwrap();
        let text = text_of(&args.reply(std::slice::from_ref(&issue), &[]));
        assert!(
            text.ends_with("\n    elements: form > input:nth-of-type(3) [ref=e5]"),
            "{text}"
        );
        let detailed: GetIssuesTool =
            serde_json::from_value(json!({"include_details": true})).unwrap();
        let body: Value = serde_json::from_str(&text_of(&detailed.reply(&[issue], &[]))).unwrap();
        assert_eq!(body["issues"][0]["elements"][0]["ref"], "e5");
    }

    /// #272: an element of a same-origin iframe is located from the page,
    /// as `snapshot` does: its ref in the page's map (it was numbered in
    /// the iframe's own, and `e3` named an element of the page), its
    /// selector through its `<iframe>` (`iframe >>> label`). One of a frame
    /// of another origin has neither, and is named by its opening tag.
    #[test]
    fn iframe_elements_are_located_from_the_page() {
        // Given the function get_issues locates an element with
        let locate = locate_function(7);
        // Then the helpers keep refs in the window of the page above the
        // element, its selector runs from there, and refs number above 7
        let window = locate.find("const window = view;").unwrap();
        assert!(window < locate.find("const refFloor = 7;").unwrap());
        assert!(locate.contains("view.frameElement"), "{locate}");
        assert!(
            locate.contains("frames.concat(this).map(selectorOf).join(' >>> ')"),
            "{locate}"
        );
        assert!(locate.contains("if (view !== view.top) return { ref: null, selector: null"));
        // And such an element is named by its opening tag
        let mut issue = form_issue("FormLabelForMatchesNonExistingIdError", 9);
        issue.elements =
            vec![json!({"ref": null, "selector": null, "snippet": "<label for=\"x\">"})];
        let text = issue.line();
        assert!(text.ends_with("elements: <label for=\"x\">"), "{text}");
    }

    /// ISSUE-85 (Chrome): get_issues resolves the elements of the tab's own
    /// issues to refs and selectors; a frame's node ids are another
    /// process's, so its issues are left as they are.
    #[tokio::test]
    async fn the_tabs_issue_elements_are_resolved() {
        use crate::handler::cdp_domains::tests::{OWN_WORLD, call, make_event, mock_handler};
        use crate::handler::cdp_domains::tests::{reply_text, spawn_recording_mock};
        // Given a tab issue about node 6, and one of a frame, whose node the
        // log does not keep
        let mock = spawn_recording_mock().await;
        mock.respond_with("DOM.resolveNode", |_| json!({"object": {"objectId": "o1"}}));
        mock.respond_with("Runtime.callFunctionOn", |_| {
            json!({"result": {"result": {"type": "object", "value": {"ref": "e5", "selector": "form > input:nth-of-type(3)", "snippet": "<input>"}}}})
        });
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        // (a registered tab: a flat session of its own, as in a real browser)
        let id =
            crate::handler::cdp_domains::tests::register_tab_on(&session, mock.http_port).await;
        let target = session.target(Some(id.clone())).await.unwrap();
        assert!(target.page_tab().is_some());
        let log = session.log_state(Some(id.clone())).unwrap();
        let ours = form_issue("FormDuplicateIdForInputError", 6);
        let mut framed = form_issue("FormLabelForMatchesNonExistingIdError", 9);
        framed.forget_nodes();
        log.lock().await.issues.push(ours);
        log.lock().await.issues.push(framed);
        // When get_issues runs
        let reply = GetIssuesTool::handle(call("get_issues", json!({"tab_id": id})), &handler)
            .await
            .unwrap();
        // Then the tab's element is named, and only it was resolved
        let text = reply_text(&reply);
        assert!(
            text.contains("elements: form > input:nth-of-type(3) [ref=e5]"),
            "{text}"
        );
        let resolved = mock.commands_named("DOM.resolveNode");
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].params["backendNodeId"], 6);
        // in the world the refs are kept in (#443)
        assert_eq!(resolved[0].params["executionContextId"], OWN_WORLD);
        // And when the tab shows another page, by the context of its frame, which has
        // the id of its target, it is not that one's (#467)
        let frame = target.page_tab().unwrap().target_id();
        let context = json!({"uniqueId": "c2", "auxData": {"frameId": frame, "isDefault": true}});
        for (told, params) in [
            ("sCleared", json!({})),
            ("Created", json!({ "context": context })),
        ] {
            let event = make_event(&format!("Runtime.executionContext{told}"), params);
            crate::handler::cdp_domains::log::process_log_event(&event, &log).await;
        }
        let call = call("get_issues", json!({"tab_id": id}));
        let text = reply_text(&GetIssuesTool::handle(call, &handler).await.unwrap());
        assert!(
            text.contains("2 issue(s)") && !text.contains("elements:"),
            "{text}"
        );
    }

    /// #443: Chrome gives the server's world of the page no handle on a node of
    /// a frame of another origin, which is then told by its opening tag, among the
    /// scripts of that frame's own page; one that is gone has none in either. What
    /// runs among those scripts names nothing they may have their own of (found with
    /// #467: with a `class Map` in the frame, `get_issues` did not name its element).
    #[tokio::test]
    async fn a_node_of_another_origin_is_told_in_its_own_page() {
        use crate::handler::cdp_domains::own_world::{named, snippet_of};
        use crate::handler::cdp_domains::tests::{OWN_WORLD, call, mock_handler, reply_text};
        use crate::handler::cdp_domains::tests::{register_tab_on, spawn_recording_mock};
        // Given a node of the page, one that the server's world has no handle on, and one
        // that is gone
        let mock = spawn_recording_mock().await;
        mock.respond_with("DOM.resolveNode", move |params| {
            let (node, world) = (&params["backendNodeId"], &params["executionContextId"]);
            match (node.as_u64(), world.as_u64()) {
                (Some(1), Some(OWN_WORLD)) => json!({"object": {"objectId": "ours"}}),
                (Some(2), None) => json!({"object": {"objectId": "foreign"}}),
                _ => json!({"object": {"type": "object", "subtype": "null", "value": null}}),
            }
        });
        mock.respond_with("Runtime.callFunctionOn", |params| {
            let value = json!({"ref": null, "snippet": format!("<{}>", params["objectId"])});
            json!({"result": {"result": {"type": "object", "value": value}}})
        });
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let id = register_tab_on(&session, mock.http_port).await;
        let log = session.log_state(Some(id.clone())).unwrap();
        for node in 1..=3 {
            let issue = form_issue("FormDuplicateIdForInputError", node);
            log.lock().await.issues.push(issue);
        }
        // When the issues are listed
        let call = call("get_issues", json!({"tab_id": id.clone()}));
        let text = reply_text(&GetIssuesTool::handle(call, &handler).await.unwrap());
        // Then both elements are told, each by the function for its world
        let both = "elements: <\"ours\">, <\"foreign\">";
        assert!(text.ends_with(both), "{text}");
        let read = mock.commands_named("Runtime.callFunctionOn");
        assert_eq!(snippet_of(&read[0].params), locate_function(0));
        assert_eq!(read[1].params["functionDeclaration"], named(TAG_FUNCTION));
        crate::util::js::assert_names_no_global(TAG_FUNCTION);
        // And without pausing the page at what they throw (#460)
        assert!(read.iter().all(|c| c.params["silent"] == true));
        // And an element of a page without a world of the server's is one of the page's
        let target = session.target(Some(id)).await.unwrap();
        let handle = handle((&target, None), 2, "group").await;
        assert_eq!(handle, Some(("foreign".to_string(), true)));
    }

    /// A mock page whose nodes from `gone` on are not there any more, and
    /// whose nodes below `out` it took out of its document; the texts of
    /// `get_issues` once the tab logged `issues`.
    async fn listed_on(issues: Vec<Issue>, out: u64, gone: u64) -> String {
        use crate::handler::cdp_domains::tests::{
            call, mock_handler, reply_text, spawn_recording_mock,
        };
        let mock = spawn_recording_mock().await;
        mock.respond_with("DOM.resolveNode", move |params| {
            let node = params["backendNodeId"].as_u64().unwrap();
            match node < gone {
                true => json!({"object": {"objectId": node.to_string()}}),
                false => json!({"object": {"type": "object", "subtype": "null", "value": null}}),
            }
        });
        mock.respond_with("Runtime.callFunctionOn", move |params| {
            let object = params["objectId"].as_str().unwrap();
            let node: u64 = object.parse().unwrap();
            let value = match node < out {
                true => Value::Null,
                false => json!({"ref": format!("e{node}"), "selector": format!("#n{node}")}),
            };
            json!({"result": {"result": {"type": "object", "value": value}}})
        });
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        session.target(None).await.unwrap();
        let log = session.log_state(None).unwrap();
        for issue in issues {
            log.lock().await.issues.push(issue);
        }
        let reply = GetIssuesTool::handle(call("get_issues", json!({})), &handler);
        reply_text(&reply.await.unwrap())
    }

    /// #467: the first 10 elements that are in the page are listed: one the
    /// page took out of its document (a framework that draws its fields anew)
    /// or one that is gone takes no place, and the line says when there are
    /// more.
    #[tokio::test]
    async fn elements_out_of_the_page_take_no_place() {
        let fields = |nodes: std::ops::Range<u64>| -> Vec<Issue> {
            let issue = |node| form_issue("FormDuplicateIdForInputError", node);
            nodes.map(issue).collect()
        };
        // Given 12 elements, 11 of which the page took out, or 2, and one gone
        let text = listed_on(fields(1..13), 12, 99).await;
        assert!(text.ends_with("elements: #n12 [ref=e12]"), "{text}");
        let text = listed_on(fields(1..13), 3, 12).await;
        assert!(
            text.contains("elements: #n3 [ref=e3], #n4 [ref=e4]"),
            "{text}"
        );
        assert!(text.ends_with("#n11 [ref=e11]"), "{text}");
        // And given 12 in the page, the first 10, and that there are more
        let text = listed_on(fields(1..13), 1, 99).await;
        assert!(text.contains("elements: #n1 [ref=e1]"), "{text}");
        assert!(text.ends_with("#n10 [ref=e10], and more"), "{text}");
    }

    /// #467: each of many issues names its elements: they share what a reply
    /// lists (the sixth issue of 10 elements each, and those after it, had
    /// none).
    #[tokio::test]
    async fn every_issue_names_its_elements() {
        // Given 12 kinds of issue about 10 elements each, and 130 about one
        let kinds = (0..12).flat_map(|kind| {
            (1..=10).map(move |node| form_issue(&format!("K{kind}"), kind * 10 + node))
        });
        let single = (0..130).map(|n| form_issue(&format!("S{n}"), 1000 + n));
        for (issues, each, all) in [
            (kinds.collect::<Vec<_>>(), 8, MAX_LISTED),
            (single.collect(), 1, 130),
        ] {
            // When they are listed, Then each has its share of 100, or one
            let text = listed_on(issues, 1, 9999).await;
            let lists: Vec<usize> = text
                .lines()
                .filter_map(|line| line.trim_start().strip_prefix("elements: "))
                .map(|list| list.matches("[ref=").count())
                .collect();
            assert_eq!(lists.len(), text.matches("[GenericIssue]").count());
            assert!(lists.iter().all(|listed| *listed >= each), "{lists:?}");
            assert_eq!(lists.iter().sum::<usize>(), all, "{lists:?}");
        }
    }

    /// ISSUE-85 (Firefox): its deprecation warnings are issues; a page's
    /// own console.warn saying "deprecated" is not.
    #[test]
    fn firefox_deprecation_warnings_are_issues() {
        let text = "Synchronous XMLHttpRequest on the main thread is deprecated because of its detrimental effects";
        let code = |source: &str| from_firefox(&message(source, text)).map(|i| i.code);
        assert_eq!(code("other").as_deref(), Some("DeprecationIssue"));
        assert_eq!(code("console-api"), None);
    }

    /// ISSUE-60: the reply is one line per issue, or the details as JSON.
    #[test]
    fn replies_list_the_issues() {
        let issue = Issue {
            code: "CorsIssue".into(),
            summary: "MissingAllowOriginHeader".into(),
            url: Some("http://b/api".into()),
            details: json!({"isWarning": false}),
            count: 1,
            ..Default::default()
        };
        let args: GetIssuesTool = serde_json::from_value(json!({})).unwrap();
        let notes = ["a note".to_string()];
        let text = text_of(&args.reply(std::slice::from_ref(&issue), &notes));
        assert_eq!(
            text,
            "1 issue(s), oldest first:\n[CorsIssue] MissingAllowOriginHeader @ http://b/api\nNote: a note"
        );
        assert_eq!(
            text_of(&args.reply(&[], &[])),
            "0 issue(s): the browser diagnosed no problem in this tab."
        );
        let detailed: GetIssuesTool =
            serde_json::from_value(json!({"include_details": true})).unwrap();
        let body: Value = serde_json::from_str(&text_of(&detailed.reply(&[issue], &[]))).unwrap();
        assert_eq!(body["issues"][0]["details"]["isWarning"], false);
    }
}
