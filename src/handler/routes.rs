//! Mocked routes (`mock_route`, `list_routes`, `remove_route`): the table
//! each tab keeps, shared by both browsers. Chrome answers the requests it
//! pauses (`Fetch`) from it, Firefox the ones its intercept blocks
//! (`network.addIntercept`). Every request the browser holds for a route is
//! answered: with the route's response, failed as the route asks (#212),
//! let through, or failed when the browser refuses the response (#194) or
//! its file cannot be read (#382), whose error the route then keeps.

use crate::handler::cdp_domains::event_pump::ListenerHandles;
use crate::handler::cdp_domains::input::upload_file::InputFile;
use base64::Engine;
use serde_json::{Value, json};
use tokio::sync::{Semaphore, SemaphorePermit};

/// Most routes one tab keeps.
pub(crate) const MAX_ROUTES: usize = 50;

/// Most characters of a browser error a route keeps (see `RouteState::note_error`).
const MAX_ERROR_CHARS: usize = 300;

/// Most former Firefox intercepts remembered (see `RouteState::retired`).
pub(crate) const MAX_RETIRED: usize = 8;

/// Largest mocked body, in bytes: a route is held in memory for the tab's life.
pub(crate) const MAX_BODY: usize = 1_000_000;

/// Largest file a route answers with, in bytes. It crosses the connection
/// in base64, in one message: 10 MB took 0.1 s on Chrome 158 and 0.2 s on
/// Firefox 162, and Chrome closes the connection on one of 100 MB (a file
/// of 75).
pub(crate) const MAX_BODY_FILE: u64 = 10_000_000;

/// Most files given to the browsers at once: until its browser has it, each
/// takes up to four times its size in memory (its bytes, in base64, in the
/// message). A page that asked for a file of 10 MB 40 times at once had the
/// server take 1.2 GB on Chrome and 1.8 GB on Firefox.
pub(crate) const MAX_FILE_ANSWERS: u32 = 4;

/// The turns of the files being given to the browsers, of every tab.
pub(crate) static FILE_ANSWERS: Semaphore = Semaphore::const_new(MAX_FILE_ANSWERS as usize);

/// Held by each test whose routes answer with files: at once, one's turns
/// would hide that another's answer holds none.
#[cfg(test)]
pub(crate) static TURNS_TESTED: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The response a route answers with.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct MockResponse {
    /// HTTP status, 100 to 599.
    pub(crate) status: u16,
    /// Response headers, in order.
    pub(crate) headers: Vec<(String, String)>,
    /// Response body.
    pub(crate) body: MockBody,
}

impl MockResponse {
    /// Whether it says what its body is.
    pub(crate) fn has_content_type(&self) -> bool {
        let mut names = self.headers.iter().map(|(name, _)| name);
        names.any(|name| name.eq_ignore_ascii_case("content-type"))
    }
}

/// What a route's response has as its body.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum MockBody {
    /// The text the call gave.
    Text(String),
    /// A file, read for each request (#382): an edit of it is served from
    /// the next one on, and the route holds no bytes.
    File(InputFile),
}

impl From<&str> for MockBody {
    fn from(text: &str) -> Self {
        Self::Text(text.to_string())
    }
}

impl MockBody {
    /// A file's turn to be given to a browser, among [`MAX_FILE_ANSWERS`]:
    /// taken before it is read, and held until the browser has it. A text
    /// needs none.
    pub(crate) async fn turn(&self) -> Option<SemaphorePermit<'static>> {
        match self {
            Self::Text(_) => None,
            Self::File(_) => FILE_ANSWERS.acquire().await.ok(),
        }
    }

    /// Its bytes now, in base64 (as both protocols take any bytes); or why
    /// the file cannot be read, without its path: the route lists it
    /// (`body_file`), and a long one would leave no room for the reason.
    pub(crate) async fn base64(&self) -> Result<String, String> {
        let encode = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
        match self {
            Self::Text(text) => Ok(encode(text.as_bytes())),
            Self::File(file) => match file.read().await {
                Ok(bytes) => Ok(encode(&bytes)),
                Err(why) => Err(why.replacen(&format!("'{}'", file.path), "the file", 1)),
            },
        }
    }
}

/// Why a route fails the requests it matches (`mock_route` with `abort`),
/// as the page sees it.
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    ::serde::Deserialize,
    ::serde::Serialize,
    rust_mcp_sdk::macros::JsonSchema,
)]
pub enum AbortReason {
    /// A generic network error (net::ERR_FAILED).
    #[default]
    #[serde(rename = "failed")]
    Failed,
    /// The server refused the connection (net::ERR_CONNECTION_REFUSED).
    #[serde(rename = "connection_refused")]
    ConnectionRefused,
    /// A blocker refused the request (net::ERR_BLOCKED_BY_CLIENT).
    #[serde(rename = "blocked_by_client")]
    BlockedByClient,
}

impl AbortReason {
    /// Its name in the tools' arguments and replies.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Failed => "failed",
            Self::ConnectionRefused => "connection_refused",
            Self::BlockedByClient => "blocked_by_client",
        }
    }

    /// Chrome's `Network.ErrorReason` for it (`Fetch.failRequest`).
    pub(crate) fn cdp(self) -> &'static str {
        match self {
            Self::Failed => "Failed",
            Self::ConnectionRefused => "ConnectionRefused",
            Self::BlockedByClient => "BlockedByClient",
        }
    }

    /// The network error Chrome gives the page for it.
    pub(crate) fn net_error(self) -> &'static str {
        match self {
            Self::Failed => "net::ERR_FAILED",
            Self::ConnectionRefused => "net::ERR_CONNECTION_REFUSED",
            Self::BlockedByClient => "net::ERR_BLOCKED_BY_CLIENT",
        }
    }
}

/// The kind of request a route can be narrowed to (#313), as both
/// browsers tell it as they hold the request: Chrome's `Fetch.requestPaused`
/// `resourceType`, Firefox's `destination` or `initiatorType` named as
/// Chrome names them (`pump::resource_type`). `Fetch` and `XHR` are one
/// kind: Chrome calls a `fetch()` it holds `XHR` (measured on Chrome 158;
/// only its request log tells them apart, later), so a route for either
/// matches both, on both browsers.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    ::serde::Deserialize,
    ::serde::Serialize,
    rust_mcp_sdk::macros::JsonSchema,
)]
pub enum ResourceType {
    /// An image.
    Image,
    /// A script.
    Script,
    /// A `fetch()` or an `XMLHttpRequest`.
    Fetch,
    /// The same kind as `Fetch`.
    #[serde(rename = "XHR")]
    Xhr,
}

impl ResourceType {
    /// Its name in the tools' arguments and replies, which is Chrome's.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Image => "Image",
            Self::Script => "Script",
            Self::Fetch => "Fetch",
            Self::Xhr => "XHR",
        }
    }

    /// Whether a request the browser calls `given` (Chrome's names) is of
    /// this kind.
    fn takes(self, given: &str) -> bool {
        match self {
            Self::Fetch | Self::Xhr => matches!(given, "Fetch" | "XHR"),
            kind => given == kind.name(),
        }
    }
}

/// What requests a route matches: its URL glob, and its kind of request
/// when it is narrowed to one.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RouteMatch {
    pub(crate) url_pattern: String,
    pub(crate) resource_type: Option<ResourceType>,
}

impl From<&str> for RouteMatch {
    fn from(url_pattern: &str) -> Self {
        Self {
            url_pattern: url_pattern.to_string(),
            resource_type: None,
        }
    }
}

/// What a route does with the requests it matches.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum RouteAction {
    /// Answers them with a mocked response.
    Respond(MockResponse),
    /// Fails them with a network error, as an outage would (#212).
    Abort(AbortReason),
}

impl From<MockResponse> for RouteAction {
    fn from(response: MockResponse) -> Self {
        Self::Respond(response)
    }
}

/// One mocked route.
struct Route {
    id: String,
    matching: RouteMatch,
    action: RouteAction,
    hits: u64,
    /// Requests failed because the browser refused the route's response, or
    /// its file could not be read.
    errors: u64,
    /// The error for the last of them (the browser's, or the file's), cut.
    last_error: Option<String>,
}

/// The routes of one tab, and what answers its intercepted requests while
/// there are any.
#[derive(Default)]
pub(crate) struct RouteState {
    routes: Vec<Route>,
    counter: usize,
    /// The task answering the tab's intercepted requests (aborted on drop).
    pub(crate) listener: ListenerHandles,
    /// Firefox: the `network.addIntercept` id blocking the tab's requests.
    pub(crate) intercept: Option<String>,
    /// Firefox: the tab's former intercepts, newest last (at most
    /// [`MAX_RETIRED`]). Firefox keeps a request blocked when its intercept
    /// is removed, so what they blocked is still let through (#195).
    pub(crate) retired: std::collections::VecDeque<String>,
    /// Firefox: the tab is offline (`set_offline`), which fails the mocked
    /// requests too (#108).
    pub(crate) offline: bool,
    /// Chrome: the tab's watched frames of another origin, by target id
    /// (at most `frame_watch::MAX_WATCHED`): each pauses its own requests
    /// in its own session, which the tab's `Fetch` does not see (#199).
    pub(crate) frames: std::collections::HashMap<
        String,
        crate::handler::cdp_domains::fetch::mock_route::FrameRoutes,
    >,
    /// Chrome: the browser connection of its own the tab's `Fetch` runs
    /// over (`mock_route::tab_fetch`); `None`: the tab's own session.
    pub(crate) fetch_client: Option<cdp_browser_lite::BrowserClient>,
    /// Chrome: the session the tab's `Fetch` runs in, attached once.
    pub(crate) fetch_tab: Option<crate::handler::cdp_domains::cdp_target::CdpTarget>,
}

impl RouteState {
    /// Has the tab's `Fetch` run over `client`, a browser connection of its
    /// own, from its next session on; the first one given is kept.
    pub(crate) fn connect(&mut self, client: cdp_browser_lite::BrowserClient) {
        if self.fetch_client.is_none() {
            self.fetch_client = Some(client);
        }
    }

    /// Adds a route; its id (`route-N`, never reused).
    pub(crate) fn add(
        &mut self,
        matching: impl Into<RouteMatch>,
        action: impl Into<RouteAction>,
    ) -> Result<String, String> {
        if self.routes.len() >= MAX_ROUTES {
            return Err(format!(
                "the tab already has {MAX_ROUTES} routes: remove some with remove_route first"
            ));
        }
        self.counter += 1;
        let id = format!("route-{}", self.counter);
        self.routes.push(Route {
            id: id.clone(),
            matching: matching.into(),
            action: action.into(),
            hits: 0,
            errors: 0,
            last_error: None,
        });
        Ok(id)
    }

    /// Removes route `id`, or every route when `None`; the removed ids. An
    /// unknown id fails listing the tab's routes.
    pub(crate) fn remove(&mut self, id: Option<&str>) -> Result<Vec<String>, String> {
        let Some(id) = id else {
            return Ok(self.routes.drain(..).map(|r| r.id).collect());
        };
        match self.routes.iter().position(|r| r.id == id) {
            Some(at) => Ok(vec![self.routes.remove(at).id]),
            None => {
                let ids: Vec<&str> = self.routes.iter().map(|r| r.id.as_str()).collect();
                Err(format!(
                    "no route '{id}' on this tab; its routes: [{}]",
                    ids.join(", ")
                ))
            }
        }
    }

    /// What to do with a request to `url` of the kind `resource_type`
    /// (as Chrome names it; `None` when the browser gave none), with the
    /// id of the route that says it: the latest route whose pattern
    /// matches it and, when narrowed to a kind, whose kind it is (counted
    /// as a hit), or `None` to let it through. The URL's `#fragment` is
    /// left out, as Chrome's paused URL leaves it out (#201: Firefox's
    /// keeps it).
    pub(crate) fn answer(
        &mut self,
        url: &str,
        resource_type: Option<&str>,
    ) -> Option<(String, RouteAction)> {
        let url = url.split_once('#').map_or(url, |(sent, _)| sent);
        let route = self.routes.iter_mut().rev().find(|r| {
            let typed = r.matching.resource_type;
            glob_matches(&r.matching.url_pattern, url)
                && typed.is_none_or(|kind| resource_type.is_some_and(|given| kind.takes(given)))
        })?;
        route.hits += 1;
        Some((route.id.clone(), route.action.clone()))
    }

    /// Notes that the browser refused route `id`'s response with `error`
    /// (its own words, cut), or that its file could not be read:
    /// `list_routes` shows it, since the request then fails. A route removed
    /// meanwhile is left alone.
    pub(crate) fn note_error(&mut self, id: &str, error: &str) {
        if let Some(route) = self.routes.iter_mut().find(|r| r.id == id) {
            route.errors += 1;
            route.last_error = Some(crate::util::text::capped(error, MAX_ERROR_CHARS));
        }
    }

    /// The routes' URL patterns, oldest first.
    pub(crate) fn patterns(&self) -> Vec<String> {
        self.routes
            .iter()
            .map(|r| r.matching.url_pattern.clone())
            .collect()
    }

    /// Whether the tab has no route.
    pub(crate) fn is_empty(&self) -> bool {
        self.routes.is_empty()
    }

    /// `{routes: [{route_id, url_pattern, resource_type?, status (or
    /// error), body_file?, hits, errors?, last_error?}]}`, oldest first;
    /// `error` names how a route that aborts fails its requests; `errors`
    /// and `last_error` once the browser refused a route's response, or its
    /// file could not be read.
    pub(crate) fn to_json(&self) -> Value {
        let routes: Vec<Value> = self
            .routes
            .iter()
            .map(|r| {
                let mut route = json!({"route_id": r.id, "url_pattern": r.matching.url_pattern});
                if let Some(kind) = r.matching.resource_type {
                    route["resource_type"] = json!(kind.name());
                }
                match &r.action {
                    RouteAction::Respond(response) => {
                        route["status"] = json!(response.status);
                        if let MockBody::File(file) = &response.body {
                            route["body_file"] = json!(file.path);
                        }
                    }
                    RouteAction::Abort(reason) => route["error"] = json!(reason.name()),
                }
                route["hits"] = json!(r.hits);
                if r.errors > 0 {
                    route["errors"] = json!(r.errors);
                    route["last_error"] = json!(r.last_error);
                }
                route
            })
            .collect();
        json!({ "routes": routes })
    }
}

/// The standard reason phrase of HTTP status `status` (RFC 9110 and the
/// IANA registry), or `Unknown`: Chrome refuses a mocked response without
/// one (#194: a mocked 299 left the request paused), and gives none itself
/// for a status it does not know.
pub(crate) fn reason_phrase(status: u16) -> &'static str {
    REASONS
        .iter()
        .find(|(code, _)| *code == status)
        .map_or("Unknown", |(_, phrase)| phrase)
}

/// The registered HTTP statuses and their reason phrases.
const REASONS: &[(u16, &str)] = &[
    (100, "Continue"),
    (101, "Switching Protocols"),
    (102, "Processing"),
    (103, "Early Hints"),
    (200, "OK"),
    (201, "Created"),
    (202, "Accepted"),
    (203, "Non-Authoritative Information"),
    (204, "No Content"),
    (205, "Reset Content"),
    (206, "Partial Content"),
    (207, "Multi-Status"),
    (208, "Already Reported"),
    (226, "IM Used"),
    (300, "Multiple Choices"),
    (301, "Moved Permanently"),
    (302, "Found"),
    (303, "See Other"),
    (304, "Not Modified"),
    (305, "Use Proxy"),
    (307, "Temporary Redirect"),
    (308, "Permanent Redirect"),
    (400, "Bad Request"),
    (401, "Unauthorized"),
    (402, "Payment Required"),
    (403, "Forbidden"),
    (404, "Not Found"),
    (405, "Method Not Allowed"),
    (406, "Not Acceptable"),
    (407, "Proxy Authentication Required"),
    (408, "Request Timeout"),
    (409, "Conflict"),
    (410, "Gone"),
    (411, "Length Required"),
    (412, "Precondition Failed"),
    (413, "Content Too Large"),
    (414, "URI Too Long"),
    (415, "Unsupported Media Type"),
    (416, "Range Not Satisfiable"),
    (417, "Expectation Failed"),
    (421, "Misdirected Request"),
    (422, "Unprocessable Content"),
    (423, "Locked"),
    (424, "Failed Dependency"),
    (425, "Too Early"),
    (426, "Upgrade Required"),
    (428, "Precondition Required"),
    (429, "Too Many Requests"),
    (431, "Request Header Fields Too Large"),
    (451, "Unavailable For Legal Reasons"),
    (500, "Internal Server Error"),
    (501, "Not Implemented"),
    (502, "Bad Gateway"),
    (503, "Service Unavailable"),
    (504, "Gateway Timeout"),
    (505, "HTTP Version Not Supported"),
    (506, "Variant Also Negotiates"),
    (507, "Insufficient Storage"),
    (508, "Loop Detected"),
    (511, "Network Authentication Required"),
];

/// Whether `url` matches the glob `pattern`, as Chrome's `Fetch` patterns
/// do: `*` is any run of characters, `?` exactly one, `\` escapes the next.
pub(crate) fn glob_matches(pattern: &str, url: &str) -> bool {
    let pattern = glob_tokens(pattern);
    let url: Vec<char> = url.chars().collect();
    // Greedy match with one backtrack point: the last `*` seen.
    let (mut p, mut u) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while u < url.len() {
        match pattern.get(p) {
            Some(Glob::Any) => {
                star = Some((p, u));
                p += 1;
            }
            Some(Glob::One) => (p, u) = (p + 1, u + 1),
            Some(Glob::Char(c)) if *c == url[u] => (p, u) = (p + 1, u + 1),
            _ => match star {
                Some((star_p, star_u)) => {
                    star = Some((star_p, star_u + 1));
                    (p, u) = (star_p + 1, star_u + 1);
                }
                None => return false,
            },
        }
    }
    pattern[p..].iter().all(|t| *t == Glob::Any)
}

/// One element of a glob pattern.
#[derive(Debug, PartialEq)]
enum Glob {
    /// `*`.
    Any,
    /// `?`.
    One,
    /// A literal character (escaped or not).
    Char(char),
}

fn glob_tokens(pattern: &str) -> Vec<Glob> {
    let mut chars = pattern.chars();
    let mut tokens = Vec::new();
    while let Some(c) = chars.next() {
        tokens.push(match c {
            '*' => Glob::Any,
            '?' => Glob::One,
            '\\' => Glob::Char(chars.next().unwrap_or('\\')),
            other => Glob::Char(other),
        });
    }
    tokens
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(body: &str) -> MockResponse {
        MockResponse {
            status: 200,
            headers: vec![],
            body: body.into(),
        }
    }

    /// NET-01: route patterns are globs, as Chrome's Fetch patterns.
    #[test]
    fn patterns_are_globs() {
        let cases = [
            ("*", "http://a/x", true),
            ("*/api/*", "http://a/api/users?id=1", true),
            ("*/api/*", "http://a/static/app.js", false),
            ("http://a/v?/x", "http://a/v1/x", true),
            ("http://a/v?/x", "http://a/v10/x", false),
            ("http://a/x", "http://a/x", true),
            ("http://a/x", "http://a/x?q", false),
            (r"*\?q=1", "http://a/x?q=1", true),
            (r"*\?q=1", "http://a/xq=1", false),
            (r"*\*", "http://a/*", true),
            ("**.json", "http://a/b/c.json", true),
        ];
        for (pattern, url, expected) in cases {
            assert_eq!(glob_matches(pattern, url), expected, "{pattern} vs {url}");
        }
    }

    /// #313: a route narrowed to a kind of request matches only that kind
    /// (as the browser tells it), and only it gains a hit; a request of
    /// another kind, or of none, falls through to an older route without
    /// one, or goes through; `list_routes` names the kind. `Fetch` and
    /// `XHR` are one kind (Chrome calls a held `fetch()` `XHR`).
    #[test]
    fn a_typed_route_matches_its_kind_only() {
        // Given a broad route, then one for images
        let mut routes = RouteState::default();
        routes.add("*", ok("any")).unwrap();
        let images = RouteMatch {
            url_pattern: "*".into(),
            resource_type: Some(ResourceType::Image),
        };
        let typed = routes
            .add(images, RouteAction::Abort(AbortReason::Failed))
            .unwrap();
        // When an image, a fetch and an untyped request come
        let image = routes.answer("http://a/p.png", Some("Image")).unwrap();
        let fetched = routes.answer("http://a/p.png", Some("Fetch")).unwrap();
        let untyped = routes.answer("http://a/p.png", None).unwrap();
        // Then only the image is the typed route's
        assert_eq!(
            image,
            (typed.clone(), RouteAction::Abort(AbortReason::Failed))
        );
        assert_eq!(
            (fetched.0.as_str(), untyped.0.as_str()),
            ("route-1", "route-1")
        );
        let listed = routes.to_json();
        assert_eq!(listed["routes"][1]["resource_type"], "Image");
        assert_eq!(listed["routes"][1]["hits"], 1);
        assert_eq!(listed["routes"][0]["hits"], 2);
        // And without the broad route, the others go through
        routes.remove(Some("route-1")).unwrap();
        assert_eq!(routes.answer("http://a/x", Some("XHR")), None);
        assert_eq!(routes.answer("http://a/x", None), None);
        // And a route for fetches takes what either browser calls one
        let fetches = RouteMatch {
            url_pattern: "*".into(),
            resource_type: Some(ResourceType::Fetch),
        };
        let fetches = routes.add(fetches, ok("api")).unwrap();
        for given in ["Fetch", "XHR"] {
            assert_eq!(routes.answer("http://a/x", Some(given)).unwrap().0, fetches);
        }
        assert_eq!(routes.answer("http://a/x", Some("Script")), None);
    }

    /// NET-02: the latest matching route answers and counts the hit; a
    /// request no route matches goes through.
    #[test]
    fn latest_matching_route_answers() {
        // Given a broad route, then a narrower one added later
        let mut routes = RouteState::default();
        let broad = routes.add("*/api/*", ok("broad")).unwrap();
        let narrow = routes.add("*/api/users*", ok("narrow")).unwrap();
        assert_eq!((broad.as_str(), narrow.as_str()), ("route-1", "route-2"));
        // When requests come
        let (users_route, users) = routes.answer("http://a/api/users?id=1", None).unwrap();
        let (_, other) = routes.answer("http://a/api/items", None).unwrap();
        assert_eq!(users_route, "route-2");
        // Then the latest matching route answers each, and others go through
        assert_eq!((users, other), (ok("narrow").into(), ok("broad").into()));
        assert_eq!(routes.answer("http://a/index.html", None), None);
        assert_eq!(routes.patterns(), vec!["*/api/*", "*/api/users*"]);
        let listed = routes.to_json();
        assert_eq!(
            listed,
            json!({"routes": [
                {"route_id": "route-1", "url_pattern": "*/api/*", "status": 200, "hits": 1},
                {"route_id": "route-2", "url_pattern": "*/api/users*", "status": 200, "hits": 1},
            ]})
        );
    }

    /// #201: a request's `#fragment` is not part of what a route matches:
    /// the fragment is never sent, Chrome's paused URL leaves it out and
    /// Firefox's keeps it, so the same glob matches the same requests on
    /// both browsers.
    #[test]
    fn fragments_are_not_matched() {
        let mut routes = RouteState::default();
        routes.add("*/frag.txt", ok("G")).unwrap();
        assert!(routes.answer("http://a/frag.txt#part", None).is_some());
        assert!(routes.answer("http://a/frag.txt?q=1#x", None).is_none());
        routes.add("*?q=1", ok("Q")).unwrap();
        let (_, response) = routes.answer("http://a/frag.txt?q=1#x", None).unwrap();
        assert_eq!(response, ok("Q").into());
    }

    /// #212: a route can fail its requests instead of answering them:
    /// list_routes names how, in place of a status.
    #[test]
    fn aborting_routes_fail_their_requests() {
        let mut routes = RouteState::default();
        routes
            .add(
                "*/api/*",
                RouteAction::Abort(AbortReason::ConnectionRefused),
            )
            .unwrap();
        let (_, action) = routes.answer("http://a/api/x", None).unwrap();
        assert_eq!(action, RouteAction::Abort(AbortReason::ConnectionRefused));
        assert_eq!(
            routes.to_json(),
            json!({"routes": [{"route_id": "route-1", "url_pattern": "*/api/*",
                "error": "connection_refused", "hits": 1}]})
        );
        let reasons = [
            AbortReason::Failed,
            AbortReason::ConnectionRefused,
            AbortReason::BlockedByClient,
        ];
        let named: Vec<(&str, &str, &str)> = reasons
            .iter()
            .map(|r| (r.name(), r.cdp(), r.net_error()))
            .collect();
        assert_eq!(
            named,
            [
                ("failed", "Failed", "net::ERR_FAILED"),
                (
                    "connection_refused",
                    "ConnectionRefused",
                    "net::ERR_CONNECTION_REFUSED"
                ),
                (
                    "blocked_by_client",
                    "BlockedByClient",
                    "net::ERR_BLOCKED_BY_CLIENT"
                ),
            ]
        );
    }

    /// #194: a route keeps how many of its responses the browser refused,
    /// and the browser's last error, cut; list_routes shows them only
    /// then. An error for a route removed meanwhile is dropped.
    #[test]
    fn refused_responses_are_listed_on_their_route() {
        let mut routes = RouteState::default();
        let id = routes.add("*/api/*", ok("")).unwrap();
        routes.note_error(&id, "Invalid http status code or phrase");
        routes.note_error(&id, &"e".repeat(MAX_ERROR_CHARS + 10));
        routes.note_error("route-9", "gone");
        let listed = &routes.to_json()["routes"][0];
        assert_eq!(listed["errors"], 2);
        let last = listed["last_error"].as_str().unwrap();
        assert!(last.starts_with(&"e".repeat(MAX_ERROR_CHARS)), "{last}");
        assert!(last.contains("[cut: the first 300"), "{last}");
        routes.add("*/b", ok("")).unwrap();
        let quiet = &routes.to_json()["routes"][1];
        assert!(quiet.get("errors").is_none() && quiet.get("last_error").is_none());
    }

    /// #194: every status gets a reason phrase: its registered one, or
    /// `Unknown` (which Chrome needs for a mocked 299).
    #[test]
    fn every_status_has_a_reason_phrase() {
        let phrases: Vec<&str> = [200, 201, 418, 503, 299, 250, 599]
            .into_iter()
            .map(reason_phrase)
            .collect();
        assert_eq!(
            phrases,
            [
                "OK",
                "Created",
                "Unknown",
                "Service Unavailable",
                "Unknown",
                "Unknown",
                "Unknown"
            ]
        );
    }

    /// NET-03: routes are removed by id or all at once; ids are not
    /// reused; an unknown id lists the tab's routes; the table is bounded.
    #[test]
    fn routes_are_removed_and_bounded() {
        let mut routes = RouteState::default();
        routes.add("*/a", ok("")).unwrap();
        routes.add("*/b", ok("")).unwrap();
        assert_eq!(
            routes.remove(Some("route-1")),
            Ok(vec!["route-1".to_string()])
        );
        let unknown = routes.remove(Some("route-1")).unwrap_err();
        assert!(unknown.contains("route-2"), "{unknown}");
        assert_eq!(routes.add("*/c", ok("")).unwrap(), "route-3");
        assert_eq!(
            routes.remove(None),
            Ok(vec!["route-2".to_string(), "route-3".to_string()])
        );
        assert!(routes.is_empty());
        for n in 0..MAX_ROUTES {
            routes.add(format!("*/{n}").as_str(), ok("")).unwrap();
        }
        let full = routes.add("*/more", ok("")).unwrap_err();
        assert!(full.contains("50"), "{full}");
    }
}
