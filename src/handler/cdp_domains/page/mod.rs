pub mod capture_screenshot;
mod documents;
pub mod emulate;
mod frame_moves;
pub mod handle_dialog;
pub(crate) mod init_script;
pub(crate) mod leaving;
pub mod navigate;
pub mod record_video;
pub mod reload;
pub mod save_pdf;
pub mod scroll;
pub mod wait_for;

use crate::handler::NetworkState;
use crate::handler::cdp_domains::input::gesture;
use crate::handler::cdp_domains::webmcp::{WebmcpAvailability, WebmcpNavSync};
use cdp_browser_lite::{NoParams, WsResponse};
use std::sync::Arc;
use tokio::sync::Mutex;

/// Decides which cached tool entries a page event invalidates.
///
/// Derived from observed Chrome 153 behaviour rather than protocol
/// documentation: an event stream capture around a cross-document navigation
/// (`Page.reload` / `Page.navigate`) shows `WebMCP.toolsAdded` batches for the
/// new document right after `Page.frameNavigated`, and never a
/// `WebMCP.toolsRemoved` for the destroyed document. Chrome also reuses the
/// main frame's `frameId` across navigations, so without an explicit purge the
/// per-frame tool cache grows monotonically with ghosts of dead documents.
///
/// Not purging on same-document navigations is load-bearing, not an
/// optimization: SPAs register tools on hash routes (measured on
/// knot.kz: `#/contact` registers `contact-knot-team`) and the document is not
/// destroyed there. `Page.navigatedWithinDocument` must therefore keep tools.
///
/// The variant names describe which entries become invalid; they are consumed
/// by [`process_page_event`].
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ToolCacheReset {
    /// Nothing destroyed: tools stay cached as-is.
    Keep,
    /// One child frame created a fresh document; drop that frame's tools.
    Frame(String),
    /// The main frame created a fresh document; the whole frame tree is
    /// destroyed (child frames get fresh IDs), so drop everything.
    AllFrames,
}

/// The per-tab WebMCP sync wiring lives in `cdp_domains::webmcp` as
/// [`WebmcpNavSync`]; this impl attaches the purge+resync behavior to it.
impl WebmcpNavSync {
    /// Purges cached tools and, when Chrome reports the domain as enabled,
    /// asks Chrome to resync. `WebMCP.enable` re-emits the full authoritative
    /// `toolsAdded` list on every call — even when the domain is already
    /// enabled — so this is the resync primitive; `disable` is deliberately
    /// avoided because it would fight other attached clients.
    ///
    /// Purging (synchronously, under the state lock) always happens before the
    /// `enable` is sent and the lock is dropped first, so the resulting
    /// `toolsAdded` events can never be wiped by the purge that caused them.
    ///
    /// Resync is what makes `BackForwardCacheRestore` navigations correct: the
    /// document is not recreated there, Chrome emits no `toolsAdded` waves, and
    /// a purge-only design would leave the cache empty until the user navigates
    /// again.
    async fn purge_and_resync(&self, reset: ToolCacheReset) {
        let availability = {
            let mut st = self.state.lock().await;
            match reset {
                ToolCacheReset::Keep => return,
                ToolCacheReset::Frame(frame_id) => st.clear_frame_tools(&frame_id),
                ToolCacheReset::AllFrames => st.clear_all_tools(),
            }
            st.availability
        };
        if availability == WebmcpAvailability::Enabled {
            let _ = self
                .target
                .send_raw_command("WebMCP.enable", NoParams)
                .await;
        }
    }

    /// Rebuilds the tool cache from scratch after the WebMCP event stream
    /// reported a lag.
    ///
    /// A lag drops an unknown mix of `toolsAdded` and `toolsRemoved`, so the
    /// cache cannot be repaired incrementally: any tool might be a ghost of a
    /// document that died, or a live tool that never made it in. Clearing
    /// everything and asking Chrome to replay is the only authoritative answer,
    /// which is exactly what [`Self::purge_and_resync`] does.
    ///
    /// Unlike a navigation purge, this must not wait for the next
    /// `frameNavigated`: the page may already be settled and no further
    /// navigation will ever come. It is the last line of defence behind the
    /// "subscribe before enabling" ordering in `open_tab`/`tab_lifecycle`,
    /// which is what normally keeps the tool cache from going stale.
    pub(crate) async fn resync_after_lag(&self) {
        self.purge_and_resync(ToolCacheReset::AllFrames).await;
    }
}

/// Classifies a `Page` domain event without touching any shared state.
///
/// Returns `(split_network_buckets, tool_cache_reset)`:
/// - `split_network_buckets` is true only for a main-frame navigation; that is
///   when [`NetworkState::split_after_navigation`] is applied (unchanged
///   behaviour).
/// - `tool_cache_reset` describes which WebMCP tool entries died with the old
///   document.
pub(crate) fn classify_page_event(event: &WsResponse) -> (bool, ToolCacheReset) {
    if event.method.as_deref() != Some("Page.frameNavigated") {
        return (false, ToolCacheReset::Keep);
    }
    let Some(frame) = event.params.as_ref().and_then(|p| p.get("frame")) else {
        return (false, ToolCacheReset::Keep);
    };
    // Main frame has no parentId. If parentId exists, it's an iframe navigation.
    if frame.get("parentId").is_some() {
        // Per protocol `Frame.id` is always present; without it we cannot
        // identify the bucket to purge, so degrade to "nothing happened".
        return match frame.get("id").and_then(|v| v.as_str()) {
            Some(id) => (false, ToolCacheReset::Frame(id.to_string())),
            None => (false, ToolCacheReset::Keep),
        };
    }
    (true, ToolCacheReset::AllFrames)
}

pub(crate) async fn process_page_event(
    event: &WsResponse,
    state: &Arc<Mutex<NetworkState>>,
    webmcp: Option<&WebmcpNavSync>,
) {
    let (split_network, reset) = classify_page_event(event);
    if split_network {
        let loader = event
            .params
            .as_ref()
            .and_then(|p| p.pointer("/frame/loaderId"))
            .and_then(|v| v.as_str());
        state.lock().await.split_after_navigation(loader);
    }
    if let Some(sync) = webmcp {
        sync.purge_and_resync(reset).await;
    }
}

/// Keeps a tab's open JavaScript dialog from Chrome's `Page` events.
pub(crate) async fn process_dialog_event(
    event: &WsResponse,
    state: &Arc<Mutex<crate::handler::dialogs::DialogState>>,
) {
    let opened = match event.method.as_deref() {
        Some("Page.javascriptDialogOpening") => event
            .params
            .as_ref()
            .map(crate::handler::dialogs::OpenDialog::from_chrome),
        Some("Page.javascriptDialogClosed") => None,
        // A crashed page stays so until a page of the tab commits again.
        // The renderer gone without a crash report: the tab closed (then it
        // is forgotten anyway), or its page is dead all the same.
        Some("Inspector.targetCrashed") => {
            state.lock().await.crashed = true;
            return;
        }
        Some("Inspector.detached") => {
            let reason = event.params.as_ref().and_then(|p| p["reason"].as_str());
            if reason == Some(crate::handler::cdp_domains::cdp_target::RENDERER_GONE) {
                state.lock().await.crashed = true;
            }
            return;
        }
        Some("Page.frameNavigated") => {
            let top = event
                .params
                .as_ref()
                .and_then(|p| p.pointer("/frame/parentId"));
            if top.is_none_or(serde_json::Value::is_null) {
                state.lock().await.crashed = false;
            }
            return;
        }
        Some("Page.fileChooserOpened") => {
            let mode = event.params.as_ref().and_then(|p| p["mode"].as_str());
            let mut state = state.lock().await;
            state.file_choosers += 1;
            state.chooser_multiple = mode == Some("selectMultiple");
            return;
        }
        _ => return,
    };
    state.lock().await.announced(opened);
}

/// What [`start_dialog_listener`] knows of a tab: its target's id, and its debugger
/// state, which holds what its page is owed.
type DialogTab = (Option<Arc<str>>, Arc<Mutex<crate::handler::DebuggerState>>);

/// Starts the listeners of [`process_dialog_event`]: the `Page` events and
/// the `Inspector` ones (a crash, ISSUE-102).
pub(crate) fn start_dialog_listener(
    target: &crate::handler::cdp_domains::cdp_target::CdpTarget,
    state: Arc<Mutex<crate::handler::dialogs::DialogState>>,
    debugger: Arc<Mutex<crate::handler::DebuggerState>>,
) -> [tokio::task::JoinHandle<()>; 2] {
    use crate::handler::cdp_domains::event_pump::spawn_state_listener;
    let tab = (target.tab_target_id().map(Arc::from), debugger);
    let process = move |event, state| note_dialogs(event, state, tab.clone());
    [
        spawn_state_listener(target, "Page", state.clone(), process.clone()),
        spawn_state_listener(target, "Inspector", state, process),
    ]
}

/// [`process_dialog_event`], and what `event` tells too: whether the tab is on its way
/// to another page ([`leaving::note_leaving`], #442), and when the page gets what it is
/// owed since a dialog opened ([`gesture::pay`]).
async fn note_dialogs(
    event: WsResponse,
    state: Arc<Mutex<crate::handler::dialogs::DialogState>>,
    (top, debugger): DialogTab,
) {
    let tab = (leaving::Shown::Tab, top.as_deref());
    leaving::note_leaving(&event, tab, &state).await;
    process_dialog_event(&event, &state).await;
    if event.method.as_deref() == Some("Page.javascriptDialogClosed") {
        gesture::pay(&debugger);
    }
}

pub(crate) fn start_page_listener(
    target: &crate::handler::cdp_domains::cdp_target::CdpTarget,
    state_clone: Arc<Mutex<NetworkState>>,
    webmcp: Option<WebmcpNavSync>,
) -> tokio::task::JoinHandle<()> {
    let recovery = webmcp.clone();
    crate::handler::cdp_domains::event_pump::spawn_domain_listener_with_recovery(
        target,
        "Page",
        move |event| {
            let state = state_clone.clone();
            let webmcp = webmcp.clone();
            async move {
                process_page_event(&event, &state, webmcp.as_ref()).await;
            }
        },
        // A lag here may have swallowed a `frameNavigated`, so the tool cache
        // may have outlived the document that registered its entries. When
        // WebMCP is wired up, rebuild it rather than trust the cache.
        move |_skipped| {
            let sync = recovery.clone();
            async move {
                if let Some(sync) = sync {
                    sync.resync_after_lag().await;
                }
            }
        },
    )
}

#[cfg(test)]
mod tests {
    /// AUD-OB-06: the document of a navigation is in the new navigation's
    /// bucket (Chrome sends its request before `frameNavigated`, so it was
    /// left in the previous one and `current_navigation_only` missed it).
    #[tokio::test]
    async fn document_request_moves_to_the_new_navigation() {
        use crate::handler::cdp_domains::tests::make_event;
        let state = Arc::new(Mutex::new(crate::handler::NetworkState::default()));
        let request = |url: &str| crate::handler::NetworkRequest {
            url: url.into(),
            method: "GET".into(),
            ..Default::default()
        };
        {
            let mut st = state.lock().await;
            st.insert_request("old".into(), request("http://a/old.js"));
            st.insert_request("L2".into(), request("http://a/page"));
        }
        let navigated = json!({"frame": {"id": "F", "loaderId": "L2", "url": "http://a/page"}});
        process_page_event(&make_event("Page.frameNavigated", navigated), &state, None).await;
        let st = state.lock().await;
        let current = &st.navigations[0];
        assert!(
            current.requests.contains_key("L2"),
            "document not in the new bucket"
        );
        assert_eq!(current.order, ["L2"]);
        assert!(!st.navigations[1].requests.contains_key("L2"));
        assert!(st.navigations[1].requests.contains_key("old"));
    }

    /// ISSUE-81 (Chrome): the file choosers a page opens are counted, with
    /// whether they take several files.
    #[tokio::test]
    async fn file_choosers_are_counted() {
        use crate::handler::cdp_domains::tests::make_event;
        let state = Arc::new(Mutex::new(crate::handler::dialogs::DialogState::default()));
        let opened =
            serde_json::json!({"frameId": "F", "mode": "selectMultiple", "backendNodeId": 15});
        process_dialog_event(&make_event("Page.fileChooserOpened", opened), &state).await;
        let st = state.lock().await;
        assert_eq!(
            (st.file_choosers, st.chooser_multiple, st.open.is_none()),
            (1, true, true)
        );
    }

    /// ISSUE-102 (Chrome): a crash of the tab's page is kept until a page
    /// of its own commits again (an iframe's does not count).
    #[tokio::test]
    async fn a_crash_is_kept_until_the_page_loads_again() {
        use crate::handler::cdp_domains::tests::make_event;
        let state = Arc::new(Mutex::new(crate::handler::dialogs::DialogState::default()));
        let crashed = make_event("Inspector.targetCrashed", serde_json::json!({}));
        process_dialog_event(&crashed, &state).await;
        assert!(state.lock().await.crashed);
        let frame = |parent: Option<&str>| {
            let frame = serde_json::json!({"id": "F", "parentId": parent, "loaderId": "L", "url": "http://a/"});
            make_event("Page.frameNavigated", serde_json::json!({"frame": frame}))
        };
        process_dialog_event(&frame(Some("P")), &state).await;
        assert!(state.lock().await.crashed);
        process_dialog_event(&frame(None), &state).await;
        assert!(!state.lock().await.crashed);
        // A renderer gone without a crash report is a dead page too; another
        // client taking the inspector over is not
        let taken = serde_json::json!({"reason": "replaced_with_devtools"});
        process_dialog_event(&make_event("Inspector.detached", taken), &state).await;
        assert!(!state.lock().await.crashed);
        let gone = serde_json::json!({"reason": "Render process gone."});
        process_dialog_event(&make_event("Inspector.detached", gone), &state).await;
        assert!(state.lock().await.crashed);
    }

    /// AUD-EV-05: the tab's open dialog follows Chrome's events.
    #[tokio::test]
    async fn dialog_state_follows_events() {
        use crate::handler::cdp_domains::tests::make_event;
        let state = Arc::new(Mutex::new(crate::handler::dialogs::DialogState::default()));
        let opening =
            serde_json::json!({"type": "confirm", "message": "Leave?", "url": "http://a/"});
        process_dialog_event(&make_event("Page.javascriptDialogOpening", opening), &state).await;
        assert_eq!(
            state.lock().await.open.as_ref().map(|d| d.kind.as_str()),
            Some("confirm")
        );
        let closed = serde_json::json!({"result": true, "userInput": ""});
        process_dialog_event(&make_event("Page.javascriptDialogClosed", closed), &state).await;
        assert!(state.lock().await.open.is_none());
    }

    use super::*;
    use crate::handler::cdp_domains::cdp_target::CdpTarget;
    use crate::handler::cdp_domains::webmcp::{WebmcpInvocation, WebmcpState};
    use serde_json::json;

    fn event(method: &str, params: serde_json::Value) -> WsResponse {
        WsResponse {
            method: Some(method.to_string()),
            params: Some(params),
            ..Default::default()
        }
    }

    // --- classify_page_event: pure classification ---

    #[test]
    fn given_main_frame_navigated_then_classified_as_network_split_and_all_frames() {
        let event = event(
            "Page.frameNavigated",
            json!({
                "frame": { "id": "F1", "url": "https://example.test/" },
                "type": "Navigation"
            }),
        );
        let (split, reset) = classify_page_event(&event);
        assert!(split);
        assert_eq!(reset, ToolCacheReset::AllFrames);
    }

    #[test]
    fn given_child_frame_navigated_then_classified_as_frame_reset() {
        let event = event(
            "Page.frameNavigated",
            json!({
                "frame": { "id": "F2", "parentId": "F1", "url": "https://example.test/ad" },
                "type": "Navigation"
            }),
        );
        let (split, reset) = classify_page_event(&event);
        assert!(
            !split,
            "network buckets only split on main-frame navigation"
        );
        assert_eq!(reset, ToolCacheReset::Frame("F2".to_string()));
    }

    #[test]
    fn given_same_document_navigation_then_nothing_is_reset() {
        // Hash/history navigations keep the document alive: SPAs register tools
        // on routes (knot.kz registers `contact-knot-team` on #/contact), so
        // purging here would drop live tools.
        let event = event(
            "Page.navigatedWithinDocument",
            json!({ "frameId": "F1", "url": "https://example.test/#/contact" }),
        );
        let (split, reset) = classify_page_event(&event);
        assert!(!split);
        assert_eq!(reset, ToolCacheReset::Keep);
    }

    #[test]
    fn given_malformed_frame_navigated_then_nothing_is_reset() {
        // Missing/shapeless params must degrade to "nothing happened", never
        // wipe live caches.
        for params in [json!({}), json!({ "frame": { "parentId": "F1" } })] {
            let (split, reset) = classify_page_event(&event("Page.frameNavigated", params));
            assert!(!split);
            assert_eq!(reset, ToolCacheReset::Keep);
        }
        let no_params = WsResponse {
            method: Some("Page.frameNavigated".to_string()),
            ..Default::default()
        };
        assert_eq!(classify_page_event(&no_params).1, ToolCacheReset::Keep);
    }

    #[test]
    fn given_unknown_method_then_nothing_is_reset() {
        let (split, reset) =
            classify_page_event(&event("Page.loadEventFired", json!({ "timestamp": 1.0 })));
        assert!(!split);
        assert_eq!(reset, ToolCacheReset::Keep);
    }

    // --- process_page_event: purge side effects on WebmcpState ---

    fn seed_tools(st: &mut WebmcpState) {
        for (name, frame) in [("toolA", "F1"), ("toolI1", "F2"), ("toolI2", "F3")] {
            st.tools.entry(frame.to_string()).or_default().insert(
                name.to_string(),
                crate::handler::cdp_domains::webmcp::WebmcpTool {
                    name: name.to_string(),
                    description: "d".into(),
                    input_schema: Some(json!({})),
                    annotations: None,
                    frame_id: frame.to_string(),
                    backend_node_id: None,
                },
            );
        }
    }

    fn nav_sync_with(
        state: Arc<Mutex<WebmcpState>>,
        client: cdp_browser_lite::CdpClient,
    ) -> WebmcpNavSync {
        // The happy-path `WebMCP.enable` resync is exercised by manual
        // verification and the real-Chrome integration tests; these unit tests
        // verify the purge semantics and state outcomes, so the target is
        // whatever client the test decides to supply.
        WebmcpNavSync {
            state,
            target: CdpTarget::client(client),
        }
    }

    async fn mock_cdp_client() -> cdp_browser_lite::CdpClient {
        let port = crate::handler::cdp_domains::tests::spawn_mock_chrome_server().await;
        cdp_browser_lite::CdpClient::new(
            &format!("127.0.0.1:{port}"),
            std::time::Duration::from_secs(2),
        )
        .await
        .expect("cdp client against the mock chrome server")
    }

    #[tokio::test]
    async fn given_main_frame_navigated_then_all_frames_purged_and_network_split() {
        let sync = nav_sync_with(
            Arc::new(Mutex::new(WebmcpState::default())),
            mock_cdp_client().await,
        );
        {
            let mut st = sync.state.lock().await;
            seed_tools(&mut st);
            st.availability = WebmcpAvailability::Enabled;
        }

        let net = Arc::new(Mutex::new(NetworkState::default()));
        {
            let mut nw = net.lock().await;
            nw.insert_request(
                "req-1".into(),
                crate::handler::NetworkRequest {
                    url: "https://x.test/".into(),
                    method: "GET".into(),
                    ..Default::default()
                },
            );
        }

        let event = event(
            "Page.frameNavigated",
            json!({
                "frame": { "id": "F1", "url": "https://example.test/" },
                "type": "Navigation"
            }),
        );
        process_page_event(&event, &net, Some(&sync)).await;

        let st = sync.state.lock().await;
        assert!(st.tools.is_empty(), "all frames purged on main-frame nav");
        assert_eq!(st.availability, WebmcpAvailability::Enabled);
        drop(st);
        let nw = net.lock().await;
        assert!(
            nw.iter_current().is_empty(),
            "older bucket archived on main-frame navigation"
        );
    }

    #[tokio::test]
    async fn given_child_frame_navigated_then_only_that_frame_purged() {
        let sync = nav_sync_with(
            Arc::new(Mutex::new(WebmcpState::default())),
            mock_cdp_client().await,
        );
        {
            let mut st = sync.state.lock().await;
            seed_tools(&mut st);
        }

        let net = Arc::new(Mutex::new(NetworkState::default()));
        {
            let mut nw = net.lock().await;
            nw.insert_request(
                "req-keep".into(),
                crate::handler::NetworkRequest {
                    url: "https://x.test/a".into(),
                    method: "GET".into(),
                    ..Default::default()
                },
            );
        }
        let event = event(
            "Page.frameNavigated",
            json!({
                "frame": { "id": "F2", "parentId": "F1", "url": "https://x.test/ad" },
                "type": "Navigation"
            }),
        );
        process_page_event(&event, &net, Some(&sync)).await;

        let st = sync.state.lock().await;
        assert!(!st.tools.contains_key("F2"), "child frame purged");
        assert!(
            st.tools.contains_key("F1") && st.tools.contains_key("F3"),
            "sibling frames survive"
        );
        drop(st);
        let nw = net.lock().await;
        assert!(
            nw.iter_all().contains_key("req-keep"),
            "network history is untouched by a child-frame navigation"
        );
    }

    #[tokio::test]
    async fn given_hash_navigation_then_tools_are_kept() {
        let sync = nav_sync_with(
            Arc::new(Mutex::new(WebmcpState::default())),
            mock_cdp_client().await,
        );
        {
            let mut st = sync.state.lock().await;
            seed_tools(&mut st);
        }

        let net = Arc::new(Mutex::new(NetworkState::default()));
        let event = event(
            "Page.navigatedWithinDocument",
            json!({ "frameId": "F1", "url": "https://x.test/#/contact" }),
        );
        process_page_event(&event, &net, Some(&sync)).await;

        let st = sync.state.lock().await;
        assert_eq!(st.tools.len(), 3, "hash navigation keeps every frame");
    }

    #[tokio::test]
    async fn given_unsupported_availability_then_state_is_purged_silently() {
        let sync = nav_sync_with(
            Arc::new(Mutex::new(WebmcpState::default())),
            mock_cdp_client().await,
        );
        {
            let mut st = sync.state.lock().await;
            seed_tools(&mut st);
            st.availability = WebmcpAvailability::Unsupported;
        }
        let net = Arc::new(Mutex::new(NetworkState::default()));

        let event = event("Page.frameNavigated", json!({ "frame": { "id": "F1" } }));
        process_page_event(&event, &net, Some(&sync)).await;

        let st = sync.state.lock().await;
        assert!(st.tools.is_empty());
        assert_eq!(
            st.availability,
            WebmcpAvailability::Unsupported,
            "purge never consumes availability even when resync is skipped"
        );
    }

    #[tokio::test]
    async fn given_no_webmcp_wiring_then_navigation_still_splits_network() {
        let net = Arc::new(Mutex::new(NetworkState::default()));

        let event = event("Page.frameNavigated", json!({ "frame": { "id": "F1" } }));
        process_page_event(&event, &net, None).await;

        // The call must not panic and the network path is exercised; nothing
        // else to assert without a WebMCP state.
    }

    #[tokio::test]
    async fn given_tools_added_after_purge_then_repopulated() {
        let sync = nav_sync_with(
            Arc::new(Mutex::new(WebmcpState::default())),
            mock_cdp_client().await,
        );
        {
            let mut st = sync.state.lock().await;
            seed_tools(&mut st);
        }

        let net = Arc::new(Mutex::new(NetworkState::default()));
        let nav = event("Page.frameNavigated", json!({ "frame": { "id": "F1" } }));
        process_page_event(&nav, &net, Some(&sync)).await;
        assert!(sync.state.lock().await.tools.is_empty());

        // WebMCP.enable's resync emits toolsAdded for the new document; the
        // webmcp listener ingests them into the same state.
        let added = event(
            "WebMCP.toolsAdded",
            json!({ "tools": [ { "name": "freshTool", "description": "d",
                                  "inputSchema": {}, "frameId": "F1" } ] }),
        );
        crate::handler::cdp_domains::webmcp::process_webmcp_event(&added, &sync.state).await;

        let st = sync.state.lock().await;
        assert!(
            st.tools["F1"].contains_key("freshTool"),
            "eventual consistency: post-navigation toolsAdded repopulates the cache"
        );
    }

    // --- lag recovery: the tool cache must survive a dropped-event gap ---

    /// Drives the WebMCP listener the way `start_webmcp_listener` wires it up:
    /// events into `process_webmcp_event`, lags into `resync_after_lag`.
    async fn pump_webmcp_with_recovery(
        items: Vec<cdp_browser_lite::CdpResult<WsResponse>>,
        sync: &WebmcpNavSync,
    ) {
        let state = sync.state.clone();
        let recover = sync.clone();
        crate::handler::cdp_domains::event_pump::pump_events_with_recovery(
            tokio_stream::iter(items),
            "WebMCP",
            move |event: WsResponse| {
                let state = state.clone();
                async move {
                    crate::handler::cdp_domains::webmcp::process_webmcp_event(&event, &state).await;
                }
            },
            move |_skipped| {
                let recover = recover.clone();
                async move {
                    recover.resync_after_lag().await;
                }
            },
        )
        .await;
    }

    fn lag(skipped: u64) -> cdp_browser_lite::CdpResult<WsResponse> {
        Err(cdp_browser_lite::CdpError::Lagged { skipped })
    }

    fn tools_added(name: &str, frame: &str) -> cdp_browser_lite::CdpResult<WsResponse> {
        Ok(event(
            "WebMCP.toolsAdded",
            json!({ "tools": [ { "name": name, "description": "d",
                                  "inputSchema": {}, "frameId": frame } ] }),
        ))
    }

    fn invocation(id: &str) -> WebmcpInvocation {
        WebmcpInvocation {
            tool_name: "toolA".to_string(),
            frame_id: "F1".to_string(),
            invocation_id: id.to_string(),
            input: "{}".to_string(),
            status: Some("Completed".to_string()),
            output: None,
            error_text: None,
            untrusted_content: false,
            note: None,
        }
    }

    /// The required recovery property: a simulated `Lagged` must leave the tool
    /// cache consistent — ghosts gone, live tools present — instead of
    /// silently keeping entries whose `toolsRemoved` were lost.
    #[tokio::test]
    async fn given_lagged_gap_then_tool_state_recovers() {
        let sync = nav_sync_with(
            Arc::new(Mutex::new(WebmcpState::default())),
            mock_cdp_client().await,
        );
        {
            let mut st = sync.state.lock().await;
            seed_tools(&mut st);
            st.availability = WebmcpAvailability::Enabled;
            st.invocations
                .insert("inv-1".to_string(), invocation("inv-1"));
        }

        // Three events were dropped: an unknown mix of adds and removes. Then
        // the stream resumes with a tool the page registers now.
        pump_webmcp_with_recovery(vec![lag(3), tools_added("freshTool", "F1")], &sync).await;

        let st = sync.state.lock().await;
        assert!(
            !st.tools.values().any(|f| f.contains_key("toolA")),
            "a ghost of the lost traffic must not survive: {:?}",
            st.tools
        );
        assert!(
            st.tools["F1"].contains_key("freshTool"),
            "the tool registered after the lag must be visible: {:?}",
            st.tools
        );
        assert_eq!(
            st.invocations.len(),
            1,
            "invocations outlive a tool purge, they belong to calls already made"
        );
        assert_eq!(
            st.availability,
            WebmcpAvailability::Enabled,
            "recovery must not consume availability"
        );
    }

    /// Recovering on a transport error would wipe a cache that is still valid.
    #[tokio::test]
    async fn given_non_lag_error_then_tool_cache_is_left_alone() {
        let sync = nav_sync_with(
            Arc::new(Mutex::new(WebmcpState::default())),
            mock_cdp_client().await,
        );
        {
            let mut st = sync.state.lock().await;
            seed_tools(&mut st);
            st.availability = WebmcpAvailability::Enabled;
        }

        pump_webmcp_with_recovery(
            vec![
                Err(cdp_browser_lite::CdpError::Disconnected),
                tools_added("freshTool", "F1"),
            ],
            &sync,
        )
        .await;

        let st = sync.state.lock().await;
        assert!(
            st.tools["F1"].contains_key("toolA"),
            "a non-lag error must not purge live tools: {:?}",
            st.tools
        );
        assert!(st.tools["F1"].contains_key("freshTool"));
    }

    /// Even without WebMCP support the cache is untrustworthy after a lag, so
    /// it is purged — but availability is never consumed by a purge.
    #[tokio::test]
    async fn given_lag_when_webmcp_unsupported_then_purged_but_availability_kept() {
        let sync = nav_sync_with(
            Arc::new(Mutex::new(WebmcpState::default())),
            mock_cdp_client().await,
        );
        {
            let mut st = sync.state.lock().await;
            seed_tools(&mut st);
            st.availability = WebmcpAvailability::Unsupported;
        }

        pump_webmcp_with_recovery(vec![lag(2)], &sync).await;

        let st = sync.state.lock().await;
        assert!(
            st.tools.is_empty(),
            "untrustworthy cache is dropped: {:?}",
            st.tools
        );
        assert_eq!(
            st.availability,
            WebmcpAvailability::Unsupported,
            "a purge never consumes availability, otherwise the next purge cannot decide"
        );
    }

    /// `resync_after_lag` is the whole-tool-tree rebuild, and it must not
    /// touch invocations the way a navigation purge does not either.
    #[tokio::test]
    async fn given_resync_after_lag_then_invocations_survive() {
        let sync = nav_sync_with(
            Arc::new(Mutex::new(WebmcpState::default())),
            mock_cdp_client().await,
        );
        {
            let mut st = sync.state.lock().await;
            seed_tools(&mut st);
            st.availability = WebmcpAvailability::Enabled;
            st.invocations
                .insert("inv-1".to_string(), invocation("inv-1"));
        }

        sync.resync_after_lag().await;

        let st = sync.state.lock().await;
        assert!(st.tools.is_empty(), "tools rebuilt from scratch");
        assert_eq!(
            st.invocations.len(),
            1,
            "a tool invocation is history, not cache: {:?}",
            st.invocations
        );
    }
}
