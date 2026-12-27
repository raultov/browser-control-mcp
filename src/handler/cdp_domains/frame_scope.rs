//! Frames of another origin on Chrome (#27, see `handler::frames`). Such a
//! frame is either out of process, with a target of its own, attached here
//! for the call, or in the page's process, reached through the tab's
//! session: script then runs on the frame's document object
//! (`Runtime.callFunctionOn`), the page's realm being out of reach.
//!
//! A [`CdpTarget`] entered into a frame ([`enter_frame`]) sends its script
//! commands (`Runtime.*`, `DOM.*`, `CSS.*`) there and its mouse events to
//! the tab, at the point where the page shows it: the tools run
//! unchanged, with their checks in the frame and their input where a user's
//! would go.

use crate::handler::cdp_domains::cdp_target::CdpTarget;
use crate::handler::frames::{FrameReader, FrameTables, Route};
use cdp_browser_lite::{BrowserClient, CdpError, CdpResult, EventFilter, Tab, WsResponse};
use rust_mcp_sdk::schema::CallToolError;
use serde_json::{Value, json};
use std::sync::Arc;

/// Where the script of a frame runs on Chrome.
#[derive(Clone)]
pub(crate) struct FrameScope {
    /// The session: the tab's, or the frame's own target (out of process).
    session: Tab,
    /// The frame's document, when the frame shares its session with its
    /// parent (in process).
    document: Option<String>,
    /// The frame target attached for this scope (or its parent's), detached
    /// once the last clone is dropped.
    _attached: Option<Arc<Attached>>,
}

/// A frame target attached for a call: detached when dropped, so calls do
/// not pile up sessions in the browser.
struct Attached(Tab);

impl Drop for Attached {
    fn drop(&mut self) {
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let tab = self.0.clone();
            runtime.spawn(async move {
                let _ = tab.detach().await;
            });
        }
    }
}

impl FrameScope {
    /// The tab's page.
    pub(crate) fn page(tab: Tab) -> Self {
        Self {
            session: tab,
            document: None,
            _attached: None,
        }
    }

    /// `Runtime.evaluate` with `params` in the frame: on its document
    /// object when it has one (`expression`, `returnByValue` and
    /// `awaitPromise` are kept; the answer has the same shape).
    async fn evaluate(&self, params: Value) -> CdpResult<WsResponse> {
        let Some(document) = &self.document else {
            return self
                .session
                .send_raw_command("Runtime.evaluate", params)
                .await;
        };
        let expression = params["expression"].as_str().unwrap_or_default();
        let call = json!({
            "objectId": document,
            "functionDeclaration": format!("function() {{ return (\n{expression}\n); }}"),
            "returnByValue": params["returnByValue"].as_bool().unwrap_or(false),
            "awaitPromise": params["awaitPromise"].as_bool().unwrap_or(false),
        });
        self.session
            .send_raw_command("Runtime.callFunctionOn", call)
            .await
    }

    /// Another command, on the frame's session.
    async fn send(&self, method: &str, params: Value) -> CdpResult<WsResponse> {
        self.session.send_raw_command(method, params).await
    }

    /// The value of a snippet in the frame, or its exception. The snippets
    /// are synchronous and not awaited: Chrome runs no microtask while the
    /// page is paused in the debugger, so an awaited one would wait for the
    /// timeout (ISSUE-64).
    async fn value(&self, expression: &str) -> Result<Value, CallToolError> {
        let params = json!({"expression": expression, "returnByValue": true});
        let reply = self.evaluate(params).await.map_err(failure)?;
        crate::handler::snippet_outcome(reply.result.unwrap_or_default())
    }
}

/// What the object group of the closed shadow roots handed to one outline
/// is named after: each outline has its own, released after it (#275).
const CLOSED_ROOTS: &str = "browser-control-closed-roots";

/// Most elements a page may have for its closed shadow roots to be looked
/// for: Chrome describes the whole document to find them. It bounds the
/// roots too, each with its host: all of them are outlined (a cap of 200
/// left the rest out, #242; 10 000 take about a second).
const CLOSED_ROOT_SCAN_MAX: u32 = 20_000;

/// The elements an author may attach a shadow root to, besides the custom
/// ones (whose names have a `-`).
const HOSTS: [&str; 18] = [
    "article",
    "aside",
    "blockquote",
    "body",
    "div",
    "footer",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "main",
    "nav",
    "p",
    "section",
    "span",
];

/// Handles (in `group`) on nodes of `page`'s document, not its iframes',
/// that give its closed shadow roots (each its own, by `getRootNode()`):
/// its script cannot reach them, Chrome can ([`in_closed_roots`]). Empty
/// when there are none, the page is too large ([`CLOSED_ROOT_SCAN_MAX`]), or
/// anything fails.
///
/// Chrome's snapshot of the document is flat. Its description
/// (`DOM.describeNode`) nests two levels of JSON per level of the page: from
/// some 60 on it was deeper than the protocol client parses, which dropped
/// it, so each outline waited 10 s for it and had no closed root.
async fn closed_roots(page: &FrameScope, group: &str) -> Vec<String> {
    let small = format!("document.getElementsByTagName('*').length <= {CLOSED_ROOT_SCAN_MAX}");
    if page.value(&small).await.ok() != Some(Value::Bool(true)) {
        return Vec::new();
    }
    let flat = json!({"computedStyles": []});
    let Ok(captured) = page.send("DOMSnapshot.captureSnapshot", flat).await else {
        return Vec::new();
    };
    let nodes = in_closed_roots(&captured.result.unwrap_or_default());
    handles_on(page, nodes, group).await
}

/// Handles (in `group`) on `nodes` (backend node ids) of `page`, in their
/// order, but those that are gone. Asked for at once: a page all in one
/// closed root has thousands.
async fn handles_on(page: &FrameScope, nodes: Vec<u64>, group: &str) -> Vec<String> {
    let mut asked = tokio::task::JoinSet::new();
    for (at, node) in nodes.into_iter().enumerate() {
        let page = page.clone();
        let resolve = json!({"backendNodeId": node, "objectGroup": group});
        asked.spawn(async move {
            let reply = page.send("DOM.resolveNode", resolve).await.ok()?;
            let handle = reply.result?["object"]["objectId"].as_str()?.to_string();
            Some((at, handle))
        });
    }
    let mut handles = std::collections::BTreeMap::new();
    while let Some(answered) = asked.join_next().await {
        handles.extend(answered.ok().flatten());
    }
    handles.into_values().collect()
}

/// The backend node ids of nodes in the closed shadow roots of `captured`'s
/// document (a `DOMSnapshot.captureSnapshot`, its first document), at least
/// one of each that is not empty, in document order. The snapshot is the
/// page as shown: a host's children are its shadow root's, each marked with
/// that root's mode, and the root itself is not listed. So a node marked
/// closed under one that is not is the root's; under one that is too, it is
/// of the same root, or of a root of its parent when that may host one
/// ([`HOSTS`]): one child of each such parent is taken.
fn in_closed_roots(captured: &Value) -> Vec<u64> {
    let nodes = &captured["documents"][0]["nodes"];
    let index = |value: &Value| value.as_u64().and_then(|n| usize::try_from(n).ok());
    let string = |value: &Value| captured["strings"][index(value)?].as_str();
    let name = |at: usize| string(&nodes["nodeName"][at]).unwrap_or_default();
    let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
    let marks = &nodes["shadowRootType"];
    let marked = list(&marks["index"]).into_iter().zip(list(&marks["value"]));
    let closed: std::collections::BTreeSet<usize> = marked
        .filter(|(_, mode)| string(mode) == Some("closed"))
        .filter_map(|(at, _)| index(&at))
        .collect();
    let may_host = |at: usize| {
        let name = name(at).to_ascii_lowercase();
        name.contains('-') || HOSTS.contains(&name.as_str())
    };
    let mut parents = std::collections::HashSet::new();
    let of_a_root = closed.iter().filter(|&&at| {
        let Some(parent) = index(&nodes["parentIndex"][at]) else {
            return false;
        };
        // A `::before` is its host's, not the root's
        !name(at).starts_with("::")
            && (!closed.contains(&parent) || may_host(parent))
            && parents.insert(parent)
    });
    of_a_root
        .filter_map(|&at| nodes["backendNodeId"][at].as_u64())
        .collect()
}

/// A CDP failure as a tool error.
fn failure(error: CdpError) -> CallToolError {
    CallToolError::from_message(crate::handler::cdp_failure("CDP Error", &error))
}

/// The error of a frame whose `<iframe>` is gone.
fn iframe_gone() -> CallToolError {
    CallToolError::from_message("The iframe is gone from the page: take a new snapshot.")
}

/// How Chrome reaches the frames of a tab's page.
pub(crate) struct ChromeFrames {
    pub(crate) page: FrameScope,
}

impl FrameReader for ChromeFrames {
    type Frame = FrameScope;

    async fn evaluate(
        &self,
        frame: Option<&FrameScope>,
        expression: &str,
    ) -> Result<Value, CallToolError> {
        frame.unwrap_or(&self.page).value(expression).await
    }

    /// The page's outline walks its closed shadow roots too (#42): Chrome
    /// finds them, and they are handed to the outline as arguments of the
    /// call, so the page's own scripts never get them. Frames are outlined
    /// as they are.
    async fn outline(
        &self,
        frame: Option<&FrameScope>,
        expression: &str,
    ) -> Result<Value, CallToolError> {
        if frame.is_some() {
            return self.evaluate(frame, expression).await;
        }
        let group = super::object_group::unique(CLOSED_ROOTS);
        let roots = closed_roots(&self.page, &group).await;
        let outcome = match roots.first() {
            None => self.page.value(expression).await,
            Some(first) => {
                let call = json!({
                    "objectId": first,
                    "functionDeclaration": format!(
                        "function (...nodes) {{ const __bcm_closed_roots__ = new Map(nodes.map(node => node.getRootNode()).filter(root => root.mode === 'closed').map(root => [root.host, root])); return (\n{expression}\n); }}"
                    ),
                    "arguments": roots.iter().map(|id| json!({"objectId": id})).collect::<Vec<_>>(),
                    "returnByValue": true,
                });
                match self.page.send("Runtime.callFunctionOn", call).await {
                    Ok(reply) => crate::handler::snippet_outcome(reply.result.unwrap_or_default()),
                    Err(error) => Err(failure(error)),
                }
            }
        };
        // As text across the release: the tool error type is not `Send`.
        let outcome = outcome.map_err(|e| e.to_string());
        let release = json!({"objectGroup": group});
        let _ = self.page.send("Runtime.releaseObjectGroup", release).await;
        outcome.map_err(CallToolError::from_message)
    }

    /// The `<iframe>`'s frame id (its key), from its node: an in-process
    /// frame has its document in the node, an out-of-process one a target
    /// of that id, attached here.
    async fn child(
        &self,
        parent: Option<&FrameScope>,
        owner: &str,
        scroll: bool,
    ) -> Result<(FrameScope, String), CallToolError> {
        let scope = parent.unwrap_or(&self.page);
        let expression = crate::util::js::frame_owner(owner, scroll, "");
        let found = scope
            .evaluate(json!({"expression": expression}))
            .await
            .map_err(failure)?;
        let field = |reply: &WsResponse, pointer: &str| {
            reply
                .result
                .as_ref()
                .and_then(|r| r.pointer(pointer))
                .cloned()
        };
        let object = field(&found, "/result/objectId").ok_or_else(iframe_gone)?;
        let described = json!({"objectId": object, "depth": 1, "pierce": true});
        let node = scope
            .send("DOM.describeNode", described)
            .await
            .map_err(failure)?;
        let frame_id = field(&node, "/node/frameId")
            .and_then(|id| id.as_str().map(str::to_string))
            .ok_or_else(iframe_gone)?;
        if let Some(document) = field(&node, "/node/contentDocument/backendNodeId") {
            let resolved = scope
                .send("DOM.resolveNode", json!({"backendNodeId": document}))
                .await
                .map_err(failure)?;
            let document = field(&resolved, "/object/objectId")
                .and_then(|id| id.as_str().map(str::to_string))
                .ok_or_else(iframe_gone)?;
            let frame = FrameScope {
                document: Some(document),
                ..scope.clone()
            };
            return Ok((frame, frame_id));
        }
        let browser = BrowserClient::from_client(self.page.session.client().clone());
        let tab = browser.attach(&frame_id).await.map_err(failure)?;
        let frame = FrameScope {
            session: tab.clone(),
            document: None,
            _attached: Some(Arc::new(Attached(tab))),
        };
        Ok((frame, frame_id))
    }
}

/// A frame a [`CdpTarget`] was entered into.
pub(crate) struct FrameRoute {
    /// Where the frame's script runs.
    scope: FrameScope,
    /// Each `<iframe>` from the page down to the frame: where its script
    /// runs and its ref there.
    levels: Vec<(FrameScope, String)>,
    /// Where each frame's content shows in the document holding it, in the
    /// order of `levels`, measured at the first mouse event (after the tool
    /// scrolled its element into view).
    placed: tokio::sync::Mutex<Option<Vec<Placement>>>,
    /// Set once mouse input is known to reach the frame ([`Self::reach`]).
    reached: std::sync::atomic::AtomicBool,
}

/// Where a frame's content shows in the viewport of the document holding
/// it (`util::js::frame_origin`): its corner, and what a pixel to the right
/// and one down in the frame is there. An offset alone put a click in a
/// frame shown smaller, or zoomed, on another of its elements (#406).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Placement {
    corner: (f64, f64),
    across: (f64, f64),
    down: (f64, f64),
}

impl Placement {
    /// What the snippet answered, or `None` when the `<iframe>` is gone.
    fn of(answer: &Value) -> Option<Self> {
        let pair = |x: &Value, y: &Value| Some((x.as_f64()?, y.as_f64()?));
        let along = |key: &str| pair(&answer[key][0], &answer[key][1]);
        Some(Self {
            corner: pair(&answer["x"], &answer["y"])?,
            across: along("across")?,
            down: along("down")?,
        })
    }

    /// The point `(x, y)` of the frame's viewport in the viewport of the
    /// document holding it.
    fn out(&self, (x, y): (f64, f64)) -> (f64, f64) {
        (
            self.corner.0 + x * self.across.0 + y * self.down.0,
            self.corner.1 + x * self.across.1 + y * self.down.1,
        )
    }
}

/// Moves the point `x`, `y` of `params`, if it has one, out of the frames
/// `placed` (outermost first): where it is in the page.
fn move_out(params: &mut Value, placed: &[Placement]) -> Option<(f64, f64)> {
    let inner = (params["x"].as_f64()?, params["y"].as_f64()?);
    let point = placed.iter().rev().fold(inner, |at, frame| frame.out(at));
    params["x"] = json!(point.0);
    params["y"] = json!(point.1);
    Some(point)
}

/// Most `mouseMoved` probes [`FrameRoute::reach`] sends, [`PROBE_PAUSE`]
/// apart (about 1 s).
const PROBES: u32 = 20;

/// The pause between two probes.
const PROBE_PAUSE: std::time::Duration = std::time::Duration::from_millis(50);

impl FrameRoute {
    fn new(route: Route<FrameScope>, page: &FrameScope) -> Self {
        let levels = route
            .levels
            .into_iter()
            .map(|(parent, owner)| (parent.unwrap_or_else(|| page.clone()), owner))
            .collect();
        Self {
            scope: route.frame,
            levels,
            placed: tokio::sync::Mutex::default(),
            reached: std::sync::atomic::AtomicBool::default(),
        }
    }

    /// Waits until mouse input at the page point `(x, y)` reaches the
    /// frame, when it runs in another process than the tab: Chrome routes
    /// input to such a frame only once it has registered it for hit
    /// testing, a moment after it loaded; until then the parent page gets
    /// the event, on the `<iframe>` element, and a click is lost. Harmless
    /// `mouseMoved` events go to the point (one pixel apart, so each is a
    /// move) until the frame sees a `pointermove`, at most [`PROBES`].
    async fn reach(&self, tab: &Tab, (x, y): (f64, f64)) {
        use std::sync::atomic::Ordering;
        if self.reached.load(Ordering::Relaxed)
            || self.scope.session.session_id() == tab.session_id()
        {
            return;
        }
        if self
            .scope
            .value(crate::util::js::POINTER_ARM)
            .await
            .is_err()
        {
            return;
        }
        for probe in 0..PROBES {
            let at = x + f64::from(probe % 2);
            let moved = json!({"type": "mouseMoved", "x": at, "y": y, "button": "none"});
            let _ = tab
                .send_raw_command("Input.dispatchMouseEvent", moved)
                .await;
            let seen = self.scope.value(crate::util::js::POINTER_SEEN).await;
            if seen.is_ok_and(|seen| seen == true) {
                break;
            }
            tokio::time::sleep(PROBE_PAUSE).await;
        }
        self.reached.store(true, Ordering::Relaxed);
    }

    /// Focuses each `<iframe>` from the page down to the frame, in its
    /// parent's script (with the same-origin frames around it): what a
    /// parent may do for a child frame whose Permissions-Policy refuses a
    /// script focus (#165). Best effort: a gone `<iframe>` leaves the focus
    /// where it was, and the tool's check tells.
    pub(crate) async fn focus_owners(&self) {
        for (scope, owner) in &self.levels {
            let _ = scope.value(&crate::util::js::focus(owner)).await;
        }
    }

    /// Where each frame down to this one shows in the document holding it,
    /// outermost first.
    async fn placed(&self) -> CdpResult<Vec<Placement>> {
        let mut known = self.placed.lock().await;
        if let Some(placed) = known.as_ref() {
            return Ok(placed.clone());
        }
        let mut placed = Vec::with_capacity(self.levels.len());
        for (scope, owner) in &self.levels {
            let answer = scope.value(&crate::util::js::frame_origin(owner)).await;
            let Some(frame) = answer.ok().as_ref().and_then(Placement::of) else {
                return Err(CdpError::ProtocolError {
                    code: -32000,
                    message: "The iframe of the frame is gone from the page: take a new snapshot."
                        .into(),
                });
            };
            placed.push(frame);
        }
        *known = Some(placed.clone());
        Ok(placed)
    }

    /// The events of `domain` from where its commands go ([`Self::send`]):
    /// the frame's session, or `None` for the tab's.
    pub(crate) fn on_domain(&self, domain: &'static str) -> Option<EventFilter> {
        in_the_frame(domain).then(|| self.scope.session.on_domain(domain))
    }

    /// Sends `method` for a target entered into the frame: script commands
    /// to the frame, mouse events to `tab` at the frame's point in the page,
    /// anything else (keys, page commands) to `tab`.
    pub(crate) async fn send(
        &self,
        tab: &Tab,
        method: &str,
        mut params: Value,
    ) -> CdpResult<WsResponse> {
        match method {
            "Runtime.evaluate" => self.scope.evaluate(params).await,
            _ if in_the_frame(method) => self.scope.send(method, params).await,
            "Input.dispatchMouseEvent" | "Input.dispatchDragEvent" => {
                let placed = self.placed().await?;
                if let Some(point) = move_out(&mut params, &placed) {
                    self.reach(tab, point).await;
                }
                tab.send_raw_command(method, params).await
            }
            _ => tab.send_raw_command(method, params).await,
        }
    }
}

/// The domains whose commands act on a frame's document, sent to the
/// session it is in: `CSS` works only in one whose `DOM` is enabled.
const FRAME_DOMAINS: [&str; 3] = ["Runtime", "DOM", "CSS"];

/// Whether `name`, a command or a domain, is one of [`FRAME_DOMAINS`].
fn in_the_frame(name: &str) -> bool {
    let domain = name.split('.').next().unwrap_or(name);
    FRAME_DOMAINS.contains(&domain)
}

/// How Chrome reaches the frames of `target`'s tab, and the tab's key in
/// the frame tables (`None` for the browser connection, which has no tab).
pub(crate) fn frames_of(target: &CdpTarget) -> Option<(ChromeFrames, String)> {
    let tab = target.page_tab()?;
    let frames = ChromeFrames {
        page: FrameScope::page(tab.clone()),
    };
    Some((frames, tab.target_id().to_string()))
}

/// `target` entered into frame `number` of its tab (from `tables`).
pub(crate) async fn enter_frame(
    target: CdpTarget,
    tables: &FrameTables,
    number: usize,
) -> Result<CdpTarget, CallToolError> {
    let Some(tab) = target.page_tab().cloned() else {
        return Err(CallToolError::from_message(
            "Frames are reached through a tab: open one first.",
        ));
    };
    let frames = ChromeFrames {
        page: FrameScope::page(tab.clone()),
    };
    let tab_frames = crate::handler::frames::TabFrames {
        reader: &frames,
        tables,
        tab: tab.target_id(),
    };
    let entering = tab_frames.enter(number);
    let call = format!("the look for frame f{number}");
    let route = target.reading(&call, entering).await?;
    Ok(target.in_frame(FrameRoute::new(route, &frames.page)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ISSUE-64 (Chrome): the snippets read through the frames (outline,
    /// search, frame marks) are synchronous and are not awaited: Chrome
    /// runs no microtask while the page is paused in the debugger, so an
    /// awaited evaluation waited for the 10 s timeout.
    #[tokio::test]
    async fn frame_snippets_are_not_awaited() {
        use crate::handler::frames::FrameReader;
        // Given a page whose snippet answers
        let mock = crate::handler::cdp_domains::tests::spawn_recording_mock().await;
        mock.respond_with(
            "Runtime.evaluate",
            |_| json!({"result": {"result": {"type": "object", "value": {"status": "ok"}}}}),
        );
        let address = format!("127.0.0.1:{}", mock.http_port);
        let browser =
            cdp_browser_lite::BrowserClient::connect(&address, std::time::Duration::from_secs(2))
                .await
                .unwrap();
        let reader = ChromeFrames {
            page: FrameScope::page(browser.attach("T-tab-1").await.unwrap()),
        };
        // When a snippet is read in the page
        let value = reader.evaluate(None, "SNIPPET").await.unwrap();
        // Then it was evaluated by value, without awaiting a promise
        assert_eq!(value["status"], "ok");
        let sent = mock.commands_named("Runtime.evaluate");
        let snippet = sent
            .iter()
            .find(|c| c.params["expression"] == "SNIPPET")
            .unwrap();
        assert_eq!(snippet.params["returnByValue"], true);
        assert_ne!(snippet.params["awaitPromise"], true);
    }

    /// A `DOMSnapshot.captureSnapshot` reply whose document has the nodes
    /// `nodes`, each (its parent's index, its name, the mode of the shadow
    /// root it is in or ""), with backend ids from 100 on; its second
    /// document, an iframe's, has a closed root of its own.
    fn captured(nodes: &[(i64, &str, &str)]) -> Value {
        let mut strings: Vec<String> = vec!["closed".into(), "open".into()];
        let (mut parents, mut names, mut marked, mut modes) = (vec![], vec![], vec![], vec![]);
        for (at, (parent, name, mode)) in nodes.iter().enumerate() {
            parents.push(*parent);
            names.push(strings.len());
            strings.push((*name).to_string());
            if !mode.is_empty() {
                marked.push(at);
                modes.push(usize::from(*mode == "open"));
            }
        }
        let ids: Vec<usize> = (100..100 + nodes.len()).collect();
        let page = json!({"parentIndex": parents, "nodeName": names, "backendNodeId": ids,
            "shadowRootType": {"index": marked, "value": modes}});
        let framed = json!({"parentIndex": [-1, 0], "nodeName": [0, 0], "backendNodeId": [900, 901],
            "shadowRootType": {"index": [1], "value": [0]}});
        json!({"documents": [{"nodes": page}, {"nodes": framed}], "strings": strings})
    }

    /// The outline of a page Chrome captures as `page`, and what the mock
    /// got: every node resolves to a handle named after its id.
    async fn outlined(
        page: Value,
    ) -> (
        Value,
        &'static cdp_browser_lite::test_support::mock_devtools::MockDevTools,
    ) {
        use crate::handler::frames::FrameReader;
        let mock = crate::handler::cdp_domains::tests::spawn_recording_mock().await;
        let small = json!({"type": "boolean", "value": true});
        mock.respond_with(
            "Runtime.evaluate",
            move |_| json!({"result": {"result": small.clone()}}),
        );
        mock.respond_with("DOMSnapshot.captureSnapshot", move |_| page.clone());
        mock.respond_with(
            "DOM.resolveNode",
            |params| json!({"object": {"objectId": format!("N{}", params["backendNodeId"])}}),
        );
        let outline = json!({"type": "object", "value": {"status": "ok", "text": "- x"}});
        mock.respond_with(
            "Runtime.callFunctionOn",
            move |_| json!({"result": {"result": outline.clone()}}),
        );
        let address = format!("127.0.0.1:{}", mock.http_port);
        let browser =
            cdp_browser_lite::BrowserClient::connect(&address, std::time::Duration::from_secs(2))
                .await
                .unwrap();
        let reader = ChromeFrames {
            page: FrameScope::page(browser.attach("T-tab-1").await.unwrap()),
        };
        let value = reader.outline(None, "OUTLINE_EXPRESSION").await.unwrap();
        (value, mock)
    }

    /// ISSUE-42: the page's outline gets the closed shadow roots Chrome
    /// captures (the page's own: not an iframe's), by a node of each handed
    /// to it as arguments, never left in the page; the handles are
    /// released. The document is captured flat: described, it nested deeper
    /// than the client parses on a page 60 levels deep, and each outline
    /// waited 10 s.
    #[tokio::test]
    async fn closed_shadow_roots_reach_the_outline() {
        // Given a page with a closed root under x-w, holding a paragraph
        // and a host of a closed root, and an open root with another
        let page = captured(&[
            (-1, "#document", ""),
            (0, "BODY", ""),
            (1, "X-W", ""),
            (2, "::before", "closed"),
            (2, "UL", "closed"),
            (4, "LI", "closed"),
            (5, "B", "closed"),
            (4, "X-I", "closed"),
            (7, "#text", "closed"),
            (1, "X-O", ""),
            (9, "I", "open"),
        ]);
        // When it is outlined
        let (value, mock) = outlined(page).await;
        // Then the outline ran with a node of each closed root: the first
        // of x-w's, and of what may be a host in it
        assert_eq!(value["status"], "ok");
        let call = &mock.commands_named("Runtime.callFunctionOn")[0].params;
        assert_eq!(call["objectId"], "N104");
        let handed = json!([{"objectId": "N104"}, {"objectId": "N108"}]);
        assert_eq!(call["arguments"], handed);
        // ISSUE-64: not awaited, so a page paused in the debugger answers
        assert!(call.get("awaitPromise").is_none(), "{call}");
        let declaration = call["functionDeclaration"].as_str().unwrap();
        for part in [
            "const __bcm_closed_roots__ = new Map(",
            "node.getRootNode()",
            "root.mode === 'closed'",
            "OUTLINE_EXPRESSION",
        ] {
            assert!(declaration.contains(part), "{part}: {declaration}");
        }
        assert_eq!(mock.commands_named("Runtime.releaseObjectGroup").len(), 1);
        assert!(mock.commands_named("DOM.describeNode").is_empty());
    }

    /// #242: every closed shadow root of a page within the element scan
    /// (20 000 elements) reaches the outline: a cap of 200 left out the
    /// elements of the 201st and later, saying nothing.
    #[tokio::test]
    async fn every_closed_shadow_root_reaches_the_outline() {
        // Given a page with 250 closed roots
        let mut nodes = vec![(-1, "#document", "")];
        for host in 0..250 {
            nodes.extend([(0, "SPAN", ""), (host * 2 + 1, "B", "closed")]);
        }
        // When the page is outlined
        let (_, mock) = outlined(captured(&nodes)).await;
        // Then all 250 are handed to it
        let call = &mock.commands_named("Runtime.callFunctionOn")[0].params;
        let handed = call["arguments"].as_array().unwrap();
        assert_eq!(handed.len(), 250);
        assert_eq!(handed[249], json!({"objectId": "N600"}));
    }

    /// A Chrome page whose iframe `e2` (at (100, 200)) shows the in-process
    /// frame `FRAME1`, whose document object is `DOC`.
    async fn page_with_a_frame()
    -> &'static cdp_browser_lite::test_support::mock_devtools::MockDevTools {
        let mock = crate::handler::cdp_domains::tests::spawn_recording_mock().await;
        mock.respond_with("Runtime.evaluate", |params| {
            let value = if params.get("returnByValue").is_none() {
                json!({"type": "object", "objectId": "IFRAME"})
            } else {
                json!({"type": "object", "value": {"status": "ok", "x": 100, "y": 200, "across": [1, 0], "down": [0, 1]}})
            };
            json!({"result": {"result": value}})
        });
        mock.respond_with(
            "DOM.describeNode",
            |_| json!({"node": {"frameId": "FRAME1", "contentDocument": {"backendNodeId": 7}}}),
        );
        mock.respond_with(
            "DOM.resolveNode",
            |_| json!({"object": {"objectId": "DOC"}}),
        );
        mock.respond_with(
            "Runtime.callFunctionOn",
            |_| json!({"result": {"result": {"type": "number", "value": 2}}}),
        );
        mock
    }

    /// A Chrome page whose iframe `e2` (at (100, 200)) shows `FRAME1`, out
    /// of process (no content document in its node), whose page sees the
    /// mouse from the second probe on (`seen` counts the probes' checks).
    async fn page_with_an_out_of_process_frame(
        seen: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) -> &'static cdp_browser_lite::test_support::mock_devtools::MockDevTools {
        let mock = crate::handler::cdp_domains::tests::spawn_recording_mock().await;

        mock.respond_with("Runtime.evaluate", move |params| {
            let expression = params["expression"].as_str().unwrap_or_default();
            let value = if params.get("returnByValue").is_none() {
                json!({"type": "object", "objectId": "IFRAME"})
            } else if expression == crate::util::js::POINTER_SEEN {
                let probes = seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                json!({"type": "boolean", "value": probes >= 1})
            } else {
                json!({"type": "object", "value": {"status": "ok", "x": 100, "y": 200, "across": [1, 0], "down": [0, 1]}})
            };
            json!({"result": {"result": value}})
        });
        mock.respond_with(
            "DOM.describeNode",
            |_| json!({"node": {"frameId": "FRAME1"}}),
        );
        mock
    }

    /// A handler on the mock's page whose tab knows `FRAME1`, shown by its
    /// iframe `e2`, as frame f1.
    async fn with_frame_one(
        mock: &'static cdp_browser_lite::test_support::mock_devtools::MockDevTools,
    ) -> crate::handler::McpHandler {
        let handler = crate::handler::cdp_domains::tests::mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        crate::handler::cdp_domains::tests::register_tab_on(&session, mock.http_port).await;
        let page = session.target(None).await.unwrap();
        let key = page.page_tab().unwrap().target_id().to_string();
        let entry = crate::handler::frames::FrameEntry {
            key: "FRAME1".into(),
            parent: 0,
            owner: "e2".into(),
        };
        session.frames.with(&key, |table| table.register(entry));
        handler
    }

    /// ISSUE-27: before the first mouse event into an out-of-process frame,
    /// the mouse moves to the point until the frame sees it (Chrome hands
    /// the frame its input only once registered, a moment after it
    /// loaded); then the event is sent, once.
    #[tokio::test]
    async fn out_of_process_frames_are_reached_before_input() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        // Given an out-of-process frame f1 that sees the second probe
        let seen = std::sync::Arc::new(AtomicUsize::new(0));
        let mock = page_with_an_out_of_process_frame(seen.clone()).await;
        let handler = with_frame_one(mock).await;
        // When an element of it is pressed
        let target = crate::handler::resolve_target_at(&handler, None, None, Some("f1e5"))
            .await
            .unwrap();
        let press = json!({"type": "mousePressed", "x": 5, "y": 6, "button": "left"});
        crate::handler::send_or(&target, "Input.dispatchMouseEvent", press, "CDP Error")
            .await
            .unwrap();
        // Then two probes moved the mouse there before the one press
        let events: Vec<(String, Value)> = mock
            .commands_named("Input.dispatchMouseEvent")
            .into_iter()
            .map(|c| {
                (
                    c.params["type"].as_str().unwrap_or_default().into(),
                    c.params["x"].clone(),
                )
            })
            .collect();
        let expected = [
            ("mouseMoved".to_string(), json!(105.0)),
            ("mouseMoved".to_string(), json!(106.0)),
            ("mousePressed".to_string(), json!(105.0)),
        ];
        assert_eq!(events, expected);
        assert_eq!(seen.load(Ordering::SeqCst), 2);
    }

    /// `get_css_styles` in an out-of-process frame: its `CSS` commands go to
    /// the frame's session, as its `DOM` ones do, and the stylesheets the
    /// frame announces are heard there. They went to the tab's, where `DOM`
    /// is not enabled: "DOM agent needs to be enabled first".
    #[tokio::test]
    async fn an_out_of_process_frame_answers_css() {
        use tokio_stream::StreamExt;
        // Given a call in the out-of-process frame f1
        let mock = page_with_an_out_of_process_frame(Default::default()).await;
        let handler = with_frame_one(mock).await;
        let target = crate::handler::resolve_target_at(&handler, None, None, Some("f1e5"))
            .await
            .unwrap();
        // When its DOM and CSS are enabled
        let mut events = target.on_domain("CSS");
        for method in ["DOM.enable", "CSS.enable"] {
            target.send_raw_command(method, json!({})).await.unwrap();
        }
        // Then both went to one session, the frame's
        let session = |method: &str| mock.commands_named(method)[0].session_id.clone();
        let tab = target.page_tab().unwrap().session_id().to_string();
        assert_eq!(session("CSS.enable"), session("DOM.enable"));
        assert_ne!(session("CSS.enable").as_deref(), Some(tab.as_str()));
        // And a stylesheet announced there is heard
        let frame = session("CSS.enable");
        let sheet = json!({"header": {"styleSheetId": "s1"}});
        mock.emit("CSS.styleSheetAdded", sheet, frame.as_deref());
        let heard = tokio::time::timeout(std::time::Duration::from_secs(1), events.next()).await;
        let heard = heard.expect("heard").unwrap().unwrap();
        assert_eq!(heard.method.as_deref(), Some("CSS.styleSheetAdded"));
    }

    /// ISSUE-27: a target entered into an in-process frame (found from its
    /// iframe's node) runs script on the frame's document, and its mouse
    /// events go to the tab offset by where the frame's content starts.
    #[tokio::test]
    async fn an_in_process_frame_gets_script_and_offset_mouse_events() {
        // Given frame f1 of the page, shown by the iframe e2 at (100, 200)
        let mock = page_with_a_frame().await;
        let handler = with_frame_one(mock).await;
        // When a call acts on f1e5
        let target = crate::handler::resolve_target_at(&handler, None, None, Some("f1e5"))
            .await
            .unwrap();
        let value = crate::handler::snippet_value(&target, "1 + 1")
            .await
            .unwrap();
        let click = json!({"type": "mousePressed", "x": 5, "y": 6, "button": "left"});
        crate::handler::send_or(&target, "Input.dispatchMouseEvent", click, "CDP Error")
            .await
            .unwrap();
        // Then its script ran on the frame's document, marked as f1
        assert_eq!(value, json!(2));
        let calls = mock.commands_named("Runtime.callFunctionOn");
        assert!(
            calls.iter().all(|c| c.params["objectId"] == "DOC"),
            "{calls:?}"
        );
        let script: Vec<&str> = calls
            .iter()
            .filter_map(|c| c.params["functionDeclaration"].as_str())
            .collect();
        assert!(
            script[0].contains("browser-control-mcp.frame')] = 1"),
            "{script:?}"
        );
        assert!(script[1].contains("1 + 1"), "{script:?}");
        // And the mouse event landed at the frame's point in the page
        let pressed = &mock.commands_named("Input.dispatchMouseEvent")[0].params;
        assert_eq!(
            (pressed["x"].clone(), pressed["y"].clone()),
            (json!(105.0), json!(206.0))
        );
    }

    /// What a recorded command of the focus delegation tests did: the
    /// frame's preparation or focus snippet (`frame`), the focus of the
    /// `<iframe>` in the page (`owner`), or something else (`None`).
    fn delegation_step(
        command: &cdp_browser_lite::test_support::mock_devtools::RecordedCommand,
    ) -> Option<&'static str> {
        let script = command.params["functionDeclaration"]
            .as_str()
            .or_else(|| command.params["expression"].as_str())
            .unwrap_or_default();
        let focusing = script.contains("const focusBlocked");
        match command.method.as_str() {
            "Runtime.callFunctionOn" if focusing => Some("frame"),
            "Runtime.evaluate" if focusing && script.contains("\"e2\"") => Some("owner"),
            _ => None,
        }
    }

    /// A Chrome page whose in-process frame `FRAME1` (iframe `e2`) answers
    /// its focusing snippet `first`, then `then`; the page focuses `e2`, and
    /// a fill's check finds the text typed.
    async fn page_with_a_focus_refusing_frame(
        first: Value,
        then: Value,
    ) -> &'static cdp_browser_lite::test_support::mock_devtools::MockDevTools {
        let mock = page_with_a_frame().await;
        mock.respond_with("Runtime.evaluate", |params| {
            let expression = params["expression"].as_str().unwrap_or_default();
            let value = if params.get("returnByValue").is_none() {
                json!({"type": "object", "objectId": "IFRAME"})
            } else if expression.contains("const focusBlocked") {
                json!({"type": "object", "value": {"status": "focused"}})
            } else {
                json!({"type": "object", "value": {"status": "ok", "x": 100, "y": 200, "across": [1, 0], "down": [0, 1]}})
            };
            json!({"result": {"result": value}})
        });
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        mock.respond_with("Runtime.callFunctionOn", move |params| {
            let script = params["functionDeclaration"].as_str().unwrap_or_default();
            let value = if script.contains("const focusBlocked") {
                let n = calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if n == 0 { first.clone() } else { then.clone() }
            } else if script.contains("status: 'done'") {
                json!({"status": "done", "matches": true, "empty": false, "rejected": false, "append": false})
            } else {
                json!(1)
            };
            json!({"result": {"result": {"type": "object", "value": value}}})
        });
        mock
    }

    /// #165 (Chrome 158+): when the focus does not land in a frame of
    /// another origin (its policy may refuse a script focus, and its
    /// script has no `frameElement` to focus), its `<iframe>` is focused in
    /// the page, as a parent may hand a child the focus, and the snippet
    /// runs once more; no click is sent.
    #[tokio::test]
    async fn a_refused_focus_is_handed_down_from_the_parent() {
        let unfocused = json!({"status": "not_editable", "reason": "it cannot take focus (hidden or inert)", "unfocused": true});
        let ready = json!({"status": "ready", "prefix": "", "keys": [], "multiline": false});
        for (tool, first, then) in [
            ("fill_input", unfocused, ready),
            (
                "press_key",
                json!({"status": "unfocusable"}),
                json!({"status": "focused"}),
            ),
        ] {
            // Given a frame whose first focus fails
            let mock = page_with_a_focus_refusing_frame(first, then).await;
            let handler = with_frame_one(mock).await;
            // When the tool acts on an element of it
            let arguments = match tool {
                "fill_input" => json!({"selector": "f1e5", "text": "ok"}),
                _ => json!({"selector": "f1e5", "key": "Enter"}),
            };
            let call = crate::handler::cdp_domains::tests::call(tool, arguments);
            let reply = match tool {
                "fill_input" => {
                    super::super::input::fill_input::FillInputTool::handle(call, &handler).await
                }
                _ => super::super::input::press_key::PressKeyTool::handle(call, &handler).await,
            };
            // Then it succeeded after the page focused the frame's iframe
            assert!(reply.is_ok(), "{tool}: {:?}", reply.err());
            let steps: Vec<&str> = mock.commands().iter().filter_map(delegation_step).collect();
            assert_eq!(steps, ["frame", "owner", "frame"], "{tool}");
            // And no click was sent
            assert!(
                mock.commands_named("Input.dispatchMouseEvent").is_empty(),
                "{tool}"
            );
        }
    }

    /// #165: a focus the frame's Permissions-Policy still refuses after
    /// the delegation fails naming the policy and `click_element`; a
    /// hidden element keeps its message.
    #[tokio::test]
    async fn a_focus_the_policy_refuses_names_it() {
        let blocked = json!({"status": "focus_blocked"});
        for tool in ["fill_input", "press_key"] {
            // Given a frame whose policy refuses every script focus
            let mock = page_with_a_focus_refusing_frame(blocked.clone(), blocked.clone()).await;
            let handler = with_frame_one(mock).await;
            // When the tool acts on an element of it
            let arguments = match tool {
                "fill_input" => json!({"selector": "f1e5", "text": "ok"}),
                _ => json!({"selector": "f1e5", "key": "Enter"}),
            };
            let call = crate::handler::cdp_domains::tests::call(tool, arguments);
            let reply = match tool {
                "fill_input" => {
                    super::super::input::fill_input::FillInputTool::handle(call, &handler).await
                }
                _ => super::super::input::press_key::PressKeyTool::handle(call, &handler).await,
            };
            // Then it fails naming the policy, after one delegation
            let error = reply.err().unwrap().to_string();
            assert!(
                error.contains("Permissions-Policy denies focus-without-user-activation; click_element the field first"),
                "{tool}: {error}"
            );
            let steps: Vec<&str> = mock.commands().iter().filter_map(delegation_step).collect();
            assert_eq!(steps, ["frame", "owner", "frame"], "{tool}");
            assert!(
                mock.commands_named("Input.dispatchKeyEvent").is_empty(),
                "{tool}"
            );
        }
    }

    /// ISSUE-27, #406: a mouse event's point moves to where the frame shows
    /// it in the page, through each frame it is in and the scale each is
    /// shown at; an event without a point stays as it is.
    #[test]
    fn mouse_events_move_to_where_the_frame_shows_them() {
        // Given a frame at (100, 7.5) of a frame shown at half its size
        let half = json!({"status": "ok", "x": 10, "y": 20, "across": [0.5, 0], "down": [0, 0.5]});
        let plain = json!({"status": "ok", "x": 100, "y": 7.5, "across": [1, 0], "down": [0, 1]});
        let placed = [&half, &plain].map(|answer| Placement::of(answer).unwrap());
        // When an event at (10, 20) of the inner one is sent
        let mut params = json!({"type": "mousePressed", "x": 10.0, "y": 20, "button": "left"});
        let point = move_out(&mut params, &placed);
        // Then it goes to (110, 27.5) of the outer one, halved in the page
        assert_eq!(point, Some((65.0, 33.75)));
        assert_eq!(
            (params["x"].clone(), params["y"].clone()),
            (json!(65.0), json!(33.75))
        );
        // And a turned frame swaps the axes
        let turned =
            Placement::of(&json!({"x": 150, "y": 0, "across": [0, 1], "down": [-1, 0]})).unwrap();
        assert_eq!(turned.out((50.0, 80.0)), (70.0, 50.0));
        let mut keys = json!({"type": "keyDown", "key": "a"});
        assert_eq!(move_out(&mut keys, &placed), None);
        assert!(keys.get("x").is_none());
        // And a frame gone from the page is placed nowhere
        assert_eq!(Placement::of(&json!({"status": "missing"})), None);
    }
}
