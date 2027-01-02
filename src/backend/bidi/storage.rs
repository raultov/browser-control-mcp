//! The Firefox implementation of `cookies` (BiDi `storage.*`, see
//! [`partitions`]) and `web_storage` (the shared snippet), with the same
//! filters and replies as on Chrome.

use super::page;
use super::tools::{ids, target};
use crate::handler::cdp_domains::storage::cookies::{
    Cookie, CookieAction, CookiesTool, deleted_reply, now,
};
use crate::handler::cdp_domains::storage::web_storage::WebStorageTool;
use crate::handler::{McpHandler, parse_args};
use bidi_browser_lite::Tab;
use rust_mcp_sdk::schema::{CallToolError, CallToolRequestParams, CallToolResult};
use serde_json::{Value, json};

type ToolResult = Result<CallToolResult, CallToolError>;

/// `cookies`.
pub(crate) async fn cookies(params: CallToolRequestParams, handler: &McpHandler) -> ToolResult {
    let args: CookiesTool = parse_args(params)?;
    args.check_arguments()?;
    let (_, _, tab) = target(handler, &ids(&args.instance_id, &args.tab_id)).await?;
    let tab = &tab.tab;
    let page_url = page::run_snippet(tab, "location.href").await?;
    let url = args.url_or(page_url.as_str().unwrap_or_default());
    match args.action {
        CookieAction::Get => {
            let kept_in = partitions(tab, &args).await?;
            let found = args.select(all_cookies(tab, &kept_in).await?, &url);
            Ok(args.listed(&found, &url))
        }
        CookieAction::Set => {
            let mut cookie = args.wanted(&url);
            let at = now();
            cookie.expires = cookie.expires.map(|expires| whole_second(expires, at));
            set_cookie(tab, &cookie).await?;
            let place = args.set_place(&cookie, &url);
            Ok(args.set_reply(&place, (cookie.expires, now())))
        }
        CookieAction::Delete => {
            let kept_in = partitions(tab, &args).await?;
            let found = args.select(all_cookies(tab, &kept_in).await?, &url);
            for cookie in &found {
                delete_cookie(tab, cookie, &kept_in).await?;
            }
            Ok(deleted_reply(&found))
        }
    }
}

/// The storage partitions with the cookies `args` select. The tab's own has
/// those its page sends: of its site, and what other sites keep under it,
/// but no other cookie of theirs (Firefox 162). So for a `url` the one of
/// that origin is asked too, and for a `domain` every one of the tab's user
/// context: from another site `get` listed none, and `delete` left them.
async fn partitions(tab: &Tab, args: &CookiesTool) -> Result<Vec<Value>, CallToolError> {
    if args.domain.is_some() {
        return Ok(vec![unpartitioned(tab).await?]);
    }
    let mut partitions = vec![json!({"type": "context", "context": tab.context_id()})];
    let url = args
        .url
        .as_deref()
        .and_then(|url| url::Url::parse(url).ok());
    if let Some(origin) = url.map(|url| url.origin()).filter(url::Origin::is_tuple) {
        let mut there = unpartitioned(tab).await?;
        there["sourceOrigin"] = json!(origin.ascii_serialization());
        partitions.push(there);
    }
    Ok(partitions)
}

/// The tab's user context, whatever the site: every cookie of it to `get`
/// and `delete`, and where `set` writes, as the page's own cookies are
/// there. A tab's partition names its origin too, and Firefox 162 sets a
/// cookie there apart from the page's cookie of the same name, domain and
/// path: the page then sent both (#317).
async fn unpartitioned(tab: &Tab) -> Result<Value, CallToolError> {
    let params = json!({"root": tab.context_id(), "maxDepth": 0});
    let tree = page::command(tab, "browsingContext.getTree", params).await?;
    let user_context = tree
        .pointer("/contexts/0/userContext")
        .and_then(Value::as_str)
        .unwrap_or("default");
    Ok(json!({"type": "storageKey", "userContext": user_context}))
}

/// Every cookie of `partitions`, one that several have once.
async fn all_cookies(tab: &Tab, partitions: &[Value]) -> Result<Vec<Cookie>, CallToolError> {
    let mut all: Vec<Cookie> = Vec::new();
    for partition in partitions {
        let params = json!({ "partition": partition });
        let reply = page::command(tab, "storage.getCookies", params).await?;
        let kept = reply["cookies"].as_array().into_iter().flatten();
        let new: Vec<Cookie> = kept
            .map(Cookie::from_bidi)
            .filter(|cookie| !all.contains(cookie))
            .collect();
        all.extend(new);
    }
    Ok(all)
}

/// Deletes `cookie` from each of `partitions`.
async fn delete_cookie(
    tab: &Tab,
    cookie: &Cookie,
    partitions: &[Value],
) -> Result<(), CallToolError> {
    let filter = json!({"name": cookie.name, "domain": cookie.domain, "path": cookie.path});
    for partition in partitions {
        let params = json!({"filter": filter, "partition": partition});
        page::command(tab, "storage.deleteCookies", params).await?;
    }
    Ok(())
}

/// The whole second a cookie that expires at `expires` is given to Firefox
/// with, which takes no fraction: the next one, so it is kept until `expires`
/// as on Chrome, unless that has passed by `now`. One later in the second under
/// way was given the start of it, which has passed: none was kept, and the reply
/// said it was set (#465).
fn whole_second(expires: f64, now: f64) -> f64 {
    match expires > now {
        true => expires.ceil(),
        false => expires.floor(),
    }
}

/// `storage.setCookie` for `cookie`.
async fn set_cookie(tab: &Tab, cookie: &Cookie) -> Result<(), CallToolError> {
    let mut wire = json!({
        "name": cookie.name,
        "value": {"type": "string", "value": cookie.value},
        "domain": cookie.domain,
        "path": cookie.path,
        "httpOnly": cookie.http_only,
        "secure": cookie.secure,
    });
    if let Some(same_site) = &cookie.same_site {
        wire["sameSite"] = json!(same_site.to_ascii_lowercase());
    }
    if let Some(expires) = cookie.expires {
        wire["expiry"] = json!(expires as u64);
    }
    let params = json!({"cookie": wire, "partition": unpartitioned(tab).await?});
    page::command(tab, "storage.setCookie", params).await?;
    Ok(())
}

/// `web_storage`: the shared snippet and reply.
pub(crate) async fn web_storage(params: CallToolRequestParams, handler: &McpHandler) -> ToolResult {
    let args: WebStorageTool = parse_args(params)?;
    args.check_arguments()?;
    let (_, _, tab) = target(handler, &ids(&args.instance_id, &args.tab_id)).await?;
    let outcome = page::run_snippet(&tab.tab, &args.expression()).await?;
    args.reply(&outcome)
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{self as ts, evaluate_success};
    use super::*;
    use bidi_browser_lite::test_support::MockFirefox;

    /// #465 (Firefox): a cookie whose `expires` is later in the second under
    /// way goes with the next whole second, so Firefox keeps it until then, and
    /// the reply says it was set; one that passed in this second goes with the
    /// start of it, and the reply says that none is kept.
    #[tokio::test]
    async fn a_cookie_is_kept_to_the_end_of_its_second() {
        assert_eq!(whole_second(1000.9, 1000.2), 1001.0);
        assert_eq!(whole_second(1001.0, 1000.2), 1001.0);
        assert_eq!(whole_second(1000.1, 1000.2), 1000.0);
        assert_eq!(whole_second(1000.0, 1000.0), 1000.0);
        let mock = MockFirefox::start(false).await.unwrap();
        mock.bidi().respond_with("script.evaluate", |_| {
            evaluate_success(json!({"type": "string", "value": "https://example.com/"}))
        });
        mock.bidi()
            .respond_with("storage.setCookie", |_| json!({"partitionKey": {}}));
        let handler = ts::handler(&mock);
        // Given an `expires` a whole minute and a fraction ahead, and one behind
        let second = now().floor();
        for (expires, sent, says) in [
            (second + 60.25, second + 61.0, "Set cookie 'c'"),
            (second - 60.25, second - 61.0, "No cookie 'c' is kept"),
        ] {
            // When the cookie is set
            let set = json!({"action": "set", "name": "c", "value": "v", "expires": expires});
            let reply = cookies(ts::call("cookies", set), &handler).await.unwrap();
            // Then it goes with a whole second, which the reply is about
            let wire = mock.bidi().commands_named("storage.setCookie").pop();
            assert_eq!(wire.unwrap().params["cookie"]["expiry"], sent as u64);
            assert!(ts::text(&reply).starts_with(says), "{}", ts::text(&reply));
        }
        ts::stop(&handler).await;
    }

    /// ISSUE-8 (Firefox): get reads the partition's cookies and keeps
    /// those sent to the page; set sends a BiDi cookie with a lowercase
    /// SameSite; delete removes each selected cookie by name, domain, path.
    #[tokio::test]
    async fn cookies_go_through_bidi_storage() {
        // Given a page at https://example.com/ with two cookies of two sites
        let mock = MockFirefox::start(false).await.unwrap();
        mock.bidi().respond_with("script.evaluate", |_| {
            evaluate_success(json!({"type": "string", "value": "https://example.com/"}))
        });
        mock.bidi().respond_with("storage.getCookies", |_| {
            let cookie = |name: &str, domain: &str| json!({"name": name, "value": {"type": "string", "value": "v"}, "domain": domain, "path": "/", "size": 2, "httpOnly": false, "secure": false, "sameSite": "lax"});
            json!({"cookies": [cookie("sid", ".example.com"), cookie("ad", "tracker.test")], "partitionKey": {}})
        });
        mock.bidi()
            .respond_with("storage.setCookie", |_| json!({"partitionKey": {}}));
        mock.bidi()
            .respond_with("storage.deleteCookies", |_| json!({"partitionKey": {}}));
        mock.bidi().respond_with("browsingContext.getTree", |_| {
            json!({"contexts": [{"context": "c", "url": "https://example.com/", "children": [], "userContext": "u-2"}]})
        });
        let handler = ts::handler(&mock);
        let call = |args| ts::call("cookies", args);
        // When get, set and delete run
        let listed = cookies(call(json!({"action": "get"})), &handler)
            .await
            .unwrap();
        let set = json!({"action": "set", "name": "theme", "value": "dark", "same_site": "Lax"});
        cookies(call(set), &handler).await.unwrap();
        let deleted = cookies(call(json!({"action": "delete", "name": "sid"})), &handler)
            .await
            .unwrap();
        // Then only the page's cookie is listed and deleted, and the set cookie is BiDi's
        assert!(
            ts::text(&listed).starts_with("1 cookie(s) sent to https://example.com/"),
            "{}",
            ts::text(&listed)
        );
        assert_eq!(ts::json_of(&listed)["cookies"][0]["same_site"], "Lax");
        let sent = &mock.bidi().commands_named("storage.setCookie")[0].params["cookie"];
        assert_eq!(
            (sent["domain"].clone(), sent["sameSite"].clone()),
            (json!("example.com"), json!("lax"))
        );
        assert_eq!(sent["value"], json!({"type": "string", "value": "dark"}));
        let removed = &mock.bidi().commands_named("storage.deleteCookies");
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].params["filter"]["domain"], ".example.com");
        assert_eq!(
            ts::text(&deleted),
            "Deleted 1 cookie(s): sid (.example.com)."
        );
        ts::stop(&handler).await;
    }

    /// #317 (Firefox): set writes to the tab's user context without the
    /// page's origin, where the page's own cookies are, so a cookie of the
    /// same name, domain and path is replaced; get and delete keep the
    /// tab's partition, which lists both.
    #[tokio::test]
    async fn set_replaces_the_pages_cookie_of_the_same_name() {
        // Given a tab in user context u-2
        let mock = MockFirefox::start(false).await.unwrap();
        mock.bidi().respond_with("script.evaluate", |_| {
            evaluate_success(json!({"type": "string", "value": "http://127.0.0.1:8080/"}))
        });
        mock.bidi().respond_with("browsingContext.getTree", |_| {
            json!({"contexts": [{"context": "c", "url": "http://127.0.0.1:8080/", "children": [], "userContext": "u-2"}]})
        });
        mock.bidi()
            .respond_with("storage.setCookie", |_| json!({"partitionKey": {}}));
        let handler = ts::handler(&mock);
        // When a cookie is set
        let set = json!({"action": "set", "name": "c1", "value": "new"});
        cookies(ts::call("cookies", set), &handler).await.unwrap();
        // Then it goes to the user context's partition, without an origin
        let sent = &mock.bidi().commands_named("storage.setCookie")[0].params;
        assert_eq!(
            sent["partition"],
            json!({"type": "storageKey", "userContext": "u-2"})
        );
        assert_eq!(sent["cookie"]["domain"], "127.0.0.1");
        ts::stop(&handler).await;
    }

    /// A tab in user context u-2 at http://127.0.0.1:8080/, whose browser
    /// keeps `elsewhere` for other.test, which the tab's own partition does
    /// not have.
    async fn tab_away_from_the_cookie(elsewhere: Value) -> MockFirefox {
        let mock = MockFirefox::start(false).await.unwrap();
        mock.bidi().respond_with("script.evaluate", |_| {
            evaluate_success(json!({"type": "string", "value": "http://127.0.0.1:8080/"}))
        });
        mock.bidi().respond_with("browsingContext.getTree", |_| {
            json!({"contexts": [{"context": "c", "url": "http://127.0.0.1:8080/", "children": [], "userContext": "u-2"}]})
        });
        mock.bidi()
            .respond_with("storage.getCookies", move |asked| {
                let cookies = match asked["partition"]["type"].as_str() {
                    Some("storageKey") => json!([elsewhere]),
                    _ => json!([]),
                };
                json!({"cookies": cookies, "partitionKey": {}})
            });
        mock.bidi()
            .respond_with("storage.deleteCookies", |_| json!({"partitionKey": {}}));
        mock
    }

    /// The cookie `sid` of other.test, as BiDi gives it.
    fn sid_of_other_test() -> Value {
        json!({"name": "sid", "value": {"type": "string", "value": "v"}, "domain": "other.test",
            "path": "/", "size": 4, "httpOnly": true, "secure": false, "sameSite": "lax"})
    }

    /// Firefox: a `domain` or a `url` of another site than the tab's selects
    /// its cookies: the tab's partition has only those of the page's own
    /// site, so get listed none and delete left them, saying that none
    /// matched. Only the tab's user context is asked.
    #[tokio::test]
    async fn cookies_of_another_site_are_listed_and_deleted() {
        let of_the_context = json!({"type": "storageKey", "userContext": "u-2"});
        let mut at_the_url = of_the_context.clone();
        at_the_url["sourceOrigin"] = json!("http://other.test:81");
        for (selector, value, partition) in [
            ("domain", "other.test", of_the_context),
            ("url", "http://other.test:81/a?b", at_the_url),
        ] {
            // Given a tab elsewhere than the cookie's site
            let mock = tab_away_from_the_cookie(sid_of_other_test()).await;
            let handler = ts::handler(&mock);
            let call =
                |action: &str| ts::call("cookies", json!({"action": action, selector: value}));
            // When its cookies are listed and deleted
            let listed = ts::text(&cookies(call("get"), &handler).await.unwrap());
            let deleted = ts::text(&cookies(call("delete"), &handler).await.unwrap());
            // Then it is found, and removed where it is kept
            assert!(listed.starts_with("1 cookie(s)"), "{selector}: {listed}");
            assert_eq!(deleted, "Deleted 1 cookie(s): sid (other.test).");
            let removed = mock.bidi().commands_named("storage.deleteCookies");
            let from: Vec<&Value> = removed.iter().map(|c| &c.params["partition"]).collect();
            assert!(from.contains(&&partition), "{selector}: {from:?}");
            ts::stop(&handler).await;
        }
    }

    /// Firefox: a cookie that both partitions asked for a `url` give (the
    /// page's own site) is listed once; without a `url` or a `domain` the
    /// tab's partition alone is asked.
    #[tokio::test]
    async fn a_cookie_of_the_pages_site_is_listed_once() {
        // Given a page whose cookie every partition has
        let mock = tab_away_from_the_cookie(json!({})).await;
        mock.bidi().respond_with("storage.getCookies", |_| {
            let mut own = sid_of_other_test();
            own["domain"] = json!("127.0.0.1");
            json!({"cookies": [own], "partitionKey": {}})
        });
        let handler = ts::handler(&mock);
        for (args, asked) in [
            (json!({"action": "get"}), 1),
            (
                json!({"action": "get", "url": "http://127.0.0.1:8080/x"}),
                2,
            ),
        ] {
            mock.bidi().clear_commands();
            // When get runs
            let listed = cookies(ts::call("cookies", args), &handler).await.unwrap();
            // Then it is listed once
            let listed = ts::text(&listed);
            assert!(listed.starts_with("1 cookie(s)"), "{listed}");
            let partitions = mock.bidi().commands_named("storage.getCookies");
            assert_eq!(partitions.len(), asked);
            assert_eq!(partitions[0].params["partition"]["type"], "context");
        }
        ts::stop(&handler).await;
    }
}
