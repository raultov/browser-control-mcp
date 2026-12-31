//! `get_css_styles` on Firefox (ISSUE-59): its inspector (RDP) reads the
//! rules that apply to an element (`pageStyle.getApplied`) and its
//! computed values (`getComputed`). The tab's descriptor gives a target of
//! its own (`getTarget`), detached afterwards, so the debugger's watcher is
//! left alone. The element is found by the same snippet as on Chrome, taken by
//! that target's console, which evaluates among the page's scripts
//! (`js::hand_over`), and handed to the inspector by its content DOM reference:
//! refs and open shadow roots work as in the other tools.
//!
//! That target covers the page and its same-origin iframes. A frame of
//! another origin (`f2e5`) is read through its document's own target, which
//! only a watcher gives ([`Documents`], #379).

use super::page;
use super::tools::{ids, target};
use crate::handler::McpHandler;
use crate::handler::css_styles::{self, CssStyles, GetCssStylesTool};
use crate::handler::frames::{InFrame, Route, in_frame};
use bidi_browser_lite::bidi_lite::error::BidiResult;
use bidi_browser_lite::bidi_lite::rdp::client::TabDescriptor;
use bidi_browser_lite::bidi_lite::rdp::protocol::RdpPacket;
use bidi_browser_lite::bidi_lite::rdp::thread::TargetThread;
use bidi_browser_lite::{Browser, RdpClient, Tab};
use rust_mcp_sdk::schema::{CallToolError, CallToolRequestParams, CallToolResult};
use serde_json::{Value, json};
use tokio::sync::broadcast::{self, error::TryRecvError};

/// Why `get_css_styles` cannot run on a Firefox without its debugger port.
pub(crate) const NO_DEBUGGER: &str = "get_css_styles on Firefox reads styles with its inspector, which needs its debugger port (the server runs with --no-firefox-debugger, or the attached Firefox has no --firefox-rdp-port)";

/// `get_css_styles` on a Firefox instance.
pub(crate) async fn css_styles(
    params: CallToolRequestParams,
    handler: &McpHandler,
) -> Result<CallToolResult, CallToolError> {
    let args: GetCssStylesTool = crate::handler::parse_args(params)?;
    let (session, id, tab) = target(handler, &ids(&args.instance_id, &args.tab_id)).await?;
    let browser = session.browser().await?;
    let rdp = browser
        .rdp_client()
        .await
        .map_err(|_| CallToolError::from_message(NO_DEBUGGER))?;
    let styles = match in_frame(&args.selector) {
        None => {
            let url = session.url_now(&tab).await;
            read(&rdp, (&tab.tab, &url), &args).await
        }
        Some(inside) => {
            let page = tab.tab.clone();
            let route = route(&inside, &args.selector, (&session, &id, tab)).await?;
            read_in_frame(&browser, &page, &route, &args).await
        }
    };
    Ok(args.answer(styles.map_err(CallToolError::from_message)?))
}

/// The way to the frame that `selector` is `inside`. The frame is entered as
/// the other tools do, so it answers to its number and one that is gone fails
/// with their error.
async fn route(
    inside: &InFrame,
    selector: &str,
    (session, id, tab): (
        &super::session::FirefoxSession,
        &str,
        super::session::FirefoxTab,
    ),
) -> Result<Route<Tab>, CallToolError> {
    inside.element(selector)?;
    let reader = super::frames::FirefoxFrames { page: tab.tab };
    let frames = crate::handler::frames::TabFrames {
        reader: &reader,
        tables: &session.frames,
        tab: id,
    };
    frames.enter(inside.frame).await
}

/// The styles through a target of `tab`, at `url`, detached after.
async fn read(
    rdp: &RdpClient,
    (tab, url): (&Tab, &str),
    args: &GetCssStylesTool,
) -> Result<CssStyles, String> {
    let descriptor = descriptor_of(rdp.tab_for_context(tab.context_id()).await)?;
    let form = request(rdp, &descriptor.actor, "getTarget", json!({})).await?["frame"].clone();
    let place = Place {
        rdp,
        form: &form,
        documents: &[],
        url,
    };
    let read = read_in(&place, tab, args).await;
    if let Some(actor) = form["actor"].as_str() {
        let _ = rdp.request(actor, "detach", json!({})).await;
    }
    read
}

/// The tab's descriptor a lookup answered (`found`), or why there is none.
fn descriptor_of(found: BidiResult<Option<TabDescriptor>>) -> Result<TabDescriptor, String> {
    let found = found.map_err(|e| format!("Firefox's debugger could not find the tab: {e}"))?;
    let missing = "Firefox's debugger does not know this tab (closed, or still opening): try again, or call list_tabs";
    found.ok_or_else(|| missing.to_string())
}

/// The styles of an element in a frame of another origin of the tab `page`,
/// down the `route` to it: the node of each `<iframe>` on the way names the
/// browsing context it shows, and that one's document has a target of its own.
async fn read_in_frame(
    browser: &Browser,
    page: &Tab,
    route: &Route<Tab>,
    args: &GetCssStylesTool,
) -> Result<CssStyles, String> {
    let documents = Documents::of_tab(browser, page.context_id()).await?;
    let mut place = documents.place(|form| form["isTopLevelTarget"] == true)?;
    for (holder, owner) in &route.levels {
        let (iframe, _) = node_of(&place, holder.as_ref().unwrap_or(page), owner).await?;
        let shown = &iframe["node"]["browsingContextID"];
        place = documents.place(|form| form["browsingContextID"] == *shown)?;
    }
    read_in(&place, &route.frame, args).await
}

/// How long a request over a connection of [`Documents`] may take.
const DOCUMENTS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// The targets of a tab's documents, its frames' of another origin too,
/// each with the actors of its own inspector and console. Only a watcher
/// gives them, and only as it starts watching; on one connection a tab has
/// one watcher, the debugger's, which already did. So these are watched
/// over a connection of their own, which ends with this value and its
/// watcher and targets with it.
struct Documents {
    rdp: RdpClient,
    forms: Vec<Value>,
}

impl Documents {
    /// The targets of the documents the tab of `context` shows.
    async fn of_tab(browser: &Browser, context: &str) -> Result<Self, String> {
        let lookup = browser.rdp_client().await.map_err(|e| e.to_string())?;
        let id = lookup.browser_id_of_context(context).await;
        let (host, port) = browser.rdp_address().await.ok_or(NO_DEBUGGER)?;
        let address = match host.contains(':') && !host.starts_with('[') {
            true => format!("[{host}]:{port}"),
            false => format!("{host}:{port}"),
        };
        let rdp = RdpClient::connect(&address, DOCUMENTS_TIMEOUT).await;
        let rdp = rdp.map_err(|e| format!("Firefox's debugger port refused a connection: {e}"))?;
        let tabs = rdp.list_tabs().await;
        let tab = id.and_then(|id| {
            let mut tabs = tabs?.into_iter();
            Ok(id.and_then(|id| tabs.find(|tab| tab.browser_id == Some(id))))
        });
        let tab = descriptor_of(tab)?;
        // Subscribed first: Firefox gives the targets, then the reply.
        let mut events = rdp.subscribe();
        let kind =
            json!({"isServerTargetSwitchingEnabled": true, "isPopupDebuggingEnabled": false});
        let watcher = request(&rdp, &tab.actor, "getWatcher", kind).await?;
        let watcher = watcher["actor"].as_str().unwrap_or_default();
        request(
            &rdp,
            watcher,
            "watchTargets",
            json!({"targetType": "frame"}),
        )
        .await?;
        let forms = target_forms(&mut events);
        Ok(Self { rdp, forms })
    }

    /// The last document given whose target is the one `wanted`.
    fn place(&self, wanted: impl Fn(&Value) -> bool) -> Result<Place<'_>, String> {
        let form = self.forms.iter().rfind(|form| wanted(form));
        let form = form.ok_or("Firefox's inspector does not list the document of this frame (it is loading, or gone): try again, or take a new snapshot")?;
        Ok(Place {
            rdp: &self.rdp,
            form,
            documents: &self.forms,
            url: form["url"].as_str().unwrap_or_default(),
        })
    }
}

/// The forms of the targets a watcher announced so far in `events`.
fn target_forms(events: &mut broadcast::Receiver<RdpPacket>) -> Vec<Value> {
    let mut forms = Vec::new();
    loop {
        match events.try_recv() {
            Ok(packet) if packet.r#type.as_deref() == Some("target-available-form") => {
                forms.push(packet.body["target"].clone());
            }
            Ok(_) | Err(TryRecvError::Lagged(_)) => {}
            Err(_) => return forms,
        }
    }
}

/// Where an element is looked for, and its styles read.
#[derive(Clone, Copy)]
struct Place<'a> {
    rdp: &'a RdpClient,
    /// The target whose console finds the element.
    form: &'a Value,
    /// The targets of the tab's documents, when each covers its own alone
    /// ([`Documents`]); none when `form` covers its same-origin iframes.
    documents: &'a [Value],
    /// The URL of the document.
    url: &'a str,
}

impl<'a> Place<'a> {
    /// The thread (and console) that finds the element.
    fn thread(&self) -> TargetThread {
        TargetThread::new(
            self.rdp,
            self.form["threadActor"].as_str().unwrap_or_default(),
            self.form["consoleActor"].as_str().unwrap_or_default(),
        )
    }

    /// The inspector of the document holding the element an evaluation
    /// answered, by its content DOM `reference`: a same-origin iframe of a
    /// frame has one of its own.
    fn inspector(&self, reference: &Value) -> Result<&'a str, String> {
        let id = &reference["browsingContextId"];
        let mut documents = self.documents.iter();
        let holder = documents.rfind(|form| form["browsingContextID"] == *id);
        let inspector = holder.unwrap_or(self.form)["inspectorActor"].as_str();
        inspector.ok_or_else(|| "Firefox's target has no inspectorActor".to_string())
    }
}

/// The styles of the element `args` names in `place`, the document that `tab`,
/// the tab or a frame of it, shows.
async fn read_in(
    place: &Place<'_>,
    tab: &Tab,
    args: &GetCssStylesTool,
) -> Result<CssStyles, String> {
    let rdp = place.rdp;
    let (node, inspector) = node_of(place, tab, &args.selector).await?;
    let node_actor = node["node"]["actor"].clone();
    let page_style = request(rdp, inspector, "getPageStyle", json!({})).await?;
    let page_style = page_style["pageStyle"]["actor"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let inherited = args.include_inherited == Some(true);
    let applied = |filter: &str| json!({"node": node_actor, "inherited": inherited, "matchedSelectors": true, "filter": filter});
    let mut rules = request(rdp, &page_style, "getApplied", applied("user")).await?;
    if args.include_user_agent == Some(true) {
        let user = css_styles::rule_actors(&rules);
        rules = request(rdp, &page_style, "getApplied", applied("ua")).await?;
        css_styles::mark_user_agent(&mut rules, &user);
    }
    let computed = json!({"node": node_actor, "filter": "user"});
    let computed = request(rdp, &page_style, "getComputed", computed).await?;
    let element = css_styles::Inspected {
        label: node_label(&node["node"]),
        ancestors: ancestors(&node),
    };
    let sheets = css_styles::Sheets {
        page: place.url.to_string(),
        by_id: sheet_urls(tab, &args.selector, &rules).await,
    };
    let mut styles = css_styles::from_firefox(&element, &rules, &computed, &sheets);
    styles.longhands = longhands(tab, &styles.to_expand(args)).await?;
    Ok(styles)
}

/// The longhands of `names` as the page expands them (see
/// `css_styles::longhands_lookup`); nothing is asked for none.
async fn longhands(
    tab: &Tab,
    names: &[String],
) -> Result<std::collections::BTreeMap<String, Vec<String>>, String> {
    if names.is_empty() {
        return Ok(Default::default());
    }
    let expanded = page::evaluate(tab, &css_styles::longhands_lookup(names)).await;
    let expanded = expanded.map_err(|e| format!("Firefox could not expand the shorthands: {e}"))?;
    Ok(css_styles::read_longhands(&expanded))
}

/// The URLs of the sheets the rules of `applied` come from, by their
/// `parentStyleSheet` id, found in the page from the rules of each (see
/// `css_styles::sheet_lookup`, ISSUE-86, #332). Best effort: a sheet not
/// found is left out (its rules then name the page).
async fn sheet_urls(
    tab: &Tab,
    selector: &str,
    applied: &Value,
) -> std::collections::HashMap<String, String> {
    let sheets = css_styles::firefox_sheet_rules(applied);
    if sheets.is_empty() {
        return Default::default();
    }
    let lookup = css_styles::sheet_lookup(&crate::util::js::element(selector), &sheets);
    let found = page::evaluate(tab, &lookup).await.ok();
    let text = found.as_ref().and_then(Value::as_str);
    let urls = text.and_then(|text| serde_json::from_str::<Value>(text).ok());
    let urls = urls
        .as_ref()
        .and_then(Value::as_object)
        .into_iter()
        .flatten();
    urls.filter_map(|(id, url)| Some((id.clone(), url.as_str()?.to_string())))
        .collect()
}

/// The property of the document an element is handed over under starts so: each
/// call has its own, as another may hand one over before this one is taken.
const HANDED: &str = "browser-control-mcp element";

/// Takes the element `js::hand_over` left in the document under `key`. It names
/// no global, as a page may have its own.
fn taken(key: &str) -> String {
    format!("(d => {{ const el = d['{key}']; delete d['{key}']; return el; }})(document)")
}

/// The inspector's form of the element `selector` names in `place`, the
/// document `tab` shows, `{node, newParents}`, and that inspector.
async fn node_of<'a>(
    place: &Place<'a>,
    tab: &Tab,
    selector: &str,
) -> Result<(Value, &'a str), String> {
    let rdp = place.rdp;
    let key = crate::handler::cdp_domains::object_group::unique(HANDED);
    let found = page::evaluate(tab, &crate::util::js::hand_over(selector, &key)).await;
    if found.map_err(|e| e.to_string())? != true {
        return Err(css_styles::not_found(selector));
    }
    let evaluation = place
        .thread()
        .evaluate(&taken(&key))
        .await
        .map_err(|e| format!("Firefox could not look for the element: {e}"))?;
    if let Some(exception) = &evaluation.exception {
        return Err(super::grip::thrown(&evaluation.raw, exception));
    }
    let reference = evaluation.result.get("contentDomReference").cloned();
    let reference = reference.ok_or_else(|| css_styles::not_found(selector))?;
    let inspector = place.inspector(&reference)?;
    let walker = request(rdp, inspector, "getWalker", json!({"options": {}})).await?;
    let walker = walker["walker"]["actor"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let found = json!({"contentDomReference": reference});
    let reply = request(rdp, &walker, "getNodeActorFromContentDomReference", found).await?;
    if let Some(node) = node_in(&reply, "nodeFront") {
        return Ok((node, inspector));
    }
    // Some Firefox instances' walkers do not resolve a reference to an
    // element that is there (ISSUE-93): the evaluation's object actor
    // holds the element itself, which the walker takes too.
    let held = held_element(&evaluation.result).ok_or_else(|| css_styles::not_found(selector))?;
    let reply = request(rdp, &walker, "getNodeFromActor", held).await?;
    let node = node_in(&reply, "node").ok_or_else(|| css_styles::not_found(selector))?;
    Ok((node, inspector))
}

/// The `disconnectedNode` (`{node, newParents}`) a walker reply holds under
/// `key`, when the walker found one.
fn node_in(reply: &Value, key: &str) -> Option<Value> {
    let found = &reply[key];
    found["node"]["actor"].is_string().then(|| found.clone())
}

/// The actors of the ancestor elements of a `disconnectedNode`, the parent
/// first. The walker is new, so its `newParents` holds every one of them;
/// a shadow root is a node of its own there, not an element, so the host is
/// the parent of the root's children, as on Chrome.
fn ancestors(found: &Value) -> Vec<String> {
    let parents = found["newParents"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    let mut at = &found["node"];
    let mut actors = Vec::new();
    for _ in parents {
        let Some(parent) = parents
            .iter()
            .find(|p| p["actor"].is_string() && p["actor"] == at["parent"])
        else {
            break;
        };
        if parent["nodeType"] == 1 {
            actors.extend(parent["actor"].as_str().map(str::to_string));
        }
        at = parent;
    }
    actors
}

/// The `getNodeFromActor` request for the element an evaluation answered
/// (`result`, its grip): its object actor, whose `rawObj` is the element.
fn held_element(result: &Value) -> Option<Value> {
    let actor = result["actor"].as_str()?;
    Some(json!({"actorID": actor, "path": ["rawObj"]}))
}

/// `p#inner.box` from an inspector node form.
fn node_label(node: &Value) -> String {
    let attribute = |name: &str| {
        let attributes = node["attrs"].as_array().into_iter().flatten();
        let mut found = attributes.filter(|a| a["name"] == name);
        found.next().and_then(|a| a["value"].as_str())
    };
    let name = node["nodeName"].as_str().unwrap_or("element");
    css_styles::element_label(name, attribute("id"), attribute("class"))
}

/// `kind` to `actor`: its reply's body, or why Firefox refused it.
async fn request(rdp: &RdpClient, actor: &str, kind: &str, params: Value) -> Result<Value, String> {
    let reply = rdp.request(actor, kind, params).await;
    let reply = reply.map_err(|e| format!("Firefox's inspector refused {kind}: {e}"))?;
    Ok(reply.body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::bidi::test_support as ts;
    use bidi_browser_lite::test_support::MockFirefox;

    /// ISSUE-59 (Firefox): the label of an inspector node form.
    #[test]
    fn nodes_are_labelled() {
        let node = json!({"nodeName": "P", "attrs": [{"name": "id", "value": "inner"}, {"name": "class", "value": "box big"}]});
        assert_eq!(node_label(&node), "p#inner.box.big");
        assert_eq!(node_label(&json!({"nodeName": "DIV"})), "div");
    }

    /// ISSUE-93 (Firefox 159, as captured): when the walker answers no node
    /// for the element's content DOM reference (`nodeFront: null`, though
    /// the element is there), the element is asked for by the evaluation's
    /// object actor (`getNodeFromActor`, path `rawObj`), whose node is used.
    #[test]
    fn an_unresolved_reference_falls_back_to_the_object_actor() {
        // Given the walker's answer for a reference it could not resolve
        let unresolved = json!({"from": "server1.conn1.child27/domwalker21", "nodeFront": null});
        assert_eq!(node_in(&unresolved, "nodeFront"), None);
        // Then the evaluation's grip names the request to send instead
        let grip = json!({"type": "object", "actor": "server1.conn1.child27/obj19", "class": "HTMLElement",
            "contentDomReference": {"browsingContextId": 17179869185_u64, "id": 0.96}});
        assert_eq!(
            held_element(&grip),
            Some(json!({"actorID": "server1.conn1.child27/obj19", "path": ["rawObj"]}))
        );
        assert_eq!(held_element(&json!({"type": "undefined"})), None);
        // And its answer gives the node
        let found = json!({"from": "w", "node": {"node": {"actor": "server1.conn1.child27/domnode22", "nodeName": "B"}, "newParents": []}});
        assert_eq!(
            node_in(&found, "node").unwrap()["node"]["actor"],
            "server1.conn1.child27/domnode22"
        );
        let resolved = json!({"nodeFront": {"node": {"actor": "a1"}}});
        assert_eq!(
            node_in(&resolved, "nodeFront").unwrap()["node"]["actor"],
            "a1"
        );
    }

    /// #361 (Firefox 162's form): the ancestors are the elements up the
    /// `parent` links of `newParents`, a shadow root skipped.
    #[test]
    fn ancestors_are_the_elements_above() {
        let node = |actor: &str, parent: &str, kind: u8| json!({"actor": actor, "parent": parent, "nodeType": kind});
        // Given a node in a shadow root, its parents in no set order
        let found = json!({"node": node("b", "i", 1), "newParents": [
            node("host", "html", 1), node("i", "root", 1), node("root", "host", 11), node("html", "doc", 1)]});
        // Then its ancestors are the elements, the parent first
        assert_eq!(ancestors(&found), ["i", "host", "html"]);
        // And a node whose parents are not told has none
        assert!(ancestors(&json!({"node": node("b", "i", 1)})).is_empty());
    }

    /// #379 (Firefox): an element in a frame of another origin was "not
    /// found": it was looked for in the page. Its document has a target of
    /// its own, which a watcher gives only as it starts, so it is watched
    /// over a connection of its own (the tab's has the debugger's watcher).
    #[tokio::test]
    async fn a_frame_s_document_has_a_target_of_its_own() {
        // Given a tab, its debugger attached, with a frame of another origin
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        rdp.add_frame("http://localhost:8765/inner.html");
        let handler = ts::handler(&mock);
        let session = handler.firefox(None).await.unwrap();
        let browser = session.browser().await.unwrap();
        let (_, tab) = session.tab(None).await.unwrap();
        browser.rdp_client().await.unwrap();
        let before = rdp.connection_count();
        // When the tab's documents are asked for
        let documents = Documents::of_tab(&browser, tab.tab.context_id()).await;
        let documents = documents.unwrap();
        // Then another connection gives the page's and the frame's
        assert_eq!(rdp.connection_count(), before + 1);
        let page = documents.place(|form| form["isTopLevelTarget"] == true);
        let page = page.unwrap();
        assert_eq!(page.url, "https://example.com/test.html");
        let shown = |id: u64| documents.place(move |form| form["browsingContextID"] == id);
        let frame = shown(23_622_320_129).unwrap();
        assert_eq!(frame.url, "http://localhost:8765/inner.html");
        // And an element is its own document's inspector's, whoever finds it
        let inspector = "server1.conn1.watcher3.process12//inspectorActor4";
        let held_in = |id: u64| json!({"browsingContextId": id, "id": 0.5});
        assert_eq!(page.inspector(&held_in(23_622_320_129)), Ok(inspector));
        assert_eq!(frame.inspector(&held_in(9)), Ok(inspector));
        // And a frame without a document is told
        let gone = shown(1).err().unwrap();
        assert!(gone.contains("take a new snapshot"), "{gone}");
        ts::stop(&handler).await;
    }

    /// #379 (Firefox): a selector into a frame fails as the other tools'
    /// does when the frame is not known, or names the frame alone.
    #[tokio::test]
    async fn a_selector_into_an_unknown_frame_says_so() {
        let mock = ts::firefox_with_debugger().await;
        let handler = ts::handler(&mock);
        for (selector, expected) in [
            ("f1e1", "Frame f1 is not known in this tab"),
            ("f1 >>> #b", "Frame f1 is not known in this tab"),
            ("f1", "'f1' names a frame, not an element"),
        ] {
            let args = json!({"selector": selector});
            let error = css_styles(ts::call("get_css_styles", args), &handler).await;
            let error = error.unwrap_err().to_string();
            assert!(error.starts_with(expected), "{selector}: {error}");
        }
        ts::stop(&handler).await;
    }

    /// ISSUE-59 (Firefox): without the debugger port, the call fails saying
    /// it needs it.
    #[tokio::test]
    async fn styles_need_the_debugger_port() {
        let mock = MockFirefox::start(false).await.unwrap();
        let handler = ts::handler(&mock);
        let args = json!({"selector": "#inner"});
        let error = css_styles(ts::call("get_css_styles", args), &handler)
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(error, NO_DEBUGGER);
        ts::stop(&handler).await;
    }
}
