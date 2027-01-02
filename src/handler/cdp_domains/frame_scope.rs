//! Frames of another origin on Chrome (#27, see `handler::frames`). Such a
//! frame is either out of process, with a target of its own, reached in the
//! session that watches it (`frame_watch`) or, when none does, in one attached
//! here for the call, or in the page's process, reached through the tab's
//! session. The server's snippets run in the world it has in the frame
//! ([`own_world`]).
//!
//! A [`CdpTarget`] entered into a frame ([`enter_frame`]) sends its script
//! commands (`Runtime.*`, `DOM.*`, `CSS.*`) there and its mouse events to
//! the tab, at the point where the page shows it: the tools run
//! unchanged, with their checks in the frame and their input where a user's
//! would go.

use crate::handler::cdp_domains::cdp_target::{Attached, CdpTarget};
use crate::handler::cdp_domains::debugger::frames::DebuggedFrame;
use crate::handler::cdp_domains::own_world::{self, LastWorld};
use crate::handler::cdp_domains::page::leaving::{self, Leaving};
use crate::handler::dialogs::DialogState;
use crate::handler::frames::{FrameReader, FrameTables, Route, TabFrames, unknown_frame};
use crate::util::js::NATIVE;
use crate::util::outline;
use cdp_browser_lite::{CdpError, CdpResult, EventFilter, Tab, WsResponse};
use rust_mcp_sdk::schema::CallToolError;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::Mutex;

/// Where the script of a frame runs on Chrome.
#[derive(Clone)]
pub(crate) struct FrameScope {
    /// The session: the tab's, or the frame's own target (out of process).
    session: Tab,
    /// The frame, when it shares its session with its parent.
    in_process: Option<InProcess>,
    /// The frame target attached for this scope (or its parent's), when no
    /// session watches it: detached once the last clone is dropped.
    _attached: Option<Arc<Attached>>,
    /// Whether the page of that target is on its way to another; `None` in the
    /// tab's session, which whoever asks the frame looks at first.
    page: Option<Arc<Mutex<DialogState>>>,
}

/// A frame of another origin in the process of the page that holds it.
#[derive(Clone)]
struct InProcess {
    /// The frame's id.
    id: String,
    /// A handle on its document, of the world of the page's scripts.
    document: String,
}

impl FrameScope {
    /// The tab's page.
    pub(crate) fn page(tab: Tab) -> Self {
        Self {
            session: tab,
            in_process: None,
            _attached: None,
            page: None,
        }
    }

    /// A frame with a target of its own, `attached` for the call.
    fn attached(attached: Attached) -> Self {
        Self {
            session: attached.session().clone(),
            in_process: None,
            _attached: Some(Arc::new(attached)),
            page: None,
        }
    }

    /// A frame with a target of its own that the server watches: asked in the
    /// session that does, which lasts as long as the frame (see [`own_world`]).
    fn watched(frame: DebuggedFrame) -> Self {
        Self {
            session: frame.tab,
            in_process: None,
            _attached: None,
            page: Some(frame.page),
        }
    }

    /// The frame's id.
    fn id(&self) -> &str {
        let in_process = self.in_process.as_ref();
        in_process.map_or(self.session.target_id(), |frame| &frame.id)
    }

    /// Whether the frame is on its way to another page, when it has a target of
    /// its own.
    async fn leaving(&self) -> Option<Leaving> {
        self.page.as_ref()?.lock().await.leaves.clone()
    }

    /// [`CdpTarget::page_first`] in the frame's own session.
    async fn page_first(&self, method: &str) -> CdpResult<()> {
        let Some(page) = &self.page else {
            return Ok(());
        };
        let own = CdpTarget::tab(self.session.clone()).guarding(page.clone());
        own.page_first(method).await
    }

    /// `Runtime.evaluate` with `params` in the world the server has in the
    /// frame, which `last` keeps.
    async fn evaluate_own(&self, params: Value, last: &LastWorld) -> CdpResult<WsResponse> {
        self.page_first("Runtime.evaluate").await?;
        own_world::evaluate(&self.session, self.id(), params, last).await
    }

    /// `Runtime.evaluate` with `params` among the scripts of the frame's page:
    /// on its document object when it has one (`expression`, `returnByValue`,
    /// `awaitPromise` and `silent` are kept; the answer has the same shape).
    async fn evaluate(&self, params: Value) -> CdpResult<WsResponse> {
        self.page_first("Runtime.evaluate").await?;
        let Some(InProcess { document, .. }) = &self.in_process else {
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
            "silent": params["silent"].as_bool().unwrap_or(false),
        });
        self.session
            .send_raw_command("Runtime.callFunctionOn", call)
            .await
    }

    /// Another command, on the frame's session.
    async fn send(&self, method: &str, params: Value) -> CdpResult<WsResponse> {
        self.page_first(method).await?;
        self.session.send_raw_command(method, params).await
    }

    /// The value of a snippet in the frame, or its exception. The snippets
    /// are synchronous and not awaited: Chrome runs no microtask while the
    /// page is paused in the debugger, so an awaited one would wait for the
    /// timeout (ISSUE-64).
    async fn value(&self, expression: &str) -> Result<Value, CallToolError> {
        self.value_in(World::Own, expression).await
    }

    /// [`Self::value`], in `world`.
    async fn value_in(&self, world: World, expression: &str) -> Result<Value, CallToolError> {
        let reply = match world {
            World::Own => {
                let params = json!({"expression": expression, "returnByValue": true});
                self.evaluate_own(params, &LastWorld::default()).await
            }
            World::Page => {
                let params = crate::handler::page_read(expression);
                self.evaluate(params).await
            }
        };
        crate::handler::snippet_outcome(reply.map_err(failure)?.result.unwrap_or_default())
    }

    /// The id of the context of `world` in the frame.
    async fn context(&self, world: World, group: &str) -> Option<u64> {
        if world == World::Own {
            self.page_first("Runtime.evaluate").await.ok()?;
            return own_world::id(&self.session, self.id()).await.ok();
        }
        // The middle of any handle of it (`<isolate>.<context>.<object>`),
        // here one on its document, in `group`.
        let handle = match &self.in_process {
            Some(frame) => frame.document.clone(),
            None => {
                let document = json!({"expression": "document", "objectGroup": group});
                let reply = self.evaluate(document).await.ok()?.result?;
                reply["result"]["objectId"].as_str()?.to_string()
            }
        };
        handle.split('.').nth(1)?.parse().ok()
    }
}

/// Whose names a script of a frame sees.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum World {
    /// The server's ([`own_world`]).
    Own,
    /// The page's.
    Page,
}

impl World {
    /// What gives the shadow root of `shadows` by its host, one of `hosts`: a
    /// `Map` where there surely is one.
    const fn closed_roots(self) -> &'static str {
        match self {
            Self::Own => "new Map(hosts.map((host, at) => [host, shadows[at]]))",
            Self::Page => "({ get: host => shadows[hosts.indexOf(host)] })",
        }
    }

    /// The function `code` as it is sent to run there.
    fn function(self, code: &str) -> String {
        match self {
            Self::Own => own_world::outgoing(code),
            Self::Page => own_world::named(code),
        }
    }
}

/// What the object group of the closed shadow roots handed to one outline
/// is named after: each outline has its own, released after it (#275).
const CLOSED_ROOTS: &str = "browser-control-closed-roots";

/// Most elements a document may have for its closed shadow roots to be
/// looked for: Chrome describes the whole of it to find them. It bounds the
/// roots too, each with its host: all of them are outlined (a cap of 200
/// left the rest out, #242; 10 000 take about a second).
const CLOSED_ROOT_SCAN_MAX: usize = 20_000;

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

/// Handles (in `group`) on `nodes` (backend node ids) for a script of `world`
/// in `scope`, in their order, but those that are gone, and those of a document
/// of another origin, which Chrome gives it none on. Asked for at once: a page
/// all in one closed root has thousands.
async fn handles_on(
    (scope, world): (&FrameScope, World),
    nodes: &[u64],
    group: &str,
) -> Vec<String> {
    let mut resolve = json!({"objectGroup": group});
    match scope.context(world, group).await {
        Some(context) => resolve["executionContextId"] = json!(context),
        // Chrome would give those of the page's scripts.
        None if world == World::Own => return Vec::new(),
        None => {}
    }
    let mut asked = tokio::task::JoinSet::new();
    for (at, node) in nodes.iter().enumerate() {
        let scope = scope.clone();
        let mut resolve = resolve.clone();
        resolve["backendNodeId"] = json!(node);
        asked.spawn(async move {
            let reply = scope.send("DOM.resolveNode", resolve).await.ok()?;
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

/// The value of `expression` in `world` in `scope`, where
/// `__bcm_closed_roots__` gives an element's closed shadow root: one of those
/// the nodes `closed` are in ([`ChromeFrames::closed_roots`]). They are handed to
/// it as arguments of the call, so the page's own scripts never get them.
async fn with_roots(
    (scope, world): (&FrameScope, World),
    closed: &[u64],
    expression: &str,
) -> Result<Value, CallToolError> {
    if closed.is_empty() {
        return scope.value_in(world, expression).await;
    }
    let group = super::object_group::unique(CLOSED_ROOTS);
    let roots = handles_on((scope, world), closed, &group).await;
    let outcome = match roots.first() {
        None => scope.value_in(world, expression).await,
        Some(first) => {
            let function = format!(
                "function (...nodes) {{ {NATIVE} const shadows = nodes.map(node => native(node, 'getRootNode')()).filter(shadow => shadow.mode === 'closed'), hosts = shadows.map(shadow => shadow.host); \
                 const __bcm_closed_roots__ = {}; return (\n{expression}\n); }}",
                world.closed_roots()
            );
            let call = json!({
                "objectId": first,
                "functionDeclaration": world.function(&function),
                "arguments": roots.iter().map(|id| json!({"objectId": id})).collect::<Vec<_>>(),
                "returnByValue": true,
                "silent": world == World::Page,
            });
            match scope.send("Runtime.callFunctionOn", call).await {
                Ok(reply) => crate::handler::snippet_outcome(reply.result.unwrap_or_default()),
                Err(error) => Err(failure(error)),
            }
        }
    };
    let release = json!({"objectGroup": group});
    let _ = scope
        .session
        .send_raw_command_no_reply("Runtime.releaseObjectGroup", release);
    outcome
}

/// How many times a page is outlined whose elements change between what its
/// scripts say of them and the outline that is told it.
const OUTLINES: u32 = 3;

/// The value of `expression`, an outline snippet, in `scope`: with the closed
/// shadow roots the nodes `closed` are in, and what only the page's scripts
/// know of its elements (`util::outline::given`). Its `same` (whether the
/// document was outlined before, see `outline::changes_read`) is what the first
/// said, unless another document came: each marks the one it outlines.
async fn outlined(
    scope: &FrameScope,
    closed: &[u64],
    expression: &str,
) -> Result<Value, CallToolError> {
    let (mut attempt, mut new) = (1, false);
    loop {
        let given = with_roots((scope, World::Page), closed, &outline::given()).await;
        let expression = outline::with_given(expression, &given.unwrap_or_default());
        let mut outcome = with_roots((scope, World::Own), closed, &expression).await?;
        new |= outcome["same"] == false;
        if attempt == OUTLINES || outcome["moved"] != true {
            if new {
                outcome["same"] = json!(false);
            }
            return Ok(outcome);
        }
        attempt += 1;
    }
}

/// The value of `expression`, an outline snippet, in the page of `target`, as
/// [`FrameReader::outline`] gives it but for the closed shadow roots, which
/// take a capture of the whole page.
pub(crate) async fn page_outline(
    target: &CdpTarget,
    expression: &str,
) -> Result<Value, CallToolError> {
    match target.page_tab() {
        Some(tab) => outlined(&FrameScope::page(tab.clone()), &[], expression).await,
        None => crate::handler::snippet_value(target, expression).await,
    }
}

/// A document of a `DOMSnapshot.captureSnapshot`: the page's or a frame's,
/// of its process.
struct Captured {
    /// The id of the frame that shows it.
    frame: String,
    /// The documents its own frames show, by their place in the snapshot,
    /// each after the one holding it.
    holds: Vec<usize>,
    /// Backend ids of nodes in its closed shadow roots ([`in_closed_roots`]).
    closed: Vec<u64>,
}

impl Captured {
    /// The documents of `snapshot`.
    fn all(snapshot: &Value) -> Vec<Self> {
        let strings = &snapshot["strings"];
        let documents = snapshot["documents"].as_array().into_iter().flatten();
        let captured = documents.map(|document| Self {
            frame: string(strings, &document["frameId"])
                .unwrap_or_default()
                .to_string(),
            holds: rare(&document["nodes"]["contentDocumentIndex"])
                .filter_map(|(_, held)| index(held))
                .collect(),
            closed: in_closed_roots(&document["nodes"], strings),
        });
        captured.collect()
    }

    /// The nodes in the closed shadow roots of the document of `frame` (the
    /// first one's without it) and of those in its frames.
    fn within(documents: &[Self], frame: Option<&str>) -> Vec<u64> {
        let of_frame = |document: &Self| frame.is_none_or(|id| document.frame == id);
        let mut inside: std::collections::HashSet<usize> =
            documents.iter().position(of_frame).into_iter().collect();
        let mut nodes = Vec::new();
        for (at, document) in documents.iter().enumerate() {
            if inside.contains(&at) {
                inside.extend(&document.holds);
                nodes.extend(&document.closed);
            }
        }
        nodes
    }
}

/// `value` as an index.
fn index(value: &Value) -> Option<usize> {
    value.as_u64().and_then(|n| usize::try_from(n).ok())
}

/// The string `at` names in `strings`, a snapshot's table of them.
fn string<'a>(strings: &'a Value, at: &Value) -> Option<&'a str> {
    strings[index(at)?].as_str()
}

/// What the snapshot says of some nodes only (`{index, value}`): each node
/// with its value.
fn rare(said: &Value) -> impl Iterator<Item = (&Value, &Value)> {
    let list = |key: &str| said[key].as_array().into_iter().flatten();
    list("index").zip(list("value"))
}

/// The backend node ids of nodes in the closed shadow roots of a captured
/// document (its `nodes`, with the snapshot's `strings`), at least one of
/// each that is not empty, in document order; none of one with too many
/// elements ([`CLOSED_ROOT_SCAN_MAX`]). The snapshot is the page as shown: a
/// host's children are its shadow root's, each marked with that root's mode,
/// and the root itself is not listed. So a node marked closed under one that
/// is not is the root's; under one that is too, it is of the same root, or of
/// a root of its parent when that may host one ([`HOSTS`]): one child of each
/// such parent is taken.
fn in_closed_roots(nodes: &Value, strings: &Value) -> Vec<u64> {
    let kinds = nodes["nodeType"].as_array().into_iter().flatten();
    if kinds.filter(|kind| **kind == json!(1)).count() > CLOSED_ROOT_SCAN_MAX {
        return Vec::new();
    }
    let name = |at: usize| string(strings, &nodes["nodeName"][at]).unwrap_or_default();
    let closed: std::collections::BTreeSet<usize> = rare(&nodes["shadowRootType"])
        .filter(|(_, mode)| string(strings, mode) == Some("closed"))
        .filter_map(|(at, _)| index(at))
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
    page: FrameScope,
    /// The tab, which knows whether its frames are on their way to a page.
    target: CdpTarget,
    /// The documents captured for the outlines, by session: the frames of a
    /// process share a snapshot, and an outline is made of all of them.
    captured: Mutex<std::collections::HashMap<String, Documents>>,
}

/// The documents of one process.
type Documents = Arc<Vec<Captured>>;

impl ChromeFrames {
    /// The frames of the page of `target`, whose session is `tab`.
    fn of(target: &CdpTarget, tab: Tab) -> Self {
        Self {
            page: FrameScope::page(tab),
            target: target.clone(),
            captured: Mutex::default(),
        }
    }

    /// Nodes (their backend ids) that give the closed shadow roots of the
    /// document of `scope` and of those in its frames (each its own, by
    /// `getRootNode()`): its script cannot reach them, Chrome can. Empty when
    /// there are none, the document is too large ([`CLOSED_ROOT_SCAN_MAX`]),
    /// or anything fails.
    ///
    /// Chrome's snapshot of the document is flat. Its description
    /// (`DOM.describeNode`) nests two levels of JSON per level of the page:
    /// from some 60 on it was deeper than the protocol client parses, which
    /// dropped it, so each outline waited 10 s for it and had no closed root.
    async fn closed_roots(&self, scope: &FrameScope) -> Vec<u64> {
        let small = format!(
            "(() => {{ {NATIVE} return native(document, 'getElementsByTagName')('*').length <= {CLOSED_ROOT_SCAN_MAX}; }})()"
        );
        if scope.value(&small).await.ok() != Some(Value::Bool(true)) {
            return Vec::new();
        }
        let documents = self.documents(scope).await.unwrap_or_default();
        let frame = scope.in_process.as_ref().map(|frame| frame.id.as_str());
        Captured::within(&documents, frame)
    }

    /// The documents of the process of `scope`, captured once.
    async fn documents(&self, scope: &FrameScope) -> Option<Documents> {
        let session = scope.session.session_id().to_string();
        let mut captured = self.captured.lock().await;
        if let Some(documents) = captured.get(&session) {
            return Some(documents.clone());
        }
        let flat = json!({"computedStyles": []});
        let snapshot = scope.send("DOMSnapshot.captureSnapshot", flat).await;
        let documents = Arc::new(Captured::all(&snapshot.ok()?.result?));
        captured.insert(session, documents.clone());
        Some(documents)
    }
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

    /// The outline walks the closed shadow roots too (#42), those of the
    /// frames it walks included (#422: only the page's own were found).
    async fn outline(
        &self,
        frame: Option<&FrameScope>,
        expression: &str,
    ) -> Result<Value, CallToolError> {
        let scope = frame.unwrap_or(&self.page);
        let closed = self.closed_roots(scope).await;
        outlined(scope, &closed, expression).await
    }

    /// The `<iframe>`'s frame id (its key), from its node: an in-process
    /// frame has its document in the node, an out-of-process one a target
    /// of that id.
    async fn child(
        &self,
        parent: Option<&FrameScope>,
        owner: &str,
        scroll: bool,
    ) -> Result<(FrameScope, String), CallToolError> {
        let scope = parent.unwrap_or(&self.page);
        let expression = crate::util::js::frame_owner(owner, scroll, "");
        let params = json!({"expression": expression});
        let found = scope.evaluate_own(params, &LastWorld::default()).await;
        let found = found.map_err(failure)?;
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
                in_process: Some(InProcess {
                    id: frame_id.clone(),
                    document,
                }),
                ..scope.clone()
            };
            return Ok((frame, frame_id));
        }
        if let Some(frame) = self.target.watched_frame(&frame_id).await {
            return Ok((FrameScope::watched(frame), frame_id));
        }
        let attached = Attached::to(&frame_id, &self.page.session).await;
        let attached = attached.map_err(failure)?;
        Ok((FrameScope::attached(attached), frame_id))
    }

    async fn unread(&self, frame: &FrameScope) -> Option<String> {
        frame.leaving().await.map(|leaving| leaving.note())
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
    placed: Mutex<Option<Vec<Placement>>>,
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
            placed: Mutex::default(),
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
            let seen = self.scope.value(&crate::util::js::pointer_seen()).await;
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

    /// The session a command that acts at no point of the page goes to: the
    /// frame's for script, else that of `tab`.
    pub(crate) fn session_of<'a>(&'a self, tab: &'a Tab, method: &str) -> &'a Tab {
        match in_the_frame(method) {
            true => &self.scope.session,
            false => tab,
        }
    }

    /// [`CdpTarget::evaluate_own`] in the frame.
    pub(crate) async fn evaluate_own(
        &self,
        params: Value,
        last: &LastWorld,
    ) -> CdpResult<WsResponse> {
        self.scope.evaluate_own(params, last).await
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
    let frames = ChromeFrames::of(target, tab.clone());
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
    let frames = ChromeFrames::of(&target, tab.clone());
    let tab_frames = TabFrames {
        reader: &frames,
        tables,
        tab: tab.target_id(),
    };
    let entering = entered(&tab_frames, number);
    let call = format!("the look for frame f{number}");
    let route = target.reading(&call, entering).await?;
    Ok(target.in_frame(FrameRoute::new(route, &frames.page)))
}

/// Enters frame `number`, and once more when its page was replaced meanwhile:
/// the one that comes may be in another process, where the session the frame
/// was reached in does not go.
async fn entered(
    frames: &TabFrames<'_, ChromeFrames>,
    number: usize,
) -> Result<Route<FrameScope>, CallToolError> {
    // As text: the error type is not `Send` across the await below.
    let error = match frames.enter(number).await.map_err(|e| e.to_string()) {
        Ok(route) => return Ok(route),
        Err(error) => error,
    };
    if leaving::tells(&error) || error == unknown_frame(number).to_string() {
        return Err(CallToolError::from_message(error));
    }
    frames.enter(number).await
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::handler::cdp_domains::tests::{OWN_WORLD, received};
    use crate::handler::frames::FrameReader;

    /// ISSUE-64 (Chrome): the snippets read through the frames (outline,
    /// search, frame marks) are synchronous and are not awaited: Chrome
    /// runs no microtask while the page is paused in the debugger, so an
    /// awaited evaluation waited for the 10 s timeout.
    #[tokio::test]
    async fn frame_snippets_are_not_awaited() {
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
        let tab = browser.attach("T-tab-1").await.unwrap();
        let reader = ChromeFrames::of(&CdpTarget::tab(tab.clone()), tab);
        // When a snippet is read in the page
        let value = reader.evaluate(None, "SNIPPET").await.unwrap();
        // Then it was evaluated by value, without awaiting a promise
        assert_eq!(value["status"], "ok");
        let sent = mock.commands_named("Runtime.evaluate");
        let snippet = sent
            .iter()
            .find(|c| own_world::snippet_of(&c.params) == "SNIPPET")
            .unwrap();
        assert_eq!(snippet.params["returnByValue"], true);
        assert_ne!(snippet.params["awaitPromise"], true);
    }

    /// A node of a captured document: its parent's place, its name, and the
    /// mode of the shadow root it is in (or "").
    type Node = (i64, &'static str, &'static str);

    /// A captured document: its frame's id, the documents its frames show
    /// (the nodes from the second on hold them) and its nodes.
    type Document<'a> = (&'a str, &'a [usize], &'a [Node]);

    /// A `DOMSnapshot.captureSnapshot` reply of `documents`, whose nodes have
    /// the backend ids from 100, 200... on.
    fn captured(documents: &[Document<'_>]) -> Value {
        let mut strings: Vec<String> = vec!["closed".into(), "open".into()];
        let mut said = Vec::new();
        for (number, (frame, holds, nodes)) in documents.iter().enumerate() {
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
            let first = 100 * (number + 1);
            let ids: Vec<usize> = (first..first + nodes.len()).collect();
            let owners: Vec<usize> = (1..=holds.len()).collect();
            said.push(json!({"frameId": strings.len(), "nodes": {
                "parentIndex": parents, "nodeName": names, "backendNodeId": ids,
                "contentDocumentIndex": {"index": owners, "value": holds},
                "shadowRootType": {"index": marked, "value": modes}}}));
            strings.push((*frame).to_string());
        }
        json!({"documents": said, "strings": strings})
    }

    /// The reader of a page Chrome captures as `page`, and its mock: a node
    /// resolves to a handle named after its id and the context asked for (the
    /// page's scripts run in 7, the server's in [`OWN_WORLD`]); one of the
    /// `foreign` nodes to `null`.
    async fn reading(
        page: Value,
        foreign: &'static [u64],
    ) -> (
        ChromeFrames,
        &'static cdp_browser_lite::test_support::mock_devtools::MockDevTools,
    ) {
        let mock = crate::handler::cdp_domains::tests::spawn_recording_mock().await;
        mock.respond_with("Runtime.evaluate", |params| {
            let object = match params["expression"] == "document" {
                true => json!({"type": "object", "objectId": "1.7.1"}),
                false => json!({"type": "boolean", "value": true}),
            };
            json!({"result": {"result": object}})
        });
        mock.respond_with("DOMSnapshot.captureSnapshot", move |_| page.clone());
        mock.respond_with("DOM.resolveNode", |params| {
            let node = params["backendNodeId"].as_u64().unwrap();
            if foreign.contains(&node) {
                return json!({"object": {"type": "object", "subtype": "null", "value": null}});
            }
            json!({"object": {"objectId": format!("N{node} in {}", params["executionContextId"])}})
        });
        mock.respond_with("Runtime.callFunctionOn", |params| {
            let small = params["functionDeclaration"]
                .to_string()
                .contains("length <=");
            let outline = json!({"type": "object", "value": {"status": "ok", "text": "- x"}});
            let small = small.then(|| json!({"type": "boolean", "value": true}));
            json!({"result": {"result": small.unwrap_or(outline)}})
        });
        let address = format!("127.0.0.1:{}", mock.http_port);
        let browser =
            cdp_browser_lite::BrowserClient::connect(&address, std::time::Duration::from_secs(2))
                .await
                .unwrap();
        let tab = browser.attach("T-tab-1").await.unwrap();
        let reader = ChromeFrames::of(&CdpTarget::tab(tab.clone()), tab);
        (reader, mock)
    }

    /// The call that ran the last outline, with the closed roots handed to it
    /// (the page's scripts are asked before it, see `outlined`).
    fn handed(
        mock: &cdp_browser_lite::test_support::mock_devtools::MockDevTools,
    ) -> (Value, Vec<String>) {
        let call = mock.commands_named("Runtime.callFunctionOn");
        let call = call.last().unwrap().params.clone();
        let arguments = call["arguments"].as_array().unwrap().iter();
        let handles = arguments.map(|a| a["objectId"].as_str().unwrap().to_string());
        let handles = handles.collect();
        (call, handles)
    }

    /// ISSUE-42: the page's outline gets the closed shadow roots Chrome
    /// captures, by a node of each handed to it as arguments, never left in
    /// the page; the handles are released. The document is captured flat:
    /// described, it nested deeper than the client parses on a page 60
    /// levels deep, and each outline waited 10 s.
    #[tokio::test]
    async fn closed_shadow_roots_reach_the_outline() {
        // Given a page with a closed root under x-w, holding a paragraph
        // and a host of a closed root, and an open root with another
        let nodes = [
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
        ];
        let (reader, mock) = reading(captured(&[("PAGE", &[], &nodes)]), &[]).await;
        // When it is outlined
        let value = reader.outline(None, "OUTLINE_EXPRESSION").await.unwrap();
        // Then the outline ran with a node of each closed root: the first
        // of x-w's, and of what may be a host in it
        assert_eq!(value["status"], "ok");
        let (call, roots) = handed(mock);
        assert_eq!(roots, ["N104 in 77", "N108 in 77"]);
        assert_eq!(call["objectId"], "N104 in 77");
        // ISSUE-64: not awaited, so a page paused in the debugger answers
        assert!(call.get("awaitPromise").is_none(), "{call}");
        let declaration = own_world::snippet_of(&call);
        for part in [
            "const __bcm_closed_roots__ = new Map(",
            "native(node, 'getRootNode')()",
            "shadow.mode === 'closed'",
            "OUTLINE_EXPRESSION",
        ] {
            assert!(declaration.contains(part), "{part}: {declaration}");
        }
        // #460: under a name the debugger passes over, on a line of its own
        let name = format!("\n//# sourceURL={}\n", own_world::URL);
        let sent = call["functionDeclaration"].as_str().unwrap();
        assert!(sent.ends_with(&name), "{sent}");
        assert_eq!(call["silent"], false);
        // #443: in the server's world; what only the page's scripts know was
        // asked in theirs, where the handles are others. #460: what they throw
        // to it pauses nothing
        let asked = &mock.commands_named("Runtime.callFunctionOn")[0].params;
        let declaration = asked["functionDeclaration"].as_str().unwrap();
        assert!(declaration.contains(&outline::given()), "{declaration}");
        assert_eq!(asked["objectId"], "N104 in 7");
        assert_eq!(asked["silent"], true);
        let released = received(mock, "Runtime.releaseObjectGroup", 2).await;
        assert_eq!(released.len(), 2);
        assert!(mock.commands_named("DOM.describeNode").is_empty());
    }

    /// #422: the closed shadow roots of the page's iframes reach its outline
    /// too, resolved in its own context (a handle of another one is refused
    /// as an argument), and those of a frame of another origin in the page's
    /// process the outline of that frame, not the page's. The process is
    /// captured once.
    #[tokio::test]
    async fn closed_shadow_roots_of_frames_reach_the_outline_that_walks_them() {
        // Given a page holding an iframe and a frame of another origin,
        // which holds one of its own, each with a closed root
        let nodes = [(-1, "#document", ""), (0, "DIV", ""), (1, "B", "closed")];
        let documents: [Document<'_>; 4] = [
            ("PAGE", &[1, 2], &nodes),
            ("SAME", &[], &nodes),
            ("OTHER", &[3], &nodes),
            ("INNER", &[], &nodes),
        ];
        let (reader, mock) = reading(captured(&documents), &[302, 402]).await;
        // When the page is outlined, then the frame of another origin
        reader.outline(None, "PAGE_OUTLINE").await.unwrap();
        let (page, in_page) = handed(mock);
        let other = FrameScope {
            in_process: Some(InProcess {
                id: "OTHER".into(),
                document: "1.8.3".into(),
            }),
            ..reader.page.clone()
        };
        mock.respond_with("DOM.resolveNode", |params| {
            json!({"object": {"objectId": format!("N{} in {}", params["backendNodeId"], params["executionContextId"])}})
        });
        reader.outline(Some(&other), "FRAME_OUTLINE").await.unwrap();
        let (frame, in_frame) = handed(mock);
        let worlds = mock.commands_named("Page.createIsolatedWorld");
        let frames: Vec<_> = worlds.iter().map(|w| &w.params["frameId"]).collect();
        assert_eq!(frames.last(), Some(&&json!("OTHER")));
        // Then each got the roots of the documents it walks
        assert!(
            page["functionDeclaration"]
                .to_string()
                .contains("PAGE_OUTLINE")
        );
        assert_eq!(in_page, ["N102 in 77", "N202 in 77"]);
        assert!(
            frame["functionDeclaration"]
                .to_string()
                .contains("FRAME_OUTLINE")
        );
        assert_eq!(in_frame, ["N302 in 77", "N402 in 77"]);
        // And Chrome captured them once
        assert_eq!(mock.commands_named("DOMSnapshot.captureSnapshot").len(), 1);
    }

    /// A reader whose page's scripts say `given` of its elements, and whose
    /// outline finds them `moved` the first times, in a document that only the
    /// first finds new.
    async fn told(
        given: Value,
        moved: usize,
    ) -> (
        ChromeFrames,
        &'static cdp_browser_lite::test_support::mock_devtools::MockDevTools,
    ) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let (reader, mock) = reading(captured(&[("PAGE", &[], &[])]), &[]).await;
        let outlined = AtomicUsize::new(0);
        mock.respond_with("Runtime.evaluate", move |params| {
            let value = if params["expression"] == outline::given() {
                assert!(params.get("contextId").is_none());
                given.clone()
            } else if params["expression"].as_str().unwrap().contains("OUTLINE") {
                assert_eq!(params["contextId"], OWN_WORLD);
                let run = outlined.fetch_add(1, Ordering::SeqCst);
                json!({"status": "ok", "moved": run < moved, "same": run > 0})
            } else {
                json!(true)
            };
            json!({"result": {"result": {"type": "object", "value": value}}})
        });
        (reader, mock)
    }

    /// The outlines the mock ran, without what they were told.
    fn outlines(mock: &cdp_browser_lite::test_support::mock_devtools::MockDevTools) -> Vec<String> {
        let ran = mock.commands_named("Runtime.evaluate").into_iter();
        let ran = ran.map(|ran| own_world::snippet_of(&ran.params).to_string());
        ran.filter(|ran| ran.contains("OUTLINE")).collect()
    }

    /// #443, #310: a handler set as a property is seen by the page's scripts
    /// alone, so they are asked which elements have one, and the outline is told
    /// their places. When the page changed in between it is asked again, a few
    /// times at most: an outline without them is better than none.
    #[tokio::test]
    async fn an_outline_is_told_what_the_pages_scripts_know() {
        let given = json!([[3, [1, {"click": true}]]]);
        for (moved, runs) in [(0, 1), (1, 2), (usize::MAX, 3)] {
            // Given a page whose second element has a handler, and changes
            let (reader, mock) = told(given.clone(), moved).await;
            // When it is outlined
            let outcome = reader.outline(None, "OUTLINE").await.unwrap();
            // Then the outline was told, once its elements were those, and is
            // still of a document none had seen (`report_changes`)
            assert_eq!(outcome["status"], "ok");
            assert_eq!(outcome["same"], false);
            let ran = outlines(mock);
            assert_eq!(ran.len(), runs, "{moved}");
            assert_eq!(ran[0], outline::with_given("OUTLINE", &given));
        }
        // And one of a page whose scripts give nothing is told nothing
        let (reader, mock) = told(json!([[3]]), 0).await;
        reader.outline(None, "OUTLINE").await.unwrap();
        assert_eq!(outlines(mock), ["OUTLINE"]);
    }

    /// #443: `report_changes` is told it too, without the capture of the page
    /// that finds its closed shadow roots; so is a frame of another origin in
    /// the page's process, whose scripts are reached by its document.
    #[tokio::test]
    async fn every_outline_is_told_what_the_pages_scripts_know() {
        let given = json!([[3, [1, {"click": true}]]]);
        let (reader, mock) = told(given.clone(), 0).await;
        page_outline(&reader.target, "OUTLINE").await.unwrap();
        assert_eq!(outlines(mock), [outline::with_given("OUTLINE", &given)]);
        assert!(
            mock.commands_named("DOMSnapshot.captureSnapshot")
                .is_empty()
        );
        // Given the frame, whose document is `DOC`
        mock.respond_with("Runtime.callFunctionOn", move |params| {
            assert_eq!(
                (&params["objectId"], &params["silent"]),
                (&json!("DOC"), &json!(true))
            );
            json!({"result": {"result": {"type": "object", "value": given}}})
        });
        let frame = FrameScope {
            in_process: Some(InProcess {
                id: "OTHER".into(),
                document: "DOC".into(),
            }),
            ..reader.page.clone()
        };
        mock.clear_commands();
        reader.outline(Some(&frame), "OUTLINE").await.unwrap();
        assert!(outlines(mock)[0].contains("const __bcm_given__ = [[3,[1,{"));
        let worlds = mock.commands_named("Page.createIsolatedWorld");
        assert!(worlds.iter().all(|w| w.params["frameId"] == "OTHER"));
    }

    /// #443: Chrome hands over a node among the scripts of its page when the
    /// server's world is not known: an outline there would give refs that no
    /// other snippet finds. The page's own scripts are handed theirs, and their
    /// shadow roots without a `Map`, which may be the page's.
    #[tokio::test]
    async fn no_node_is_handed_over_in_another_world() {
        let (reader, mock) = reading(captured(&[("PAGE", &[], &[])]), &[]).await;
        let asked = async |world: World| {
            mock.clear_commands();
            handles_on((&reader.page, world), &[5], "group").await;
            mock.commands_named("DOM.resolveNode")
        };
        let own = asked(World::Own).await;
        assert_eq!(own[0].params["executionContextId"], OWN_WORLD);
        mock.respond_with("Page.createIsolatedWorld", |_| json!({}));
        assert!(asked(World::Own).await.is_empty());
        let page = asked(World::Page).await;
        assert_ne!(page[0].params["executionContextId"], OWN_WORLD);
        assert!(!World::Page.closed_roots().contains("Map"));
    }

    /// #242: every closed shadow root of a page within the element scan
    /// (20 000 elements) reaches the outline: a cap of 200 left out the
    /// elements of the 201st and later, saying nothing. A document over it,
    /// an iframe's too, gives none (#422).
    #[tokio::test]
    async fn every_closed_shadow_root_reaches_the_outline() {
        // Given a page with 250 closed roots
        let mut nodes: Vec<Node> = vec![(-1, "#document", "")];
        for host in 0..250 {
            nodes.extend([(0, "SPAN", ""), (host * 2 + 1, "B", "closed")]);
        }
        let page = captured(&[("PAGE", &[], &nodes)]);
        // When the page is outlined
        let (reader, mock) = reading(page.clone(), &[]).await;
        reader.outline(None, "OUTLINE").await.unwrap();
        // Then all 250 are handed to it
        let (_, roots) = handed(mock);
        assert_eq!(roots.len(), 250);
        assert_eq!(roots[249], "N600 in 77");
        // And none of a document with too many elements
        let strings = &page["strings"];
        let mut large = page["documents"][0]["nodes"].clone();
        large["nodeType"] = json!(vec![1; CLOSED_ROOT_SCAN_MAX]);
        assert_eq!(in_closed_roots(&large, strings).len(), 250);
        large["nodeType"] = json!(vec![1; CLOSED_ROOT_SCAN_MAX + 1]);
        assert!(in_closed_roots(&large, strings).is_empty());
    }

    /// The world of the server's snippets in the frame of
    /// [`page_with_a_frame`].
    pub(crate) const FRAME_WORLD: u64 = 88;

    /// A Chrome page whose iframe `e2` (at (100, 200)) shows the in-process
    /// frame `FRAME1`, whose document object is `DOC`; a snippet in the frame
    /// answers 2.
    pub(crate) async fn page_with_a_frame()
    -> &'static cdp_browser_lite::test_support::mock_devtools::MockDevTools {
        let mock = crate::handler::cdp_domains::tests::spawn_recording_mock().await;
        mock.respond_with("Page.createIsolatedWorld", |params| {
            let id = match params["frameId"] == "FRAME1" {
                true => FRAME_WORLD,
                false => OWN_WORLD,
            };
            json!({ "executionContextId": id })
        });
        mock.respond_with("Runtime.evaluate", |params| {
            let value = if params["contextId"] == FRAME_WORLD {
                json!({"type": "number", "value": 2})
            } else if params.get("returnByValue").is_none() {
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
        mock
    }

    /// A Chrome page whose iframe `e2` (at (100, 200)) shows `FRAME1`, out
    /// of process (no content document in its node), whose page sees the
    /// mouse from the second probe on (`seen` counts the probes' checks).
    pub(crate) async fn page_with_an_out_of_process_frame(
        seen: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) -> &'static cdp_browser_lite::test_support::mock_devtools::MockDevTools {
        let mock = crate::handler::cdp_domains::tests::spawn_recording_mock().await;

        mock.respond_with("Runtime.evaluate", move |params| {
            let expression = own_world::snippet_of(params);
            let value = if params.get("returnByValue").is_none() {
                json!({"type": "object", "objectId": "IFRAME"})
            } else if expression == crate::util::js::pointer_seen() {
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
    pub(crate) async fn with_frame_one(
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

    /// [`with_frame_one`], the frame in a process of its own and watched in a session
    /// of its own, with that session's id.
    pub(crate) async fn with_a_watched_frame(
        mock: &'static cdp_browser_lite::test_support::mock_devtools::MockDevTools,
    ) -> (crate::handler::McpHandler, String) {
        mock.respond_with("Runtime.getIsolateId", |_| {
            let asked = mock.commands_named("Runtime.getIsolateId");
            json!({"id": asked.last().unwrap().session_id})
        });
        let handler = with_frame_one(mock).await;
        let session = handler.session(None).await.unwrap();
        let page = session.target(None).await.unwrap();
        let frame = Attached::to("FRAME1", page.page_tab().unwrap()).await;
        let frame = frame.unwrap().session().clone();
        let id = frame.session_id().to_string();
        let state = session.debugger_state(None).unwrap();
        state.lock().await.register_frame("FRAME1", frame);
        (handler, id)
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

    /// #442: a call that acts in a frame of another origin on its way to a page
    /// is refused naming that one, and the frame is asked nothing; the page
    /// around it answers.
    #[tokio::test]
    async fn a_frame_on_its_way_refuses_what_acts_in_it() {
        // Given the out-of-process frame f1, whose server does not answer
        let mock = page_with_an_out_of_process_frame(Default::default()).await;
        let handler = with_frame_one(mock).await;
        let session = handler.session(None).await.unwrap();
        let page = session.target(None).await.unwrap();
        let state = session.debugger_state(None).unwrap();
        let tab = page.page_tab().unwrap().clone();
        let frame = state.lock().await.register_frame("FRAME1", tab);
        frame.page.lock().await.leaves = Some(Leaving::silent("http://pay.test/"));
        mock.clear_commands();
        // When a call enters it
        let entered = crate::handler::resolve_target_at(&handler, None, None, Some("f1e5"));
        let error = entered.await.unwrap_err().to_string();
        // Then it is refused, and only the page was asked, for its iframe
        assert!(error.contains("on its way to http://pay.test/"), "{error}");
        let asked = mock.commands_named("Runtime.evaluate");
        assert_eq!(asked.len(), 1, "{asked:?}");
        let page = page.page_tab().unwrap().session_id().to_string();
        assert_eq!(asked[0].session_id, Some(page));
    }

    /// #443: a frame the server watches is asked in the session that does,
    /// which lasts: the world of a session of the call went with it on Chrome
    /// 120, and the refs its snapshot gave. One it does not watch is attached.
    #[tokio::test]
    async fn a_watched_frame_is_asked_in_the_session_that_watches_it() {
        for watched in [true, false] {
            // Given the out-of-process frame f1, watched or not
            let mock = page_with_an_out_of_process_frame(Default::default()).await;
            let handler = with_frame_one(mock).await;
            let session = handler.session(None).await.unwrap();
            let page = session.target(None).await.unwrap();
            let tab = page.page_tab().unwrap();
            let lasting = Attached::to("FRAME1", tab).await.unwrap();
            if watched {
                let state = session.debugger_state(None).unwrap();
                let frame = lasting.session().clone();
                state.lock().await.register_frame("FRAME1", frame);
            }
            mock.clear_commands();
            // When a call acts in it
            let entered = crate::handler::resolve_target_at(&handler, None, None, Some("f1e5"));
            let target = entered.await.unwrap();
            crate::handler::snippet_value(&target, "1 + 1")
                .await
                .unwrap();
            // Then its snippets ran in that session, or in one of the call's
            let asked = mock.commands_named("Page.createIsolatedWorld");
            let asked = asked.last().unwrap();
            assert_eq!(asked.params["frameId"], "FRAME1");
            let lasting = lasting.session().session_id();
            assert_eq!(asked.session_id.as_deref() == Some(lasting), watched);
            let attached = mock.commands_named("Target.attachToTarget");
            assert_eq!(attached.is_empty(), watched);
        }
    }

    /// A pause holds the page or the frame of another origin it is in, and the
    /// other answers unless Chrome has both in one process: only a call that acts
    /// in what is held is refused.
    #[tokio::test]
    async fn a_pause_is_of_the_page_or_of_its_frame() {
        // Given the page and its out-of-process frame f1, which it watches
        let mock = page_with_an_out_of_process_frame(Default::default()).await;
        let one_process = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let together = one_process.clone();
        mock.respond_with("Runtime.getIsolateId", move |_| {
            let asked = mock.commands_named("Runtime.getIsolateId");
            let session = asked.last().unwrap().session_id.clone();
            let one = together.load(std::sync::atomic::Ordering::SeqCst);
            json!({"id": session.filter(|_| !one).unwrap_or("a5".into())})
        });
        let handler = with_frame_one(mock).await;
        let session = handler.session(None).await.unwrap();
        let page = session.target(None).await.unwrap();
        let frame = Attached::to("FRAME1", page.page_tab().unwrap()).await;
        let frame = frame.unwrap().session().clone();
        let state = session.debugger_state(None).unwrap();
        let paused_frame = Some(frame.session_id().to_string());
        state.lock().await.register_frame("FRAME1", frame);
        let entered = crate::handler::resolve_target_at(&handler, None, None, Some("f1e5"));
        let frame = entered.await.unwrap();
        assert!(page.paused_here().await.is_none());
        let (of_the_page, of_the_frame) = (vec![None], vec![paused_frame.clone()]);
        for (paused, one) in [
            (of_the_page.clone(), false),
            (of_the_frame.clone(), false),
            (of_the_page, true),
            (of_the_frame, true),
            // Each by itself (#463)
            (vec![None, paused_frame.clone()], false),
            (vec![paused_frame.clone(), None], false),
        ] {
            // When one of them is paused, or one after the other
            one_process.store(one, std::sync::atomic::Ordering::SeqCst);
            for thread in &paused {
                let mut state = state.lock().await;
                state.set_aside(thread.as_deref());
                state.paused_call_frame_id = Some("c1".into());
                state.paused_frame.clone_from(thread);
            }
            // Then that one is held, and the other with it in one process
            let held = [&page, &frame].map(CdpTarget::paused_here);
            let [page, frame] = held;
            assert_eq!(
                (page.await.is_some(), frame.await.is_some()),
                (
                    one || paused.contains(&None),
                    one || paused.contains(&paused_frame)
                )
            );
            for thread in &paused {
                state.lock().await.end_pause(thread.as_deref());
            }
        }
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
        // Then its script ran in the server's world of the frame, marked as f1
        assert_eq!(value, json!(2));
        let evaluated = mock.commands_named("Runtime.evaluate");
        let in_frame = evaluated
            .iter()
            .filter(|c| c.params["contextId"] == FRAME_WORLD);
        let script: Vec<&str> = in_frame
            .filter_map(|c| c.params["expression"].as_str())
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
        let script = command.params["expression"].as_str().unwrap_or_default();
        let in_frame = command.params["contextId"] == FRAME_WORLD;
        match script.contains("const focusBlocked") {
            true if in_frame => Some("frame"),
            true if script.contains("\"e2\"") => Some("owner"),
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
        let calls = std::sync::atomic::AtomicUsize::new(0);
        mock.respond_with("Runtime.evaluate", move |params| {
            let script = params["expression"].as_str().unwrap_or_default();
            let focusing = script.contains("const focusBlocked");
            let in_frame = params["contextId"] == FRAME_WORLD;
            if !in_frame && params.get("returnByValue").is_none() {
                let iframe = json!({"type": "object", "objectId": "IFRAME"});
                return json!({"result": {"result": iframe}});
            }
            let value = if in_frame && focusing {
                match calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
                    0 => first.clone(),
                    _ => then.clone(),
                }
            } else if in_frame && script.contains("status: 'done'") {
                json!({"status": "done", "matches": true, "empty": false, "rejected": false, "append": false})
            } else if in_frame {
                json!(1)
            } else if focusing {
                json!({"status": "focused"})
            } else {
                json!({"status": "ok", "x": 100, "y": 200, "across": [1, 0], "down": [0, 1]})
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
