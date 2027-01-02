use crate::handler::McpHandler;
use crate::handler::cdp_domains::cdp_target::CdpTarget;
use crate::handler::cdp_domains::page::navigate;
use rust_mcp_sdk::{
    macros,
    schema::{CallToolError, CallToolRequestParams, CallToolResult},
};
use serde_json::{Value, json};

#[macros::mcp_tool(
    name = "cookies",
    description = "Gets, sets or deletes cookies. get and delete pick those sent to the page's URL (or 'url'), or all of a 'domain', optionally by 'name'; values are hidden (value_length) unless show_values."
)]
#[derive(Debug, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema)]
pub struct CookiesTool {
    /// Default: 'default'.
    pub instance_id: Option<String>,
    /// Default: the active tab.
    pub tab_id: Option<String>,
    /// get, set or delete.
    pub action: CookieAction,
    /// Cookie name: required for set, a filter otherwise.
    pub name: Option<String>,
    /// Value: required for set.
    pub value: Option<String>,
    /// URL the cookies are for. Default: the page's.
    pub url: Option<String>,
    /// A domain instead of a URL, with its subdomains.
    pub domain: Option<String>,
    /// Path (set). Default: '/'.
    pub path: Option<String>,
    /// Unix seconds (set). Default: a session cookie.
    pub expires: Option<f64>,
    /// Hidden from JavaScript (set). Default: false.
    pub http_only: Option<bool>,
    /// HTTPS only (set). Default: false.
    pub secure: Option<bool>,
    /// SameSite (set). Default: the browser's.
    pub same_site: Option<SameSite>,
    /// Return the values (get). Default: false.
    pub show_values: Option<bool>,
}

/// The `action` of `cookies`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema,
)]
pub enum CookieAction {
    /// List cookies.
    #[serde(rename = "get")]
    Get,
    /// Set one cookie.
    #[serde(rename = "set")]
    Set,
    /// Delete cookies.
    #[serde(rename = "delete")]
    Delete,
}

/// A cookie's SameSite.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema,
)]
pub enum SameSite {
    /// Same site only.
    Strict,
    /// Same site, and top-level navigations from other sites.
    Lax,
    /// Every request (needs 'secure').
    None,
}

impl SameSite {
    fn name(self) -> &'static str {
        match self {
            Self::Strict => "Strict",
            Self::Lax => "Lax",
            Self::None => "None",
        }
    }
}

/// Most cookies `get` returns.
const MAX_COOKIES: usize = 200;

/// A cookie as both browsers report it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Cookie {
    pub(crate) name: String,
    pub(crate) value: String,
    pub(crate) domain: String,
    pub(crate) path: String,
    /// Unix seconds; `None` for a session cookie.
    pub(crate) expires: Option<f64>,
    pub(crate) http_only: bool,
    pub(crate) secure: bool,
    pub(crate) same_site: Option<String>,
    /// Chrome's `partitionKey` of a Partitioned (CHIPS) cookie, which
    /// `Network.deleteCookies` needs to name it (#316).
    pub(crate) partition_key: Option<Value>,
}

impl Cookie {
    /// From a CDP `Network.Cookie`.
    pub(crate) fn from_cdp(raw: &Value) -> Self {
        let text = |key: &str| raw[key].as_str().unwrap_or_default().to_string();
        let session = raw["session"].as_bool().unwrap_or(false);
        Self {
            name: text("name"),
            value: text("value"),
            domain: text("domain"),
            path: text("path"),
            expires: raw["expires"].as_f64().filter(|e| !session && *e > 0.0),
            http_only: raw["httpOnly"].as_bool().unwrap_or(false),
            secure: raw["secure"].as_bool().unwrap_or(false),
            same_site: raw["sameSite"].as_str().map(str::to_string),
            partition_key: raw.get("partitionKey").filter(|k| !k.is_null()).cloned(),
        }
    }

    /// From a BiDi `network.Cookie` (a binary value is shown as base64).
    pub(crate) fn from_bidi(raw: &Value) -> Self {
        let text = |key: &str| raw[key].as_str().unwrap_or_default().to_string();
        // `default`: no attribute, which Chrome reports as no `sameSite`.
        let set = raw["sameSite"]
            .as_str()
            .filter(|s| !s.eq_ignore_ascii_case("default"));
        let same_site = set.map(|s| {
            let mut name: Vec<char> = s.chars().collect();
            if let Some(first) = name.first_mut() {
                *first = first.to_ascii_uppercase();
            }
            name.into_iter().collect()
        });
        Self {
            name: text("name"),
            value: raw["value"]["value"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
            domain: text("domain"),
            path: text("path"),
            expires: raw["expiry"].as_f64(),
            http_only: raw["httpOnly"].as_bool().unwrap_or(false),
            secure: raw["secure"].as_bool().unwrap_or(false),
            same_site,
            partition_key: None,
        }
    }

    /// Whether it belongs to `domain` or one of its subdomains, as RFC 6265
    /// §5.1.3 domain-matches: an IP address has no subdomains, so only the
    /// whole address selects its cookies (#353: `0.0.1` selected those of
    /// `127.0.0.1`).
    fn of_domain(&self, domain: &str) -> bool {
        let wanted = domain.trim_start_matches('.').to_ascii_lowercase();
        let own = self.domain.trim_start_matches('.').to_ascii_lowercase();
        own == wanted || (!is_ip_address(&own) && own.ends_with(&format!(".{wanted}")))
    }

    /// Whether a request to `url` would carry it (domain, path, secure).
    pub(crate) fn sent_to(&self, url: &str) -> bool {
        let Ok(parsed) = url::Url::parse(url) else {
            return false;
        };
        let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
        let own = self.domain.to_ascii_lowercase();
        let host_ok = if let Some(parent) = own.strip_prefix('.') {
            host == parent || host.ends_with(&own)
        } else {
            host == own
        };
        host_ok && path_matches(parsed.path(), &self.path) && (!self.secure || secure_url(&parsed))
    }

    fn to_json(&self, show_value: bool) -> Value {
        let mut out = json!({
            "name": self.name, "domain": self.domain, "path": self.path,
            "expires": self.expires, "http_only": self.http_only, "secure": self.secure,
            "same_site": self.same_site, "size": self.name.len() + self.value.len(),
        });
        if show_value {
            out["value"] = json!(self.value);
        } else {
            out["value_length"] = json!(self.value.len());
        }
        out
    }
}

impl CookiesTool {
    /// Checks the arguments (before any browser work).
    pub(crate) fn check_arguments(&self) -> Result<(), CallToolError> {
        let fail = |message: &str| Err(CallToolError::from_message(message));
        if self.action == CookieAction::Set && (self.name.is_none() || self.value.is_none()) {
            return fail("'set' needs 'name' and 'value'");
        }
        if self.url.is_some() && self.domain.is_some() {
            return fail("give 'url' or 'domain', not both");
        }
        Ok(())
    }

    /// The URL the call is about: 'url', else the page's.
    pub(crate) fn url_or(&self, page: &str) -> String {
        self.url.clone().unwrap_or_else(|| page.to_string())
    }

    /// The cookies the filters select from `all` (those sent to `url`
    /// unless 'domain' is given; 'name' when given).
    pub(crate) fn select(&self, all: Vec<Cookie>, url: &str) -> Vec<Cookie> {
        all.into_iter()
            .filter(|c| match &self.domain {
                Some(domain) => c.of_domain(domain),
                None => c.sent_to(url),
            })
            .filter(|c| self.name.as_ref().is_none_or(|n| *n == c.name))
            .collect()
    }

    /// `get`'s reply (shared by every browser).
    pub(crate) fn listed(&self, cookies: &[Cookie], url: &str) -> CallToolResult {
        let show = self.show_values.unwrap_or(false);
        let shown: Vec<Value> = cookies
            .iter()
            .take(MAX_COOKIES)
            .map(|c| c.to_json(show))
            .collect();
        let scope = self
            .domain
            .as_ref()
            .map_or_else(|| format!("sent to {url}"), |d| format!("of {d}"));
        let mut first = format!("{} cookie(s) {scope}", cookies.len());
        if cookies.len() > MAX_COOKIES {
            first.push_str(&format!(" (showing {MAX_COOKIES})"));
        }
        if !show && !cookies.is_empty() {
            first.push_str("; values hidden (show_values: true returns them)");
        }
        let body = serde_json::to_string_pretty(&json!({ "cookies": shown })).unwrap_or_default();
        CallToolResult::text_content(vec![format!("{first}.\n{body}").into()])
    }

    /// `set`'s reply at `now` (Unix seconds), for a cookie the browser was told
    /// to keep until `expires`. One whose `expires` has passed is how a server
    /// deletes one: the browser takes it and keeps none (#390: the reply said
    /// it was set).
    pub(crate) fn set_reply(
        &self,
        target: &str,
        (expires, now): (Option<f64>, f64),
    ) -> CallToolResult {
        let name = self.name.as_deref().unwrap_or_default();
        let text = if expires.is_some_and(|expires| expires <= now) {
            format!(
                "No cookie '{name}' is kept for {target}: its 'expires' has passed, so the browser removed the one of that name and path, if there was one."
            )
        } else {
            format!("Set cookie '{name}' for {target}.")
        };
        CallToolResult::text_content(vec![text.into()])
    }

    /// Where 'set' put `cookie`: its domain, or `url`.
    pub(crate) fn set_place(&self, cookie: &Cookie, url: &str) -> String {
        if self.domain.is_some() {
            format!("domain {}", cookie.domain)
        } else {
            url.to_string()
        }
    }

    /// The cookie 'set' sets, for `url` (when no 'domain' is given).
    pub(crate) fn wanted(&self, url: &str) -> Cookie {
        let host = url::Url::parse(url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .unwrap_or_default();
        Cookie {
            name: self.name.clone().unwrap_or_default(),
            value: self.value.clone().unwrap_or_default(),
            domain: self
                .domain
                .as_deref()
                .map_or(host, |d| self.with_subdomains(d)),
            path: self.path.clone().unwrap_or_else(|| "/".into()),
            // Chrome takes a negative one for a session cookie (#390).
            expires: self.expires.map(|expires| expires.max(0.0)),
            http_only: self.http_only.unwrap_or(false),
            secure: self.secure.unwrap_or(false),
            same_site: self.same_site.map(|s| s.name().to_string()),
            partition_key: None,
        }
    }

    /// The domain 'set' gives the browser for `domain`: with the leading
    /// dot that sends the cookie to its subdomains too, without which both
    /// browsers keep it for that host alone (#391). As given when no cookie
    /// can be of its subdomains: an IP address, a public suffix (`co.uk`,
    /// `localhost`), a `__Host-` cookie. Firefox refuses a dot there.
    fn with_subdomains(&self, domain: &str) -> String {
        let host = domain.to_ascii_lowercase();
        let name = self.name.as_deref().unwrap_or_default();
        let host_only = domain.starts_with('.')
            || is_ip_address(domain)
            || psl::domain_str(&host).is_none()
            || name.to_ascii_lowercase().starts_with("__host-");
        if host_only {
            domain.to_string()
        } else {
            format!(".{domain}")
        }
    }

    pub async fn handle(
        params: CallToolRequestParams,
        handler: &McpHandler,
    ) -> Result<CallToolResult, CallToolError> {
        let args: CookiesTool = crate::handler::parse_args(params)?;
        args.check_arguments()?;
        let target =
            crate::handler::resolve_target(handler, args.instance_id.clone(), args.tab_id.clone())
                .await?;
        let url = args.url_or(&page_url(&target).await?);
        let stored = chrome_cookies(&target, &args, &url);
        match args.action {
            CookieAction::Get => Ok(args.listed(&stored.await?, &url)),
            CookieAction::Set => chrome_set(&target, &args, &url).await,
            CookieAction::Delete => {
                let found = stored.await?;
                for cookie in &found {
                    let params = chrome_delete(cookie);
                    crate::handler::send_or(&target, "Network.deleteCookies", params, "CDP Error")
                        .await?;
                }
                Ok(deleted_reply(&found))
            }
        }
    }
}

/// The URL of the page of `target`; the one the browser tells while the tab is
/// on its way to another page, as the page does not answer.
async fn page_url(target: &CdpTarget) -> Result<String, CallToolError> {
    // As text: the error type is not `Send` across the await below.
    let page = crate::handler::snippet_value(target, "location.href").await;
    let error = match page.map_err(|e| e.to_string()) {
        Ok(page) => return Ok(page.as_str().unwrap_or_default().to_string()),
        Err(error) => error,
    };
    let shown = match target.leaving().await {
        Some(_) => navigate::committed_url(target).await,
        None => None,
    };
    shown.ok_or_else(|| CallToolError::from_message(error))
}

/// `Network.deleteCookies`' params for `cookie`: without its partition
/// key, Chrome deletes only the unpartitioned cookie of that name, domain
/// and path, and keeps a Partitioned one (#316).
fn chrome_delete(cookie: &Cookie) -> Value {
    let mut params = json!({"name": cookie.name, "domain": cookie.domain, "path": cookie.path});
    if let Some(key) = &cookie.partition_key {
        params["partitionKey"] = key.clone();
    }
    params
}

/// The cookies `args` select on Chrome: those sent to `url`
/// (`Network.getCookies`), or for a 'domain' all the tab can have
/// (`Network.getAllCookies`). Its successor, `Storage.getCookies`, lists
/// the browser's own when asked in an isolated tab, and knows no incognito
/// window of the user's by the id of its context (#384, Chrome 158).
async fn chrome_cookies(
    target: &CdpTarget,
    args: &CookiesTool,
    url: &str,
) -> Result<Vec<Cookie>, CallToolError> {
    let (method, params) = match args.domain {
        None => ("Network.getCookies", json!({ "urls": [url] })),
        Some(_) => ("Network.getAllCookies", json!({})),
    };
    let reply = crate::handler::send_or(target, method, params, "CDP Error").await?;
    let raw = reply.result.unwrap_or_default();
    let all = raw["cookies"]
        .as_array()
        .map(|c| c.iter().map(Cookie::from_cdp).collect())
        .unwrap_or_default();
    Ok(args.select(all, url))
}

/// `Network.setCookie` for `args`.
async fn chrome_set(
    target: &CdpTarget,
    args: &CookiesTool,
    url: &str,
) -> Result<CallToolResult, CallToolError> {
    let cookie = args.wanted(url);
    let mut params = json!({
        "name": cookie.name, "value": cookie.value, "path": cookie.path,
        "secure": cookie.secure, "httpOnly": cookie.http_only,
    });
    let place = args.set_place(&cookie, url);
    if args.domain.is_some() {
        params["domain"] = json!(cookie.domain);
    } else {
        params["url"] = json!(url);
    }
    if let Some(expires) = cookie.expires {
        params["expires"] = json!(expires);
    }
    if let Some(same_site) = &cookie.same_site {
        params["sameSite"] = json!(same_site);
    }
    let reply = crate::handler::send_or(target, "Network.setCookie", params, "CDP Error").await?;
    if reply.result.as_ref().and_then(|r| r["success"].as_bool()) == Some(false) {
        return Err(CallToolError::from_message(
            "Chrome refused the cookie (an invalid domain for the URL, or SameSite=None without 'secure')",
        ));
    }
    Ok(args.set_reply(&place, (cookie.expires, now())))
}

/// The current Unix time in seconds, as `expires` counts it.
pub(crate) fn now() -> f64 {
    crate::handler::now_ms() / 1000.0
}

/// `delete`'s reply (shared by every browser).
pub(crate) fn deleted_reply(deleted: &[Cookie]) -> CallToolResult {
    let names: Vec<String> = deleted
        .iter()
        .map(|c| format!("{} ({})", c.name, c.domain))
        .collect();
    let text = if names.is_empty() {
        "No cookie matched; nothing was deleted.".to_string()
    } else {
        format!("Deleted {} cookie(s): {}.", names.len(), names.join(", "))
    };
    CallToolResult::text_content(vec![text.into()])
}

/// Whether browsers send a Secure cookie to `url`: over https, and over
/// http to a loopback host (127.0.0.0/8, `[::1]`, `localhost` and its
/// subdomains), which Chrome and Firefox treat as secure (#220).
fn secure_url(url: &url::Url) -> bool {
    match (url.scheme(), url.host()) {
        ("https", _) => true,
        ("http", Some(url::Host::Ipv4(ip))) => ip.is_loopback(),
        ("http", Some(url::Host::Ipv6(ip))) => ip.is_loopback(),
        ("http", Some(url::Host::Domain(host))) => {
            let host = host.to_ascii_lowercase();
            host == "localhost" || host.ends_with(".localhost")
        }
        _ => false,
    }
}

/// Whether a cookie's domain is an IP address (`127.0.0.1`, `[::1]`).
fn is_ip_address(host: &str) -> bool {
    let bare = host.strip_prefix('[').and_then(|h| h.strip_suffix(']'));
    bare.unwrap_or(host).parse::<std::net::IpAddr>().is_ok()
}

/// RFC 6265 §5.1.4 path-match: a cookie with path `/app` goes to `/app`
/// and `/app/page`, not to `/application` (#143).
fn path_matches(request: &str, cookie: &str) -> bool {
    request
        .strip_prefix(cookie)
        .is_some_and(|rest| rest.is_empty() || cookie.ends_with('/') || rest.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ISSUE-80: a cookie without `SameSite` has `same_site: null` on both
    /// browsers (Firefox said `"Default"`).
    #[test]
    fn unset_same_site_is_null() {
        let bidi = |same_site: &str| json!({"name": "a", "value": {"type": "string", "value": "1"}, "domain": "a", "path": "/", "sameSite": same_site});
        assert_eq!(Cookie::from_bidi(&bidi("default")).same_site, None);
        assert_eq!(
            Cookie::from_bidi(&bidi("lax")).same_site.as_deref(),
            Some("Lax")
        );
        assert_eq!(Cookie::from_cdp(&json!({"name": "a"})).same_site, None);
    }

    fn cookie(name: &str, domain: &str, path: &str, secure: bool) -> Cookie {
        Cookie {
            name: name.into(),
            value: "s3cret-token".into(),
            domain: domain.into(),
            path: path.into(),
            expires: None,
            http_only: true,
            secure,
            same_site: Some("Lax".into()),
            partition_key: None,
        }
    }

    fn tool(args: Value) -> CookiesTool {
        serde_json::from_value(args).unwrap()
    }

    /// ISSUE-8: a cookie is sent to a URL by domain (host-only or with
    /// subdomains), path and secure, as browsers decide.
    #[test]
    fn cookies_are_matched_like_browsers_do() {
        let url = "https://app.example.com/account/settings";
        assert!(cookie("a", "app.example.com", "/", false).sent_to(url));
        assert!(cookie("a", ".example.com", "/account", true).sent_to(url));
        assert!(
            !cookie("a", "example.com", "/", false).sent_to(url),
            "host-only of the parent"
        );
        assert!(!cookie("a", ".example.com", "/admin", false).sent_to(url));
        assert!(!cookie("a", ".example.com", "/", true).sent_to("http://app.example.com/"));
        assert!(cookie("a", ".example.com", "/", false).of_domain("example.com"));
        assert!(cookie("a", "app.example.com", "/", false).of_domain("example.com"));
        assert!(!cookie("a", "notexample.com", "/", false).of_domain("example.com"));
    }

    /// #353: a `domain` selects its own cookies and its subdomains'; an IP
    /// address has no subdomains (RFC 6265 §5.1.3), so a trailing part of
    /// one (`0.0.1`, `1`) selects none of its cookies.
    #[test]
    fn an_ip_address_has_no_subdomains() {
        // Given cookies of an IPv4 address, an IPv6 address and a host name
        let v4 = cookie("a", "127.0.0.1", "/", false);
        let v6 = cookie("b", "[::1]", "/", false);
        let host = cookie("c", "app.example.com", "/", false);
        // When a domain selects them
        // Then the IP addresses match only whole
        assert!(v4.of_domain("127.0.0.1") && v6.of_domain("[::1]"));
        for part in ["0.0.1", "1", ".0.0.1", "0.1"] {
            assert!(!v4.of_domain(part), "{part}");
        }
        assert!(!v6.of_domain("1]"));
        // And a host name still matches its parent domains
        assert!(host.of_domain("example.com") && host.of_domain("com"));
        // And the selection of the tool follows it
        let suffix = tool(json!({"action": "get", "domain": "0.0.1"}));
        assert!(suffix.select(vec![v4], "http://127.0.0.1/").is_empty());
    }

    /// #220: browsers store and send a Secure cookie over http to a
    /// loopback host (127.0.0.0/8, [::1], localhost and its subdomains),
    /// which they treat as secure; over http to any other host, never.
    #[test]
    fn secure_cookies_are_sent_to_loopback_hosts_over_http() {
        // Given Secure cookies of loopback hosts
        let secure = |host: &str| cookie("sec", host, "/", true);
        // Then they go to those hosts over http and https
        for (host, url) in [
            ("127.0.0.1", "http://127.0.0.1:8080/page.html"),
            ("127.1.2.3", "http://127.1.2.3/"),
            ("[::1]", "http://[::1]:3000/"),
            ("localhost", "http://localhost:3000/"),
            ("app.localhost", "http://app.localhost/"),
            ("localhost", "https://localhost/"),
        ] {
            assert!(secure(host).sent_to(url), "{url}");
        }
        // And not to other hosts over http
        for (host, url) in [
            ("example.com", "http://example.com/"),
            ("localhost.example.com", "http://localhost.example.com/"),
            ("10.0.0.1", "http://10.0.0.1/"),
        ] {
            assert!(!secure(host).sent_to(url), "{url}");
        }
    }

    /// #143: a cookie's path matches whole path segments (RFC 6265
    /// path-match): `/app` goes to `/app` and `/app/page`, not to
    /// `/application`.
    #[test]
    fn cookie_paths_match_whole_segments() {
        let url = "https://app.example.com/account/settings";
        assert!(!cookie("a", ".example.com", "/acc", false).sent_to(url));
        assert!(cookie("a", ".example.com", "/account/", false).sent_to(url));
        assert!(cookie("a", ".example.com", "/account/settings", false).sent_to(url));
        let app = |page: &str| cookie("a", "h", "/app", false).sent_to(&format!("http://h{page}"));
        assert!(app("/app") && app("/app/page") && !app("/application/page"));
    }

    /// ISSUE-8: values stay hidden unless asked for; the filters select.
    #[test]
    fn values_are_hidden_unless_asked() {
        let all = vec![
            cookie("sid", ".example.com", "/", false),
            cookie("other", "x.org", "/", false),
        ];
        let get = tool(json!({"action": "get"}));
        let selected = get.select(all.clone(), "https://example.com/");
        assert_eq!(selected.len(), 1);
        let text = crate::handler::cdp_domains::tests::reply_text(
            &get.listed(&selected, "https://example.com/"),
        );
        assert!(
            text.starts_with("1 cookie(s) sent to https://example.com/; values hidden"),
            "{text}"
        );
        assert!(
            !text.contains("s3cret-token") && text.contains("\"value_length\": 12"),
            "{text}"
        );
        let shown = tool(json!({"action": "get", "show_values": true}));
        let text = crate::handler::cdp_domains::tests::reply_text(&shown.listed(&selected, "u"));
        assert!(text.contains("\"value\": \"s3cret-token\""), "{text}");
        let named = tool(json!({"action": "get", "domain": "x.org", "name": "nope"}));
        assert!(named.select(all, "https://example.com/").is_empty());
    }

    /// ISSUE-8: 'set' needs a name and a value; 'url' and 'domain' exclude
    /// each other.
    #[test]
    fn arguments_are_checked() {
        let error = |args: Value| tool(args).check_arguments().unwrap_err().to_string();
        assert!(error(json!({"action": "set", "name": "a"})).contains("needs 'name' and 'value'"));
        assert!(
            error(json!({"action": "get", "url": "https://a/", "domain": "a"}))
                .contains("not both")
        );
    }

    /// #391: a `domain` reaches its subdomains, as its description says: it
    /// is set with the leading dot that makes a domain cookie. A host no
    /// domain cookie can be of (an IP address, a public suffix, a host of
    /// one label) and a `__Host-` name keep it as given, as Firefox refuses
    /// their dot.
    #[test]
    fn a_domain_is_set_with_its_subdomains() {
        // Given a 'set' with a domain
        let domain = |name: &str, domain: &str| {
            let args = json!({"action": "set", "name": name, "value": "1", "domain": domain});
            tool(args).wanted("http://page.test/").domain
        };
        // When the domain can have subdomains, Then it gets its dot, once
        for (given, wanted) in [
            ("app.localhost", ".app.localhost"),
            (".app.localhost", ".app.localhost"),
            ("example.com", ".example.com"),
            ("Shop.Example.co.uk", ".Shop.Example.co.uk"),
            ("me.github.io", ".me.github.io"),
        ] {
            assert_eq!(domain("d", given), wanted);
        }
        // And one that cannot is left as it is
        for given in [
            "127.0.0.1",
            "[::1]",
            "::1",
            "localhost",
            "com",
            "co.uk",
            "github.io",
        ] {
            assert_eq!(domain("d", given), given);
        }
        assert_eq!(domain("__Host-id", "example.com"), "example.com");
        // And without a domain the cookie is of the URL's host alone
        let own = tool(json!({"action": "set", "name": "d", "value": "1"}));
        assert_eq!(
            own.wanted("https://app.example.com/").domain,
            "app.example.com"
        );
    }

    /// #390: a 'set' whose `expires` has passed says that the browser keeps
    /// no cookie, not that one was set; Chrome took a negative one for a
    /// session cookie, so it goes as 0, as on Firefox.
    #[test]
    fn a_past_expires_is_not_reported_as_set() {
        use crate::handler::cdp_domains::tests::reply_text;
        // Given a clock at 1000 s
        let set = |expires: Value| {
            tool(json!({"action": "set", "name": "past", "value": "x", "expires": expires}))
        };
        // When a cookie is set to expire by then
        for expires in [json!(-5), json!(0), json!(999.5), json!(1000)] {
            let args = set(expires);
            let sent = args.wanted("http://a/").expires;
            let text = reply_text(&args.set_reply("http://a/", (sent, 1000.0)));
            // Then the reply says that none is kept
            assert!(
                text.starts_with("No cookie 'past' is kept for http://a/"),
                "{text}"
            );
            assert!(text.contains("'expires' has passed"), "{text}");
        }
        // And one that expires later, or never, is set
        for expires in [json!(1001), Value::Null] {
            let args = set(expires);
            let sent = args.wanted("http://a/").expires;
            let text = reply_text(&args.set_reply("http://a/", (sent, 1000.0)));
            assert_eq!(text, "Set cookie 'past' for http://a/.");
        }
        assert_eq!(set(json!(-5)).wanted("http://a/").expires, Some(0.0));
    }

    /// ISSUE-8 (Chrome): get asks Network.getCookies for the page's URL;
    /// set sends the cookie with the page's URL.
    #[tokio::test]
    async fn chrome_reads_and_sets_cookies() {
        let mock = crate::handler::cdp_domains::tests::spawn_recording_mock().await;
        mock.respond_with(
            "Runtime.evaluate",
            |_| json!({"result": {"result": {"type": "string", "value": "https://example.com/a"}}}),
        );
        mock.respond_with("Network.getCookies", |_| {
            json!({"cookies": [{"name": "sid", "value": "v", "domain": "example.com", "path": "/", "expires": -1, "session": true, "httpOnly": true, "secure": true, "sameSite": "Lax"}]})
        });
        mock.respond_with("Network.setCookie", |_| json!({"success": true}));
        let handler = crate::handler::cdp_domains::tests::mock_handler(mock.http_port);
        let call = |args| crate::handler::cdp_domains::tests::call("cookies", args);
        let listed = CookiesTool::handle(call(json!({"action": "get"})), &handler)
            .await
            .unwrap();
        let text = crate::handler::cdp_domains::tests::reply_text(&listed);
        assert!(
            text.starts_with("1 cookie(s) sent to https://example.com/a"),
            "{text}"
        );
        assert_eq!(
            mock.commands_named("Network.getCookies")[0].params,
            json!({"urls": ["https://example.com/a"]})
        );
        let set = json!({"action": "set", "name": "theme", "value": "dark"});
        let reply = CookiesTool::handle(call(set), &handler).await.unwrap();
        assert_eq!(
            crate::handler::cdp_domains::tests::reply_text(&reply),
            "Set cookie 'theme' for https://example.com/a."
        );
        let sent = &mock.commands_named("Network.setCookie")[0].params;
        assert_eq!(
            (sent["url"].clone(), sent["path"].clone()),
            (json!("https://example.com/a"), json!("/"))
        );
    }

    /// #384 (Chrome): a domain's cookies are asked in the tab itself, which
    /// may be an isolated one: `Storage.getCookies` lists the browser's own
    /// there too, which `delete` then deleted.
    #[tokio::test]
    async fn the_cookies_of_a_domain_are_asked_in_the_tab() {
        use crate::handler::cdp_domains::tests::{call, reply_text, spawn_recording_mock};
        // Given two tabs
        let mock = spawn_recording_mock().await;
        mock.respond_with(
            "Runtime.evaluate",
            |_| json!({"result": {"result": {"type": "string", "value": "http://a.test/"}}}),
        );
        mock.respond_with("Network.getAllCookies", |_| {
            let cookie =
                |name, domain| json!({"name": name, "value": "1", "domain": domain, "path": "/"});
            json!({"cookies": [cookie("mine", ".a.test"), cookie("theirs", "b.test")]})
        });
        let handler = crate::handler::cdp_domains::tests::mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        for target in ["T-page-1", "T-page-2"] {
            let register = crate::handler::cdp_domains::tests::register_target_on;
            let tab = register(&session, mock.http_port, target).await;
            // When the domain's cookies are listed in one
            let args = json!({"action": "get", "domain": "a.test", "tab_id": tab});
            let reply = CookiesTool::handle(call("cookies", args), &handler).await;
            // Then they are asked in that tab, and the others left out
            let reply = reply_text(&reply.unwrap());
            assert!(reply.starts_with("1 cookie(s) of a.test"), "{reply}");
            assert!(reply.contains("\"name\": \"mine\""), "{reply}");
            let asked = mock.commands_named("Network.getAllCookies");
            let there = crate::util::sync::read(&session.tabs).tabs[&tab]
                .tab
                .session_id()
                .to_string();
            assert_eq!(asked.last().unwrap().session_id, Some(there));
        }
    }

    /// #316 (Chrome): delete names a Partitioned (CHIPS) cookie with the
    /// partition key Chrome reported, which `Network.deleteCookies` needs
    /// to remove it; an unpartitioned cookie is named without one.
    #[tokio::test]
    async fn chrome_deletes_a_partitioned_cookie_by_its_partition_key() {
        // Given a page with a Partitioned cookie and an unpartitioned one
        let mock = crate::handler::cdp_domains::tests::spawn_recording_mock().await;
        mock.respond_with(
            "Runtime.evaluate",
            |_| json!({"result": {"result": {"type": "string", "value": "http://127.0.0.1:8080/"}}}),
        );
        let key = json!({"topLevelSite": "http://127.0.0.1", "hasCrossSiteAncestor": false});
        let chip = json!({"name": "chip", "value": "1", "domain": "127.0.0.1", "path": "/", "secure": true, "sameSite": "None", "partitionKey": key});
        let plain = json!({"name": "plain", "value": "2", "domain": "127.0.0.1", "path": "/"});
        mock.respond_with(
            "Network.getCookies",
            move |_| json!({"cookies": [chip.clone(), plain.clone()]}),
        );
        mock.respond_with("Network.deleteCookies", |_| json!({}));
        let handler = crate::handler::cdp_domains::tests::mock_handler(mock.http_port);
        // When both are deleted
        let call = crate::handler::cdp_domains::tests::call("cookies", json!({"action": "delete"}));
        let reply = CookiesTool::handle(call, &handler).await.unwrap();
        // Then the Partitioned one is named with its key, the other without
        let sent: Vec<Value> = mock
            .commands_named("Network.deleteCookies")
            .into_iter()
            .map(|c| c.params)
            .collect();
        assert_eq!(
            sent,
            vec![
                json!({"name": "chip", "domain": "127.0.0.1", "path": "/", "partitionKey": key}),
                json!({"name": "plain", "domain": "127.0.0.1", "path": "/"}),
            ]
        );
        assert_eq!(
            crate::handler::cdp_domains::tests::reply_text(&reply),
            "Deleted 2 cookie(s): chip (127.0.0.1), plain (127.0.0.1)."
        );
    }
}
