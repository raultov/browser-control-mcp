//! The reply contract of `navigate`, `reload` and `open_tab`, shared by both
//! browsers: the agent gets the final URL (after redirects) and the tab id in
//! the same shape whatever the protocol, and a network error is a tool error
//! with the same wording on Chrome and Firefox
//! ([`crate::backend::BackendError::Navigation`]).

use rust_mcp_sdk::schema::CallToolResult;
use serde_json::{Value, json};

/// How long a navigation may take to fire `load` before the tool answers
/// anyway (with a note): a page that never finishes loading must not hang
/// the agent.
pub(crate) const LOAD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// The note a reply carries when `load` did not fire within [`LOAD_TIMEOUT`].
pub(crate) const NOT_LOADED_NOTE: &str =
    "the page had not fired `load` after 30 s; the URL is the one committed so far";

/// Why a navigation to a URL the browser downloads fails (Chrome answered
/// `net::ERR_ABORTED`, Firefox "Navigated to" the previous page).
pub(crate) const DOWNLOAD: &str = "the URL is a download: the browser saves it instead of opening a page, and the tab stays where it was";

/// Why a navigation, history move or reload of a server started with
/// `--local` fails when the tab ended on an address that is not local
/// (#105). The browser follows a redirect before the server sees it, so the
/// request was made; the tab is sent back to about:blank so the agent never
/// reads that page ([`left_local_error`] says whether that worked).
pub(crate) const LEFT_LOCAL: &str = "the tab ended on an address that is not local (after a redirect, or on a history entry one left), and this server runs with --local (localhost, 127.0.0.1, 192.168.x.x or *.local only)";

/// Whether a tab that ended on `landed` must fail with [`LEFT_LOCAL`]: the
/// server runs with `--local` (`local`) and `landed` is a network address
/// that is not local. Any other page (blank, a browser error page such as
/// `chrome-error:` or `about:neterror`, `file:`, `data:`) loaded nothing
/// from a remote host: it never fails.
pub(crate) fn left_local(local: bool, landed: &str) -> bool {
    let networked = url::Url::parse(landed)
        .is_ok_and(|url| matches!(url.scheme(), "http" | "https" | "ws" | "wss"));
    local && networked && !crate::handler::is_local_address(landed)
}

/// The [`LEFT_LOCAL`] error for a tab that ended on `landed`, shown as its
/// origin only (the path and query a remote server chose may carry
/// tokens), saying whether the tab is now on about:blank (`blanked`).
pub(crate) fn left_local_error(landed: &str, blanked: bool) -> crate::backend::BackendError {
    let now = if blanked {
        "the tab was sent back to about:blank"
    } else {
        "sending the tab back to about:blank failed, so it may still show that page (close it with close_tab)"
    };
    crate::backend::BackendError::Navigation {
        reason: format!("{LEFT_LOCAL}; {now}"),
        url: crate::util::url::redacted(landed),
    }
}

/// Where a tab is, whose page went on to an address that is not local.
#[derive(Debug, Clone, Copy)]
pub(crate) enum WentOn {
    /// On about:blank: it was sent back.
    SentBack,
    /// There still, as far as is known: sending it back failed.
    Stays,
    /// There until another call has loaded its page.
    Leaving,
}

/// What a call on tab `tab` is told of its page, which went on to an address
/// that is not local after the reply of the call that loaded it (#432,
/// `stay_local`), and where the tab is `now`.
pub(crate) fn went_on(tab: &str, now: WentOn) -> String {
    let now = match now {
        WentOn::SentBack => {
            "it was sent back to about:blank (get_network_logs lists where it went)"
        }
        WentOn::Stays => {
            "sending it back to about:blank failed, so it may still show that page (close it with close_tab)"
        }
        WentOn::Leaving => {
            "another call is loading a page in the tab, so call again once it has answered"
        }
    };
    format!(
        "The page of {tab} went on to an address that is not local, and this server runs with --local (localhost, 127.0.0.1, 192.168.x.x or *.local only): {now}."
    )
}

/// Why a navigation to a page behind HTTP authentication fails (401), from
/// its `WWW-Authenticate` challenge when known, with how an agent logs in:
/// Chrome failed with `net::ERR_INVALID_AUTH_CREDENTIALS`, and Firefox
/// showed its prompt while `navigate` waited 30 s. Both browsers take the
/// credentials in the URL and keep them for the session.
pub(crate) fn auth_required(challenge: Option<&str>) -> String {
    let described = challenge.and_then(describe_challenge);
    let what = described.map_or_else(String::new, |d| format!(" ({d})"));
    format!(
        "the page asks for HTTP authentication{what} and the browser has no credentials for it or they were rejected: to log in, navigate to the URL with them in it (http://user:password@host/path), which the browser then keeps for the session"
    )
}

/// Why a navigation the proxy asks for credentials (407) fails, from its
/// `Proxy-Authenticate` challenge when known. A browser gives the
/// credentials of a URL to its site, never to a proxy (#387: the error was
/// the page's, whose advice failed again and put them in the site's URL).
pub(crate) fn proxy_auth_required(challenge: Option<&str>) -> String {
    let described = challenge.and_then(describe_challenge);
    let what = described.map_or_else(String::new, |d| format!(" ({d})"));
    format!(
        "the proxy asks for authentication{what} and the browser has no credentials for it or they were rejected: give them to enable_proxy_auth (listed with --proxy-server) and navigate again; credentials in the URL go to the site, not to the proxy"
    )
}

/// Why the navigation of `document`, whose response asks for a login,
/// fails: the proxy's 407 ([`proxy_auth_required`]), else the page's own
/// ([`auth_required`]).
pub(crate) fn login_required(document: Option<&crate::handler::NetworkRequest>) -> String {
    let header = |name| document.and_then(|d| d.response_header(name));
    if document.is_some_and(|d| d.response_status == Some(PROXY_ASKS)) {
        proxy_auth_required(header("proxy-authenticate"))
    } else {
        auth_required(header("www-authenticate"))
    }
}

/// The status of a proxy that asks for credentials.
pub(crate) const PROXY_ASKS: i64 = 407;

/// A login a navigation asked for on Firefox (`network.authRequired`).
#[derive(Debug, Clone)]
pub(crate) struct LoginAsked {
    /// The request that met it.
    pub(crate) request: String,
    /// What becomes of it.
    pub(crate) answer: LoginAnswer,
    /// How many times in a row the request asked for one with that answer.
    pub(crate) times: u32,
}

/// What becomes of a login Firefox asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LoginAnswer {
    /// Firefox shows its prompt, and the request waits for a person.
    Prompt,
    /// The server closes the prompt nobody sees: the request ends with the
    /// 401 or the 407 (`bidi::login_prompt`).
    Closed,
    /// `enable_proxy_auth` answers it: a proxy's, held for it.
    ProxyAuth,
}

impl LoginAsked {
    /// Whether the proxy rejected the credentials: it asked more times than
    /// `enable_proxy_auth` answers one request, which then cancels it.
    pub(crate) fn rejected(&self) -> bool {
        use crate::handler::cdp_domains::fetch::enable_proxy_auth::MAX_AUTH_ATTEMPTS;
        self.answer == LoginAnswer::ProxyAuth && self.times > MAX_AUTH_ATTEMPTS
    }

    /// Whether its navigation fails: nobody logs in, or not as the proxy
    /// wants ([`Self::rejected`]).
    pub(crate) fn fails(&self) -> bool {
        self.answer != LoginAnswer::ProxyAuth || self.rejected()
    }
}

/// The challenge of a `WWW-Authenticate` header that asks for a login, else
/// its first, by its scheme and its realm when it names one: `Basic, realm
/// "staging"`.
fn describe_challenge(header: &str) -> Option<String> {
    let challenge = login_challenge(header, Reading::Every)
        .or_else(|| challenges(header).into_iter().next().map(|(_, c)| c))?;
    Some(match challenge.realm {
        Some(realm) => format!("{}, realm \"{realm}\"", challenge.scheme),
        None => challenge.scheme.to_string(),
    })
}

/// The schemes of HTTP authentication both browsers ask a login for
/// (credentials in the URL answer them): measured on Chrome 158 and
/// Firefox 162 (`navigation_matrix.py`). Neither asks one for `Negotiate`
/// (the system's ticket, or nothing), `Bearer` or a scheme of an API's
/// own, whose 401 is a page like any other error status (#303).
const LOGIN_SCHEMES: [&str; 3] = ["basic", "digest", "ntlm"];

/// How a browser reads the challenges of a `WWW-Authenticate` header, its
/// lines joined by line breaks (as Chrome and the request log give them):
/// Firefox reads every challenge, Chrome only the first of each line
/// (`Bearer realm="api", Basic realm="c"` in one line is a page on Chrome,
/// a login on Firefox; measured on Chrome 158 and Firefox 162).
#[derive(Clone, Copy)]
pub(crate) enum Reading {
    Every,
    FirstOfEachHeader,
}

/// One challenge of a `WWW-Authenticate` header.
#[derive(Debug, PartialEq)]
pub(crate) struct Challenge<'a> {
    pub(crate) scheme: &'a str,
    pub(crate) realm: Option<&'a str>,
}

/// The first challenge of `header` that asks for a login
/// ([`LOGIN_SCHEMES`]) as a browser `reading` it so sees it.
pub(crate) fn login_challenge(header: &str, reading: Reading) -> Option<Challenge<'_>> {
    let mut lines_seen = std::collections::HashSet::new();
    challenges(header)
        .into_iter()
        .filter(|(line, _)| match reading {
            Reading::Every => true,
            Reading::FirstOfEachHeader => lines_seen.insert(*line),
        })
        .map(|(_, challenge)| challenge)
        .find(|c| {
            LOGIN_SCHEMES
                .iter()
                .any(|s| c.scheme.eq_ignore_ascii_case(s))
        })
}

/// The challenges of `header`, in order, each with the number of its line:
/// of its comma-separated items (a comma in quotes splits nothing), one
/// that starts with a token not followed by `=` starts a challenge, and
/// the others are its parameters (RFC 9110, section 11.6.1).
fn challenges(header: &str) -> Vec<(usize, Challenge<'_>)> {
    let mut found: Vec<(usize, Challenge<'_>)> = Vec::new();
    for (line, text) in header.lines().enumerate() {
        for item in items(text) {
            let item = item.trim();
            let end = item.find([' ', '\t', '=']).unwrap_or(item.len());
            let (token, rest) = item.split_at(end);
            let rest = rest.trim_start();
            if token.is_empty() {
                continue;
            }
            if let Some(value) = rest.strip_prefix('=') {
                if let Some((_, current)) = found.last_mut()
                    && token.eq_ignore_ascii_case("realm")
                {
                    current.realm = Some(unquoted(value));
                }
                continue;
            }
            // A challenge, with its first parameter (or token68) after it.
            let realm = rest
                .split_once('=')
                .filter(|(name, _)| name.trim().eq_ignore_ascii_case("realm"))
                .map(|(_, value)| unquoted(value));
            let challenge = Challenge {
                scheme: token,
                realm,
            };
            found.push((line, challenge));
        }
    }
    found
}

/// The comma-separated items of `line`, a comma within quotes kept.
fn items(line: &str) -> Vec<&str> {
    let (mut items, mut start, mut quoted, mut escaped) = (Vec::new(), 0, false, false);
    for (at, c) in line.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            ',' if !quoted => {
                items.push(&line[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    items.push(&line[start..]);
    items
}

/// A parameter's value without its quotes.
fn unquoted(value: &str) -> &str {
    let value = value.trim();
    match value.strip_prefix('"') {
        Some(quoted) => quoted.split('"').next().unwrap_or_default(),
        None => value.split_whitespace().next().unwrap_or_default(),
    }
}

/// How long a document's response may take to reach the tab's request log
/// after `load`: the log is fed by an event listener that runs apart from
/// the tool.
pub(crate) const RESPONSE_WAIT: std::time::Duration = std::time::Duration::from_millis(500);

/// The document request of navigation `id` (Chrome's loader id, BiDi's
/// navigation id) once its response is logged, for an http(s) `url` (other
/// schemes have no HTTP status); `None` once it failed without one, or
/// after [`RESPONSE_WAIT`].
pub(crate) async fn document_response(
    network: &tokio::sync::Mutex<crate::handler::NetworkState>,
    id: Option<&str>,
    url: &str,
) -> Option<crate::handler::NetworkRequest> {
    let id = id.filter(|_| url.starts_with("http://") || url.starts_with("https://"))?;
    let deadline = tokio::time::Instant::now() + RESPONSE_WAIT;
    loop {
        let (found, failed) = {
            let network = network.lock().await;
            let request = network.document(id);
            let failed = request.is_some_and(|r| r.error.is_some());
            let found = request.filter(|r| r.response_status.is_some()).cloned();
            (found, failed)
        };
        // A request that failed before its answer gets none.
        if found.is_some() || failed || tokio::time::Instant::now() >= deadline {
            return found;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// The HTTP status of the document a tab shows at `url`, as the page tells
/// it when `asked` ([`crate::util::js::DOCUMENT_STATUS`]): for one whose
/// request the tab's log has not. `None` for a URL that is not http(s), or a
/// page that tells none in time or is at another URL by now, whose status is
/// not the one of `url` (#425).
pub(crate) async fn told_status<E>(
    url: &str,
    asked: impl Future<Output = Result<Value, E>>,
) -> Option<i64> {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return None;
    }
    let told = tokio::time::timeout(RESPONSE_WAIT, asked)
        .await
        .ok()?
        .ok()?;
    let status = told[1].as_i64().filter(|_| told[0] == url)?;
    (status > 0).then_some(status)
}

/// Waits for the event `is_load` picks on `events` until `deadline` (the
/// navigation's start plus [`LOAD_TIMEOUT`]); `false` when it does not come.
/// A navigation command can outlast the protocol's own command timeout
/// (Chrome answers `Page.navigate` only once the response headers arrive,
/// Firefox's `navigate` waits for `load`), so a timed-out command is not a
/// failed navigation: the page may still load within the budget.
pub(crate) async fn load_before<I>(
    events: impl tokio_stream::Stream<Item = I> + Unpin,
    deadline: tokio::time::Instant,
    is_load: impl Fn(&I) -> bool,
) -> bool {
    use tokio_stream::StreamExt;
    let mut events = events;
    let load = async {
        while let Some(event) = events.next().await {
            if is_load(&event) {
                return true;
            }
        }
        false
    };
    tokio::time::timeout_at(deadline, load)
        .await
        .unwrap_or(false)
}

/// What `pick` makes of the first of `events` it makes something of,
/// within `wait`; `None` when none came in time.
pub(crate) async fn first_of<I, T>(
    events: &mut (impl tokio_stream::Stream<Item = I> + Unpin),
    wait: std::time::Duration,
    mut pick: impl FnMut(I) -> Option<T>,
) -> Option<T> {
    use tokio_stream::StreamExt;
    let first = async {
        while let Some(event) = events.next().await {
            if let Some(picked) = pick(event) {
                return Some(picked);
            }
        }
        None
    };
    tokio::time::timeout(wait, first).await.ok().flatten()
}

/// What a finished navigation reports.
#[derive(Debug, Default)]
pub(crate) struct NavigationOutcome {
    /// The committed URL of the top-level document, after redirects.
    pub(crate) url: String,
    /// The request of that document in the tab's log (on Chrome its loader
    /// id), whose HTTP status is the reply's: never another document's, as
    /// when the page goes on to one by script (#425). `None` when the
    /// navigation loaded none, as a move within the page.
    pub(crate) document: Option<String>,
    /// Whether the tab shows the page that it did, moved within itself or not at all, as
    /// far as the browser told.
    pub(crate) same_page: bool,
    /// Protocol ids of the navigation (CDP `frameId`/`loaderId`, BiDi
    /// `navigation`), for agents that correlate them with raw events.
    pub(crate) browser: Value,
    /// Whatever the agent should know (e.g. `load` did not fire in time).
    pub(crate) notes: Vec<String>,
    /// The HTTP status of the document, when the browser reported one.
    pub(crate) status: Option<i64>,
}

impl NavigationOutcome {
    /// That of a tab at `url`, where it loaded nothing.
    pub(crate) fn at(url: &str) -> Self {
        Self {
            url: url.to_string(),
            ..Self::default()
        }
    }

    /// The outcome with the document's HTTP `status`; an error status (400
    /// and up) is also a note, since the page is then the server's error.
    pub(crate) fn with_status(mut self, status: Option<i64>) -> Self {
        if let Some(code) = status.filter(|code| *code >= 400) {
            self.notes.push(format!("the server answered HTTP {code}"));
        }
        self.status = status;
        self
    }

    /// The outcome with `note`, if any.
    pub(crate) fn noting(mut self, note: Option<String>) -> Self {
        self.notes.extend(note);
        self
    }

    /// The reply object: `{url, tab_id, browser}` plus `status` and `notes`
    /// when known.
    pub(crate) fn to_json(&self, tab_id: Option<&str>) -> Value {
        let mut reply = json!({"url": self.url, "tab_id": tab_id, "browser": self.browser});
        if let Some(status) = self.status {
            reply["status"] = json!(status);
        }
        if !self.notes.is_empty() {
            reply["notes"] = json!(self.notes);
        }
        reply
    }

    /// The tool reply: `first_line`, then the reply object as pretty JSON.
    pub(crate) fn reply(&self, first_line: &str, tab_id: Option<&str>) -> CallToolResult {
        let body = serde_json::to_string_pretty(&self.to_json(tab_id)).unwrap_or_default();
        CallToolResult::text_content(vec![format!("{first_line}\n{body}").into()])
    }
}

/// Checks a URL `navigate` or `open_tab` is to load, the same on both
/// browsers (ISSUE-103): an absolute URL with its scheme. A `javascript:`
/// URL runs a script and loads nothing (Chrome answered that the navigation
/// failed though the script ran; Firefox waited 30 s for a `load`), and a
/// URL without a scheme was an error on Chrome and a path of the current
/// site on Firefox. Tabs and line breaks are dropped first, as browsers do
/// (`java\tscript:` is `javascript:`).
pub(crate) fn checked_url(url: &str) -> Result<(), String> {
    let cleaned: String = url
        .trim()
        .chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
        .collect();
    if cleaned.is_empty() {
        return Err("'url' is empty: give an absolute URL such as https://example.com/".into());
    }
    let parsed = url::Url::parse(&cleaned);
    let scheme = match &parsed {
        Ok(parsed) => Some(parsed.scheme().to_string()),
        Err(_) => cleaned.split_once(':').map(|(s, _)| s.to_ascii_lowercase()),
    };
    if scheme.as_deref() == Some("javascript") {
        return Err("A 'javascript:' URL is not a page: navigating to it runs the script in the current page and loads nothing. Run the script with evaluate_js instead.".into());
    }
    if host_and_port(&cleaned, parsed.is_ok()) {
        return Err(format!(
            "'{cleaned}' has no scheme: did you mean http://{cleaned}?"
        ));
    }
    match parsed {
        Ok(_) => Ok(()),
        Err(_) => Err(format!(
            "'{cleaned}' is not an absolute URL: give it with its scheme, like https://example.com/path"
        )),
    }
}

/// Whether `url` is a host and port without a scheme (`localhost:8080/x`,
/// `example.com:8080`, `127.0.0.1:8080`): a port after the first colon,
/// and before it a host the URL parser took for a scheme (`localhost`, or
/// with a dot) or no valid scheme at all. `mailto:123` or `tel:123` are not.
fn host_and_port(url: &str, parsed: bool) -> bool {
    let Some((host, rest)) = url.split_once(':') else {
        return false;
    };
    let port = rest.starts_with(|c: char| c.is_ascii_digit());
    let hostlike = !parsed || host.eq_ignore_ascii_case("localhost") || host.contains('.');
    port && hostlike && !host.contains('/')
}

/// A navigation error ([`crate::backend::BackendError::Navigation`]) of the
/// navigation `open_tab` started: the tab was
/// created and stays open, so the agent can inspect or close it.
pub(crate) fn open_tab_navigation_failed(message: &str, tab_id: &str) -> String {
    let message = message.strip_suffix('.').unwrap_or(message);
    format!("{message}. The tab stays open as {tab_id} (close it with close_tab).")
}

#[cfg(test)]
mod tests {
    /// NAV-08 (#105): only a page on a network address that is not local
    /// leaves --local; pages without a host (blank, error, file and data
    /// pages) do not, and nothing does without --local.
    #[test]
    fn only_remote_network_pages_leave_local_mode() {
        for remote in [
            "http://127.0.0.2:8/m.html",
            "https://example.com/",
            "ws://10.0.0.1/",
        ] {
            assert!(super::left_local(true, remote), "{remote}");
            assert!(!super::left_local(false, remote), "{remote}");
        }
        for stays in [
            "http://127.0.0.1:8/",
            "http://localhost/",
            "about:blank",
            "about:blank#top",
            "about:neterror?e=dnsNotFound&u=http%3A//a.test/",
            "chrome-error://chromewebdata/",
            "file:///tmp/page.html",
            "data:text/html,x",
        ] {
            assert!(!super::left_local(true, stays), "{stays}");
        }
        // The error shows the origin only, and whether the tab was blanked
        let landed = "http://127.0.0.2:8/cb?token=secret";
        let sent = super::left_local_error(landed, true).to_string();
        assert!(
            sent.ends_with("; the tab was sent back to about:blank (http://127.0.0.2:8)"),
            "{sent}"
        );
        let failed = super::left_local_error(landed, false).to_string();
        assert!(
            failed.contains("about:blank failed") && !failed.contains("secret"),
            "{failed}"
        );
    }

    /// ISSUE-50: a page behind HTTP authentication is named as such, with
    /// the scheme and realm of its challenge, and how to log in.
    /// ISSUE-103: absolute URLs pass, also those whose body starts with a
    /// digit (`mailto:123` is not a host and port).
    #[test]
    fn absolute_urls_pass() {
        let urls = [
            "http://a/",
            "https://a/b?c",
            "about:blank",
            "data:text/html,x",
            "file:///etc/hostname",
            "chrome://version",
            "mailto:123",
            "tel:123",
            "data:123",
            "urn:isbn:0451450523",
            "blob:https://a/1",
        ];
        for url in urls {
            assert_eq!(checked_url(url), Ok(()), "{url}");
        }
    }

    /// ISSUE-103: what navigate and open_tab load is checked the same on
    /// both browsers: a javascript: URL points to evaluate_js (tabs and line
    /// breaks do not hide it); a host:port without a scheme suggests
    /// http://; anything else without a scheme is refused.
    #[test]
    fn urls_are_checked_before_navigating() {
        let refused = [
            ("not a url", "is not an absolute URL"),
            ("/relative", "is not an absolute URL"),
            ("", "empty"),
            ("javascript:alert(1)", "evaluate_js"),
            (" JavaScript:void(0)", "evaluate_js"),
            ("java\tscript:alert(1)", "evaluate_js"),
            ("javascript\n:alert(1)", "evaluate_js"),
            ("localhost:8080/x", "http://localhost:8080/x"),
            ("127.0.0.1:8080", "http://127.0.0.1:8080"),
            ("example.com:8080", "http://example.com:8080"),
        ];
        for (url, says) in refused {
            let error = checked_url(url).unwrap_err();
            assert!(error.contains(says), "{url}: {error}");
        }
    }

    /// #303: a 401 asks for a login only with a challenge of a scheme the
    /// browsers answer with one (Basic, Digest, NTLM); Bearer, Negotiate
    /// and the others do not. Chrome reads the first challenge of each
    /// header line, Firefox every one; a comma in quotes splits nothing.
    #[test]
    fn login_challenges_are_told_from_the_others() {
        use super::Reading::{Every, FirstOfEachHeader};
        fn scheme(header: &str, reading: super::Reading) -> Option<&str> {
            login_challenge(header, reading).map(|c| c.scheme)
        }
        // Given challenges of every kind
        for (header, every, first_of_each) in [
            (r#"Basic realm="c""#, Some("Basic"), Some("Basic")),
            (
                r#"digest realm="c", qop="auth", nonce="n""#,
                Some("digest"),
                Some("digest"),
            ),
            ("NTLM", Some("NTLM"), Some("NTLM")),
            ("Negotiate", None, None),
            ("Negotiate YIIBhw==", None, None),
            (r#"Bearer realm="api", error="invalid_token""#, None, None),
            (r#"Custom realm="c""#, None, None),
            (r#"Bearer realm="api, Basic realm=c""#, None, None),
            (
                r#"Bearer realm = "api" , Basic realm="c""#,
                Some("Basic"),
                None,
            ),
            (
                "Bearer realm=\"api\"\nBasic realm=\"c\"",
                Some("Basic"),
                Some("Basic"),
            ),
            (
                "Bearer realm=\"a\\\"b, Basic x\"\nDigest realm=\"c\"",
                Some("Digest"),
                Some("Digest"),
            ),
            ("", None, None),
        ] {
            // Then each reading finds the login the browser would ask for
            assert_eq!(scheme(header, Every), every, "{header}");
            assert_eq!(scheme(header, FirstOfEachHeader), first_of_each, "{header}");
        }
        // And the realm is read, quoted or not
        let basic = login_challenge("Bearer x=1, Basic realm=plain", Every).unwrap();
        assert_eq!(basic.realm, Some("plain"));
    }

    /// #387: a 407 is told as the proxy's, with its own challenge and the
    /// tool that answers it, never as the page's, whose credentials go in
    /// the URL.
    #[test]
    fn a_proxy_asking_for_a_login_is_named() {
        use crate::handler::NetworkRequest;
        // Given a document answered with both challenges
        let headers = serde_json::json!({"Proxy-Authenticate": "Basic realm=\"corp\"", "WWW-Authenticate": "Digest realm=\"site\""});
        let answered = |status: i64| NetworkRequest {
            response_status: Some(status),
            response_headers: Some(headers.clone()),
            ..Default::default()
        };
        // When its status is the proxy's
        let proxy = super::login_required(Some(&answered(407)));
        // Then the proxy asks, and enable_proxy_auth answers it
        assert!(
            proxy.starts_with(r#"the proxy asks for authentication (Basic, realm "corp") and"#),
            "{proxy}"
        );
        assert!(proxy.contains("enable_proxy_auth") && !proxy.contains("user:password@"));
        // And the page asks otherwise
        let page = super::login_required(Some(&answered(401)));
        assert_eq!(page, super::auth_required(Some("Digest realm=\"site\"")));
        assert_eq!(super::login_required(None), super::auth_required(None));
    }

    #[test]
    fn authentication_is_explained() {
        let basic = super::auth_required(Some(r#"Basic realm="staging area", charset="UTF-8""#));
        assert!(
            basic.starts_with(r#"the page asks for HTTP authentication (Basic, realm "staging area") and the browser has no credentials for it or they were rejected"#),
            "{basic}"
        );
        assert!(basic.contains("http://user:password@host/path"), "{basic}");
        let bare = super::auth_required(Some("NTLM"));
        assert!(
            bare.starts_with("the page asks for HTTP authentication (NTLM) and"),
            "{bare}"
        );
        // The challenge named is the one asking for a login (#303)
        let second = super::auth_required(Some(r#"Bearer realm="api", Basic realm="c""#));
        assert!(
            second.starts_with(r#"the page asks for HTTP authentication (Basic, realm "c") and"#),
            "{second}"
        );
        let unknown = super::auth_required(None);
        assert!(
            unknown.starts_with("the page asks for HTTP authentication and"),
            "{unknown}"
        );
    }

    use super::*;

    /// AUD-EV-03 / AUD-EV-04: after a navigation command timed out, `load`
    /// within the remaining budget still counts; nothing until the deadline
    /// is `false`.
    #[tokio::test]
    async fn load_counts_until_the_deadline() {
        let soon = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        let events = tokio_stream::iter(["started", "load"]);
        assert!(load_before(events, soon, |e| *e == "load").await);
        let quiet = tokio_stream::pending::<&str>();
        let past = tokio::time::Instant::now() + std::time::Duration::from_millis(20);
        assert!(!load_before(quiet, past, |e| *e == "load").await);
    }

    /// AUD-EV-11: the document's HTTP status is in the reply; an error
    /// status also gets a note.
    #[test]
    fn reply_has_the_document_status() {
        let ok = NavigationOutcome::default().with_status(Some(200));
        assert_eq!(ok.to_json(None)["status"], 200);
        assert!(ok.to_json(None).get("notes").is_none());
        let missing = NavigationOutcome::default().with_status(Some(404));
        assert_eq!(
            missing.to_json(None)["notes"][0],
            "the server answered HTTP 404"
        );
        let unknown = NavigationOutcome::default().with_status(None);
        assert!(unknown.to_json(None).get("status").is_none());
    }

    /// NAV-01: the reply object has the same keys on both browsers.
    #[test]
    fn reply_has_url_tab_and_browser_ids() {
        // Given a finished navigation
        let outcome = NavigationOutcome {
            url: "http://127.0.0.1:8/final".into(),
            browser: json!({"navigation": "n1"}),
            ..Default::default()
        };
        // When it becomes a reply
        let reply = outcome.to_json(Some("tab-1"));
        // Then it carries the final URL, the tab id and the protocol ids only
        assert_eq!(
            reply,
            json!({"url": "http://127.0.0.1:8/final", "tab_id": "tab-1", "browser": {"navigation": "n1"}})
        );
        // And notes appear only when there are some
        let late = NavigationOutcome {
            notes: vec![NOT_LOADED_NOTE.into()],
            ..outcome
        };
        assert_eq!(late.to_json(None)["notes"][0], NOT_LOADED_NOTE);
    }
}
