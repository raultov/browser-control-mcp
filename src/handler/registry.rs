//! The tool table: one entry per tool with its schema, the flag that gates
//! it and its handler. Listing and calling both iterate this table, so a
//! flag-gated tool can never be listed without being callable or vice versa.

use super::McpHandler;
use super::TargetArgs;
use super::cdp_domains;
use super::changes::Watch;
use super::chrome_instance;
use super::debugging::{self, Paused};
use super::downloads::{ACTION_WAIT, DownloadState};
use super::front::Showing;
use super::stay_local;
use super::{NetworkState, settle};
use crate::backend::{BrowserKind, Capability};
#[cfg(test)]
use crate::backend::{Capabilities, capabilities::CapabilityFlags};
use crate::cli::ToolGroup;
use rust_mcp_sdk::schema::{CallToolError, CallToolRequestParams, CallToolResult, Tool};
use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use tokio::sync::Mutex;

/// What a tool handler returns.
pub(crate) type ToolFuture<'a> =
    Pin<Box<dyn Future<Output = Result<CallToolResult, CallToolError>> + Send + 'a>>;

/// Server flag a tool needs before it is listed or callable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Gate {
    /// Always available.
    Always,
    /// Needs `--proxy-server`.
    ProxyServer,
    /// Needs `--enable-webmcp`.
    Webmcp,
    /// Needs `--tool-groups` naming the group (or `all`).
    Group(ToolGroup),
}

impl Gate {
    fn is_open(self, handler: &McpHandler) -> bool {
        match self {
            Self::Always => true,
            Self::ProxyServer => handler.proxy.proxy_server.is_some(),
            Self::Webmcp => handler.flags.enable_webmcp,
            Self::Group(group) => handler
                .tool_groups
                .iter()
                .any(|on| *on == group || *on == ToolGroup::All),
        }
    }

    fn disabled_message(self, name: &str) -> String {
        let (flag, what) = match self {
            Self::Always => (String::new(), String::new()),
            Self::ProxyServer => ("--proxy-server".into(), "proxy support".into()),
            Self::Webmcp => ("--enable-webmcp".into(), "WebMCP support".into()),
            Self::Group(group) => (
                format!("--tool-groups {}", group.name()),
                format!("the '{}' tool group", group.name()),
            ),
        };
        format!(
            "Tool '{name}' is disabled. Start browser-control-mcp with {flag} to enable {what}."
        )
    }
}

/// Whether `handler` lists the tools of `group`: `--tool-groups` names it,
/// or `all`.
pub(crate) fn group_enabled(handler: &McpHandler, group: ToolGroup) -> bool {
    Gate::Group(group).is_open(handler)
}

/// The opt-in groups' gates.
const DEBUG: Gate = Gate::Group(ToolGroup::Debug);
const STORAGE: Gate = Gate::Group(ToolGroup::Storage);
const FILES: Gate = Gate::Group(ToolGroup::Files);
const RAW: Gate = Gate::Group(ToolGroup::Raw);
const PERF: Gate = Gate::Group(ToolGroup::Perf);
const EMULATION: Gate = Gate::Group(ToolGroup::Emulation);
const NETWORK: Gate = Gate::Group(ToolGroup::Network);

/// A tool implementation for one browser.
pub(crate) type ToolHandler = for<'a> fn(CallToolRequestParams, &'a McpHandler) -> ToolFuture<'a>;

/// One row of the tool table.
pub(crate) struct ToolEntry {
    /// The tool's schema (name, description, input schema).
    pub(crate) tool: fn() -> Tool,
    /// The flag it needs.
    pub(crate) gate: Gate,
    /// What the target instance must be able to do (checked before dispatch).
    pub(crate) needs: &'static [Capability],
    /// The Chrome (CDP) implementation.
    pub(crate) chrome: ToolHandler,
    /// The Firefox (BiDi/RDP) implementation, once it exists.
    pub(crate) firefox: Option<ToolHandler>,
    /// Deserializes arguments into the tool's struct, so tests can check
    /// that every value its schema lists is accepted (ISSUE-82).
    #[cfg(test)]
    pub(crate) parse: fn(serde_json::Value) -> Result<(), String>,
}

/// `ToolEntry::parse` for the tool struct `T`.
#[cfg(test)]
fn parse_as<T: serde::de::DeserializeOwned>(arguments: serde_json::Value) -> Result<(), String> {
    serde_json::from_value::<T>(arguments)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

macro_rules! entry {
    ($tool:ty, $gate:expr, $needs:expr) => {
        ToolEntry {
            tool: <$tool>::tool,
            gate: $gate,
            needs: $needs,
            chrome: |params, handler| Box::pin(<$tool>::handle(params, handler)),
            firefox: None,
            #[cfg(test)]
            parse: parse_as::<$tool>,
        }
    };
    ($tool:ty, $gate:expr, $needs:expr, $firefox:path) => {
        ToolEntry {
            firefox: Some(|params, handler| Box::pin($firefox(params, handler))),
            ..entry!($tool, $gate, $needs)
        }
    };
}

/// A Firefox-only tool: on Chrome the capability check refuses it first.
macro_rules! firefox_only {
    ($tool:ty, $gate:expr, $needs:expr, $firefox:path) => {
        ToolEntry {
            tool: <$tool>::tool,
            gate: $gate,
            needs: $needs,
            chrome: |params, _| {
                Box::pin(async move {
                    Err(CallToolError::from_message(format!(
                        "`{}` is Firefox only",
                        params.name
                    )))
                })
            },
            firefox: Some(|params, handler| Box::pin($firefox(params, handler))),
            #[cfg(test)]
            parse: parse_as::<$tool>,
        }
    };
}

/// Tools that act through input events. A page paused in the debugger
/// handles those only once it resumes, so these refuse to run then rather
/// than report a click or a text that has not happened.
pub(crate) const INPUT_TOOLS: &[&str] = &[
    "click_element",
    "hover",
    "drag",
    "fill_input",
    "fill_form",
    "press_key",
];

/// Tools renamed from chrome-debug-mcp, with their new names.
const RENAMED: &[(&str, &str)] = &[
    ("restart_chrome", "restart_browser"),
    ("stop_chrome", "stop_browser"),
];

/// Every tool, in listing order.
pub(crate) fn table() -> Vec<ToolEntry> {
    let mut tools = page_tools();
    tools.extend(debugger_tools());
    tools.extend(instance_tools());
    tools.extend(observation_tools());
    tools.extend(inspection_tools());
    tools.extend(firefox_tools());
    tools.extend(network_tools());
    tools.extend(gated_tools());
    tools
}

fn network_tools() -> Vec<ToolEntry> {
    use crate::backend::bidi::routes as ff;
    use cdp_domains::fetch::mock_route::{ListRoutesTool, MockRouteTool, RemoveRouteTool};
    use cdp_domains::network::set_offline::SetOfflineTool;
    const NEEDS: &[Capability] = &[Capability::NetworkControl];
    vec![
        entry!(MockRouteTool, NETWORK, NEEDS, ff::mock_route),
        entry!(ListRoutesTool, NETWORK, NEEDS, ff::list_routes),
        entry!(RemoveRouteTool, NETWORK, NEEDS, ff::remove_route),
        entry!(SetOfflineTool, NETWORK, NEEDS, ff::set_offline),
    ]
}

fn page_tools() -> Vec<ToolEntry> {
    use crate::backend::bidi::tools as ff;
    use Capability::*;
    use Gate::Always;
    use cdp_domains::input::drag::DragTool as Drag;
    use cdp_domains::input::fill_form::FillFormTool as Form;
    use cdp_domains::input::upload_file::UploadFileTool as Upload;
    use cdp_domains::input::{
        click_element::ClickElementTool as Click, fill_input::FillInputTool as Fill,
    };
    use cdp_domains::input::{hover::HoverTool as Hover, press_key::PressKeyTool as Key};
    use cdp_domains::page::emulate::EmulateTool as Emulate;
    use cdp_domains::page::handle_dialog::HandleDialogTool as Dialog;
    use cdp_domains::page::record_video::RecordVideoTool as Video;
    use cdp_domains::page::save_pdf::SavePdfTool as Pdf;
    use cdp_domains::page::wait_for::WaitForTool as Wait;
    use cdp_domains::page::{
        capture_screenshot::CaptureScreenshotTool as Shot, navigate::NavigateTool as Nav,
    };
    use cdp_domains::page::{reload::ReloadTool as Reload, scroll::ScrollTool as Scroll};
    use cdp_domains::runtime::{
        evaluate_js::EvaluateJsTool as Eval, inspect_dom::InspectDomTool as Dom_,
    };
    use cdp_domains::runtime::{
        find_in_snapshot::FindInSnapshotTool as Find, snapshot::SnapshotTool as Snap,
    };
    vec![
        entry!(Shot, Always, &[Screenshot], ff::capture_screenshot),
        entry!(Pdf, FILES, &[Print], ff::save_pdf),
        entry!(Video, FILES, &[VideoRecording]),
        entry!(Click, Always, &[Input], ff::click_element),
        entry!(Fill, Always, &[Input], ff::fill_input),
        entry!(Form, Always, &[Input], ff::fill_form),
        entry!(Upload, FILES, &[Input], ff::upload_file),
        entry!(Key, Always, &[Input], ff::press_key),
        entry!(Hover, Always, &[Input], ff::hover),
        entry!(Drag, Always, &[Input], ff::drag),
        entry!(Eval, Always, &[Evaluate], ff::evaluate_js),
        entry!(Nav, Always, &[Navigation], ff::navigate),
        entry!(Dom_, Always, &[Dom], ff::inspect_dom),
        entry!(Snap, Always, &[Dom], ff::snapshot),
        entry!(Find, Always, &[Dom], ff::find_in_snapshot),
        entry!(Reload, Always, &[Navigation], ff::reload),
        entry!(Scroll, Always, &[Dom], ff::scroll),
        entry!(Wait, Always, &[Dom], ff::wait_for),
        entry!(Emulate, EMULATION, &[Dom], ff::emulate),
        entry!(Dialog, Always, &[Input], ff::handle_dialog),
    ]
}

fn debugger_tools() -> Vec<ToolEntry> {
    use crate::backend::bidi::debugger as ff;
    use Capability::{JsDebugger, PauseOnLoad};
    use cdp_domains::debugger::evaluate_on_call_frame::EvaluateOnCallFrameTool as Frame;
    use cdp_domains::debugger::pause_on_load::PauseOnLoadTool as PauseLoad;
    use cdp_domains::debugger::remove_breakpoint::RemoveBreakpointTool as Remove;
    use cdp_domains::debugger::{call_stack as stack, step_over as steps};
    use cdp_domains::debugger::{resume::ResumeTool as Resume, step_over::StepOverTool as Step};
    use cdp_domains::debugger::{
        search_scripts::SearchScriptsTool as Search, set_breakpoint::SetBreakpointTool as Set,
    };
    vec![
        entry!(PauseLoad, DEBUG, &[JsDebugger, PauseOnLoad]),
        entry!(Step, DEBUG, &[JsDebugger], ff::step_over),
        // Always listed: a page can pause itself (an older Firefox ignores
        // the option that turns its `debugger;` statements off).
        entry!(Resume, Gate::Always, &[JsDebugger], ff::resume),
        entry!(Search, DEBUG, &[JsDebugger], ff::search_scripts),
        entry!(Set, DEBUG, &[JsDebugger], ff::set_breakpoint),
        entry!(Frame, DEBUG, &[JsDebugger], ff::evaluate_on_call_frame),
        entry!(Remove, DEBUG, &[JsDebugger], ff::remove_breakpoint),
        entry!(steps::StepIntoTool, DEBUG, &[JsDebugger], ff::step_into),
        entry!(steps::StepOutTool, DEBUG, &[JsDebugger], ff::step_out),
        entry!(stack::CallStackTool, DEBUG, &[JsDebugger], ff::call_stack),
        entry!(
            stack::PauseOnExceptionsTool,
            DEBUG,
            &[JsDebugger],
            ff::pause_on_exceptions
        ),
    ]
}

fn instance_tools() -> Vec<ToolEntry> {
    use crate::backend::bidi::tools as ff;
    use Capability::Tabs;
    use Gate::Always;
    use chrome_instance::{close_instance, close_tab, list_instances, list_tabs};
    use chrome_instance::{open_instance, open_tab, restart_chrome, stop_chrome, switch_tab};
    vec![
        entry!(
            restart_chrome::RestartChromeTool,
            Always,
            &[],
            ff::restart_browser
        ),
        entry!(stop_chrome::StopChromeTool, Always, &[], ff::stop_browser),
        entry!(
            open_instance::OpenInstanceTool,
            Always,
            &[],
            ff::open_instance
        ),
        entry!(
            list_instances::ListInstancesTool,
            Always,
            &[],
            list_instances::ListInstancesTool::handle
        ),
        entry!(
            close_instance::CloseInstanceTool,
            Always,
            &[],
            ff::close_instance
        ),
        entry!(open_tab::OpenTabTool, Always, &[Tabs], ff::open_tab),
        entry!(list_tabs::ListTabsTool, Always, &[Tabs], ff::list_tabs),
        entry!(close_tab::CloseTabTool, Always, &[Tabs], ff::close_tab),
        entry!(switch_tab::SwitchTabTool, Always, &[Tabs], ff::switch_tab),
        entry!(
            crate::handler::downloads::ListDownloadsTool,
            Always,
            &[Tabs],
            crate::handler::downloads::list_firefox
        ),
    ]
}

/// What the browser reports about the page: the console, the problems it
/// diagnosed (`get_issues`, ISSUE-60) and an element's styles
/// (`get_css_styles`, ISSUE-59).
fn inspection_tools() -> Vec<ToolEntry> {
    use crate::backend::bidi::tools as ff;
    use Capability::{ConsoleLogs, Dom};
    use Gate::Always;
    use cdp_domains::log::get_console_logs::GetConsoleLogsTool as Console;
    vec![
        entry!(Console, Always, &[ConsoleLogs], ff::console_logs),
        entry!(
            crate::handler::issues::GetIssuesTool,
            Always,
            &[ConsoleLogs],
            ff::issues
        ),
        entry!(
            crate::handler::css_styles::GetCssStylesTool,
            Always,
            &[Dom],
            crate::backend::bidi::css::css_styles
        ),
    ]
}

fn observation_tools() -> Vec<ToolEntry> {
    use crate::backend::bidi::storage as store;
    use crate::backend::bidi::tools as ff;
    use Capability::*;
    use Gate::Always;
    use cdp_domains::performance::get_performance_metrics as metrics;
    use cdp_domains::storage::{cookies::CookiesTool, web_storage::WebStorageTool};
    use cdp_domains::tracing::profile_page_performance as profile;
    use cdp_domains::{custom, network};
    vec![
        entry!(
            network::get_network_logs::GetNetworkLogsTool,
            Always,
            &[NetworkLogs],
            ff::network_logs
        ),
        entry!(CookiesTool, STORAGE, &[Evaluate], store::cookies),
        entry!(WebStorageTool, STORAGE, &[Evaluate], store::web_storage),
        entry!(
            metrics::GetPerformanceMetricsTool,
            PERF,
            &[PerformanceMetrics],
            crate::backend::bidi::performance::metrics
        ),
        entry!(
            profile::ProfilePagePerformanceTool,
            PERF,
            &[Tracing],
            crate::backend::bidi::performance::profile
        ),
        entry!(
            crate::handler::audit::AuditPageTool,
            PERF,
            &[Evaluate, ConsoleLogs],
            ff::audit_page
        ),
        entry!(
            crate::handler::lighthouse::LighthouseReportTool,
            PERF,
            &[Tracing, Evaluate, ConsoleLogs],
            crate::backend::bidi::lighthouse::report
        ),
        entry!(custom::send_cdp_command::SendCdpCommandTool, RAW, &[RawCdp]),
        entry!(
            custom::get_custom_events::GetCustomEventsTool,
            RAW,
            &[CustomEvents],
            ff::custom_events
        ),
    ]
}

fn firefox_tools() -> Vec<ToolEntry> {
    use crate::backend::bidi::raw::{self, SendBidiCommandTool, SendRdpRequestTool};
    vec![
        firefox_only!(
            SendBidiCommandTool,
            RAW,
            &[Capability::RawBidi],
            raw::send_bidi_command
        ),
        firefox_only!(
            SendRdpRequestTool,
            RAW,
            &[Capability::RawRdp],
            raw::send_rdp_request
        ),
    ]
}

fn gated_tools() -> Vec<ToolEntry> {
    use cdp_domains::fetch::enable_proxy_auth::EnableProxyAuthTool;
    use cdp_domains::webmcp::{
        CancelWebmcpInvocationTool, GetWebmcpInvocationTool, InvokeWebmcpToolTool,
    };
    use cdp_domains::webmcp::{ListWebmcpInvocationsTool, ListWebmcpToolsTool};
    const WEBMCP: &[Capability] = &[Capability::Webmcp];
    vec![
        entry!(
            EnableProxyAuthTool,
            Gate::ProxyServer,
            &[Capability::ProxyAuth],
            crate::backend::bidi::proxy::enable_proxy_auth
        ),
        entry!(ListWebmcpToolsTool, Gate::Webmcp, WEBMCP),
        entry!(InvokeWebmcpToolTool, Gate::Webmcp, WEBMCP),
        entry!(GetWebmcpInvocationTool, Gate::Webmcp, WEBMCP),
        entry!(ListWebmcpInvocationsTool, Gate::Webmcp, WEBMCP),
        entry!(CancelWebmcpInvocationTool, Gate::Webmcp, WEBMCP),
        entry!(
            cdp_domains::webauthn::VirtualAuthenticatorTool,
            EMULATION,
            &[Capability::VirtualAuthenticator]
        ),
    ]
}

/// The schemas of the tools `handler`'s flags enable, in table order.
pub(crate) fn listed_tools(handler: &McpHandler) -> Vec<Tool> {
    table()
        .into_iter()
        .filter(|entry| entry.gate.is_open(handler))
        .map(|entry| (entry.tool)())
        .collect()
}

/// Runs the tool named in `params` with `--secrets` applied: a
/// `<secret:NAME>` the typing tools get becomes its value, and the secrets'
/// values are masked in the outcome. The call holds its turn of
/// `--idle-timeout` throughout, and gets the note owed to the instance it
/// reaches, if any (#260). An input action the transport stamped first
/// waits for those stamped before it on its instance to end
/// (`arrivals`, #324), before it takes that turn.
pub(crate) async fn call(
    handler: &McpHandler,
    mut params: CallToolRequestParams,
) -> Result<CallToolResult, CallToolError> {
    let arrival = handler.arrivals.claim(&mut params);
    if let Some(arrival) = &arrival {
        arrival.wait().await;
    }
    let _turn = handler.idle.turn().await;
    let owed = handler.idle.owes_notes();
    let reached = owed.then(|| reached_instance(&params)).flatten();
    let params = handler.secrets.reveal(params)?;
    let outcome = dispatch(handler, params).await;
    let outcome = handler.idle.noted(reached.as_deref(), outcome);
    handler.secrets.mask_outcome(outcome)
}

/// The instance a call reaches: its `instance_id`, else the default one
/// for a tool that takes an `instance_id`; none for a tool that takes
/// none (`list_instances`, `open_instance`) or an unknown one.
fn reached_instance(params: &CallToolRequestParams) -> Option<String> {
    let entry = table()
        .into_iter()
        .find(|entry| (entry.tool)().name == params.name)?;
    let named = argument(params, "instance_id").and_then(|v| v.as_str().map(str::to_string));
    takes(&(entry.tool)(), "instance_id").then(|| named.unwrap_or_else(|| "default".to_string()))
}

/// Whether `tool` takes an `argument` of that name.
fn takes(tool: &Tool, argument: &str) -> bool {
    let properties = tool.input_schema.properties.as_ref();
    properties.is_some_and(|properties| properties.contains_key(argument))
}

/// Runs the tool named in `params`: flag gate, then the target instance's
/// capabilities (so a refused call sends nothing), then the implementation of
/// that instance's browser. With `--local`, a tool on a tab meets no page that
/// is not local the tab went on to by itself ([`stay_local`]).
async fn dispatch(
    handler: &McpHandler,
    params: CallToolRequestParams,
) -> Result<CallToolResult, CallToolError> {
    if handler.registry.is_closing() {
        return Err(CallToolError::from_message(
            "The server is shutting down; no tool can run",
        ));
    }
    let entry = table()
        .into_iter()
        .find(|entry| (entry.tool)().name == params.name);
    let Some(entry) = entry else {
        return Err(unknown_tool(params.name));
    };
    if !entry.gate.is_open(handler) {
        return Err(CallToolError::from_message(
            entry.gate.disabled_message(&params.name),
        ));
    }
    let tool = (entry.tool)();
    check_arguments(&tool, handler.flags.allow_cookie_import, &params)?;
    let browser = target_browser(handler, &params);
    let needs = argument_needs(&params).chain(entry.needs.iter().copied());
    handler
        .capabilities(browser, target_args(&params).instance_id.as_deref())
        .require(&params.name, &needs.collect::<Vec<_>>())?;
    let ids = target_args(&params);
    let call = running(&entry, browser, params, handler);
    if !handler.flags.local || !takes(&tool, "tab_id") {
        return call.await;
    }
    stay_local::following(handler, browser, (&tool.name, &ids), call).await
}

/// The call of the tool `entry` that `params` ask for ([`act`] for an input
/// tool, else [`run`]), on the heap: an `act` takes 50 KB, and each frame that
/// held one, or its copy, would leave less of a test thread's stack.
fn running<'a>(
    entry: &'a ToolEntry,
    browser: BrowserKind,
    params: CallToolRequestParams,
    handler: &'a McpHandler,
) -> ToolFuture<'a> {
    match INPUT_TOOLS.contains(&params.name.as_str()) {
        true => Box::pin(act(entry, browser, params, handler)),
        false => Box::pin(run(entry, browser, params, handler)),
    }
}

/// Runs an input tool (`entry`), holding the instance's mouse and keyboard
/// ([`input_turn`]) until its page settled: refused while the page is
/// paused, on a page shown to itself when it is hidden (Chrome), and
/// answering how the page reacted ([`settled`]), which open tab it showed in
/// place of the active one ([`Showing`]) and, when asked, the outline lines
/// that changed (#312).
async fn act(
    entry: &ToolEntry,
    browser: BrowserKind,
    params: CallToolRequestParams,
    handler: &McpHandler,
) -> Result<CallToolResult, CallToolError> {
    let ids = target_args(&params);
    let _turn = input_turn(handler, browser, &ids).await;
    if let Some(paused) = paused_target(handler, browser, &params).await {
        return Err(CallToolError::from_message(debugging::paused_input(
            &params.name,
            &paused,
        )));
    }
    let showing = Showing::before(handler, browser, &ids).await;
    let at = target_args(&params);
    let before = network_before(handler, browser, ids).await;
    // The page is hidden again whatever the outcome.
    let (ran, watch) = watched(entry, browser, params, handler).await;
    let outcome = match (ran, before) {
        (Ok(result), Some(before)) => Ok(settled(handler, before, result).await),
        (Err(failed), _) => Err(named_pause(handler, (browser, &at), failed).await),
        (ran, None) => ran,
    };
    let changes = match (&outcome, watch) {
        (Ok(_), Some(watch)) => Some(watch.changes(handler, browser).await),
        _ => None,
    };
    let instead = showing.restored().await;
    let mut result = outcome.map_err(CallToolError::from_message)?;
    append_notes(&mut result, None, instead.into_iter().chain(changes));
    Ok(result)
}

/// `failed`, the error of an input tool on the tab `ids` address, with the pause
/// it is in now, unless it says so: none was there as the call began, so what
/// failed may have met it (Firefox finds `<html>` at every point of such a page,
/// #463).
async fn named_pause(
    handler: &McpHandler,
    (browser, ids): (BrowserKind, &TargetArgs),
    failed: String,
) -> String {
    match paused_at(handler, browser, ids).await {
        Some(Paused(at)) if !failed.contains(debugging::PAUSED) => {
            format!("{failed} {}", debugging::paused_note(at.as_ref()))
        }
        _ => failed,
    }
}

/// Runs an input tool (`entry`) once the outline before it was read, for a call
/// that asks what changed ([`Watch`]): with the instance's input held, as the one
/// after. The error as text: the tool error type is not `Send`.
async fn watched(
    entry: &ToolEntry,
    browser: BrowserKind,
    params: CallToolRequestParams,
    handler: &McpHandler,
) -> (Result<CallToolResult, String>, Option<Watch>) {
    match super::changes::watch(handler, browser, &params).await {
        Ok(watch) => {
            let ran = run(entry, browser, params, handler).await;
            (ran.map_err(|e| e.to_string()), watch)
        }
        Err(paused) => (Err(paused), None),
    }
}

/// Runs `entry`'s implementation for `browser`. A call that failed because
/// the browser did not answer a command in time says what the server knows
/// of its tab that explains it ([`tab_blocker`]): the timeout alone named a
/// protocol command, not what to do.
async fn run(
    entry: &ToolEntry,
    browser: BrowserKind,
    params: CallToolRequestParams,
    handler: &McpHandler,
) -> Result<CallToolResult, CallToolError> {
    let ids = target_args(&params);
    // The error as text: the tool error type is not `Send`.
    let failed = match unanswered(run_tool(entry, browser, params, handler).await) {
        Ok(outcome) => return outcome,
        Err(error) => error,
    };
    let error = match tab_blocker(handler, browser, &ids).await {
        Some(why) => format!("{failed}. {why}"),
        None => failed,
    };
    Err(CallToolError::from_message(error))
}

/// `outcome` as it is, unless it failed on a protocol command the browser
/// did not answer in time (the lifecycle crates' `Command <method> timed
/// out after <time>`, on either protocol): then its error text.
fn unanswered(
    outcome: Result<CallToolResult, CallToolError>,
) -> Result<Result<CallToolResult, CallToolError>, String> {
    let Err(error) = &outcome else {
        return Ok(outcome);
    };
    let text = error.to_string();
    let timed_out = text
        .split_once("Command ")
        .is_some_and(|(_, rest)| rest.contains(" timed out after "));
    if timed_out { Err(text) } else { Ok(outcome) }
}

/// Why the page of the tab `ids` address does not answer, when the server
/// knows: a JavaScript dialog is open on it, it crashed, it is paused in the
/// debugger, or its tab is on its way to another. `None` when it knows nothing
/// of the kind (a script that keeps the page busy looks the same from here).
pub(super) async fn tab_blocker(
    handler: &McpHandler,
    browser: BrowserKind,
    ids: &TargetArgs,
) -> Option<String> {
    let (_, _, page) = tab_states(handler, browser, ids).await?;
    let (open, crashed, leaves) = {
        let state = page.dialog.lock().await;
        (state.open.clone(), state.crashed, state.leaves.clone())
    };
    if let Some(dialog) = open {
        return Some(dialog.blocking());
    }
    if crashed {
        return Some(crate::handler::interruption::PAGE_CRASHED.to_string());
    }
    if let Some(leaving) = leaves {
        return Some(leaving.note());
    }
    let paused = paused_at(handler, browser, ids).await?;
    Some(debugging::paused_note(paused.0.as_ref()))
}

/// Runs `entry`'s implementation for `browser`.
async fn run_tool(
    entry: &ToolEntry,
    browser: BrowserKind,
    params: CallToolRequestParams,
    handler: &McpHandler,
) -> Result<CallToolResult, CallToolError> {
    match (browser, entry.firefox) {
        (BrowserKind::Chrome, _) => (entry.chrome)(params, handler).await,
        (BrowserKind::Firefox, Some(firefox)) => firefox(params, handler).await,
        (BrowserKind::Firefox, None) => Err(CallToolError::from_message(format!(
            "`{}` is not implemented for Firefox yet (see the README's TODO list)",
            params.name
        ))),
    }
}

/// The mouse and keyboard of the instance `ids` address, held while an
/// input action runs and its page settles: input actions sent at once act
/// one after another, in the order they came, as one hand would. On Chrome
/// the presses and releases of clicks sent at once interleaved, and the
/// page counted fewer clicks than the calls answered (#254); each reply's
/// note on how the page reacted is its own action's too. `None` when the
/// instance cannot be resolved (the tool reports why).
async fn input_turn(
    handler: &McpHandler,
    browser: BrowserKind,
    ids: &TargetArgs,
) -> Option<tokio::sync::OwnedMutexGuard<()>> {
    let input = match browser {
        BrowserKind::Chrome => handler
            .session(ids.instance_id.clone())
            .await
            .ok()?
            .input
            .clone(),
        BrowserKind::Firefox => {
            let session = handler.firefox(ids.instance_id.as_deref()).await.ok()?;
            session.input.clone()
        }
    };
    Some(input.lock_owned().await)
}

/// The `instance_id` / `tab_id` a call addresses.
fn target_args(params: &CallToolRequestParams) -> TargetArgs {
    let arguments = params.arguments.clone().unwrap_or_default();
    serde_json::from_value(arguments.into()).unwrap_or_default()
}

/// The tab an input action runs on, and its request log before it with the
/// requests it already held (see `settle`).
struct NetworkBefore {
    browser: BrowserKind,
    ids: TargetArgs,
    network: Arc<Mutex<NetworkState>>,
    known: HashSet<String>,
    /// The ids of the instance's tabs, to tell the tabs the action opened.
    tabs: HashSet<String>,
    /// How many tabs the instance had not tracked, at its cap (ISSUE-95).
    untracked: u64,
    /// The instance's downloads and how many had begun, to tell the ones
    /// the action started (#77).
    downloads: (Arc<Mutex<DownloadState>>, u64),
    /// The tab's dialogs and log, with how many file choosers and
    /// same-document navigations they had seen (ISSUE-81).
    page: PageBefore,
}

/// What the tab's page had done before an input action (ISSUE-81).
struct PageBefore {
    dialog: Arc<Mutex<super::dialogs::DialogState>>,
    /// Whether a dialog was open: one open after the action is not its.
    dialog_open: bool,
    file_choosers: u64,
    log: Arc<Mutex<cdp_domains::log::LogState>>,
    same_document: u64,
    /// How many uncaught errors it had raised (#210).
    uncaught: u64,
}

impl PageBefore {
    async fn of(
        dialog: Arc<Mutex<super::dialogs::DialogState>>,
        log: Arc<Mutex<cdp_domains::log::LogState>>,
    ) -> Self {
        let (file_choosers, dialog_open) = {
            let state = dialog.lock().await;
            (state.file_choosers, state.open.is_some())
        };
        let (same_document, uncaught) = {
            let log = log.lock().await;
            (log.same_document, log.uncaught)
        };
        Self {
            dialog,
            dialog_open,
            file_choosers,
            log,
            same_document,
            uncaught,
        }
    }

    /// The dialog that opened since, if one is open: the page it blocks
    /// answers nothing, so it is not watched to settle.
    async fn dialog_since(&self) -> Option<crate::handler::interruption::Interruption> {
        if self.dialog_open {
            return None;
        }
        let open = self.dialog.lock().await.open.clone()?;
        Some(crate::handler::interruption::Interruption::Dialog(open))
    }
}

/// What blocked the page unless `reply` tells it already (the action met it):
/// a dialog that opened after the action's last command answered, before the
/// page was watched, was in no reply (a `history.back()` or a link meeting a
/// `beforeunload`, measured by `tests/differential/leave_matrix.py`), nor a pause
/// that came then (`blocked_input_matrix.py`).
fn untold(
    blocked: crate::handler::interruption::Interruption,
    reply: &CallToolResult,
) -> Option<crate::handler::interruption::Interruption> {
    let note = blocked.note();
    let told = reply.content.iter().any(|block| match block {
        rust_mcp_sdk::schema::ContentBlock::TextContent(text) => text.text.contains(&note),
        _ => false,
    });
    (!told).then_some(blocked)
}

impl PageBefore {
    /// The notes for what the page did since: a file chooser it opened, the
    /// URL it moved to without loading a page, the uncaught errors it
    /// raised.
    async fn notes(&self) -> Vec<String> {
        let (opened, multiple) = {
            let dialog = self.dialog.lock().await;
            (
                dialog.file_choosers.saturating_sub(self.file_choosers),
                dialog.chooser_multiple,
            )
        };
        let (moved, url, raised, newest) = {
            let log = self.log.lock().await;
            let raised = log.uncaught.saturating_sub(self.uncaught);
            let quoted =
                usize::try_from(raised).map_or(UNCAUGHT_QUOTED, |n| n.min(UNCAUGHT_QUOTED));
            (
                log.same_document.saturating_sub(self.same_document),
                log.same_document_url.clone(),
                raised,
                log.newest_uncaught(quoted, UNCAUGHT_LINE_MAX),
            )
        };
        [
            chooser_note(opened, multiple),
            moved_note(moved, url.as_deref()),
            uncaught_note(raised, &newest),
        ]
        .into_iter()
        .flatten()
        .collect()
    }
}

/// The sentence for the file choosers an action opened (`opened`).
fn chooser_note(opened: u64, multiple: bool) -> Option<String> {
    let several = if multiple {
        " (several files allowed)"
    } else {
        ""
    };
    (opened > 0).then(|| {
        format!("The action opened a file chooser{several}: set its files with upload_file on the file input.")
    })
}

/// The sentence for the same-document navigations an action made (`moved`).
fn moved_note(moved: u64, url: Option<&str>) -> Option<String> {
    let url = url.filter(|_| moved > 0)?;
    Some(format!(
        "The URL changed to {url} without loading a new page (history API or #fragment)."
    ))
}

/// Most uncaught errors an action's note quotes (the newest).
const UNCAUGHT_QUOTED: usize = 3;

/// Most characters of the first line of each error a note quotes.
const UNCAUGHT_LINE_MAX: usize = 200;

/// The sentence for the uncaught errors the page raised while an action
/// ran (`raised`), quoting the first lines of the newest still logged
/// (`newest`, oldest first). Raised while it ran, not by it: a timer's
/// error in the same second counts too.
fn uncaught_note(raised: u64, newest: &[String]) -> Option<String> {
    if raised == 0 {
        return None;
    }
    let newest_only = usize::try_from(raised).is_ok_and(|n| n > newest.len());
    let quoted = match (newest.len(), newest_only) {
        (0, _) => String::new(),
        (n, true) => format!(", the {n} newest: {}", newest.join("; ")),
        (_, false) => format!(": {}", newest.join("; ")),
    };
    Some(format!(
        "The page raised {raised} uncaught error(s) while the action ran{quoted} (see get_console_logs)."
    ))
}

/// The tab's request log, the instance's downloads and the tab's page
/// state, for [`network_before`].
type TabStates = (
    Arc<Mutex<NetworkState>>,
    Arc<Mutex<DownloadState>>,
    PageBefore,
);

/// The states of the tab `ids` address on `browser`.
async fn tab_states(
    handler: &McpHandler,
    browser: BrowserKind,
    ids: &TargetArgs,
) -> Option<TabStates> {
    Some(match browser {
        BrowserKind::Chrome => {
            let session = handler.session(ids.instance_id.clone()).await.ok()?;
            let network = session.network_state(ids.tab_id.clone()).ok()?;
            let dialog = session.dialog_state(ids.tab_id.clone()).ok()?;
            let log = session.log_state(ids.tab_id.clone()).ok()?;
            (
                network,
                session.downloads.clone(),
                PageBefore::of(dialog, log).await,
            )
        }
        BrowserKind::Firefox => {
            let session = handler.firefox(ids.instance_id.as_deref()).await.ok()?;
            let tab = session.tab(ids.tab_id.as_deref()).await.ok()?.1;
            let page = PageBefore::of(tab.dialog.clone(), tab.log.clone()).await;
            (tab.network, session.downloads.clone(), page)
        }
    })
}

/// The request log of the tab `ids` address, read before an input action;
/// `None` when the tab cannot be resolved (the tool reports why).
async fn network_before(
    handler: &McpHandler,
    browser: BrowserKind,
    ids: TargetArgs,
) -> Option<NetworkBefore> {
    let (network, downloads, page) = tab_states(handler, browser, &ids).await?;
    let known = network.lock().await.known_ids();
    let begun = downloads.lock().await.begun();
    let tabs = tabs_now(handler, browser, &ids)
        .await
        .into_iter()
        .map(|tab| tab.id)
        .collect();
    let untracked = untracked_now(handler, browser, &ids).await;
    Some(NetworkBefore {
        browser,
        ids,
        network,
        known,
        tabs,
        untracked,
        downloads: (downloads, begun),
        page,
    })
}

/// A tab of an instance, as its registry knows it.
struct KnownTab {
    id: String,
    /// The Chrome target, to ask the browser for its current URL.
    target: Option<String>,
    /// For Chrome the URL the tab opened with (often blank); Firefox
    /// follows navigations.
    url: String,
}

/// The tabs of the instance `ids` addresses. The browser registers the
/// tabs a page opens (`target=_blank`, `window.open`) as they appear.
async fn tabs_now(handler: &McpHandler, browser: BrowserKind, ids: &TargetArgs) -> Vec<KnownTab> {
    match browser {
        BrowserKind::Chrome => {
            let Ok(session) = handler.session(ids.instance_id.clone()).await else {
                return Vec::new();
            };
            let registry = crate::util::sync::read(&session.tabs);
            let tabs = registry.tabs.iter().map(|(id, entry)| KnownTab {
                id: id.clone(),
                target: Some(entry.tab.target_id().to_string()),
                url: entry.url.clone(),
            });
            tabs.collect()
        }
        BrowserKind::Firefox => {
            let Ok(session) = handler.firefox(ids.instance_id.as_deref()).await else {
                return Vec::new();
            };
            let registry = crate::util::sync::read(&session.tabs);
            let tabs = registry.tabs.iter().map(|(id, tab)| KnownTab {
                id: id.clone(),
                target: None,
                url: tab.url.clone(),
            });
            tabs.collect()
        }
    }
}

/// Waits for the pages Chrome announced to the instance `ids` addresses
/// to be registered (see [`REGISTRATION_WAIT`]).
async fn chrome_registrations(handler: &McpHandler, ids: &TargetArgs) {
    let Ok(session) = handler.session(ids.instance_id.clone()).await else {
        return;
    };
    let tabs = &session.tabs;
    crate::handler::chrome_instance::tab_lifecycle::registrations_done(tabs, REGISTRATION_WAIT)
        .await;
}

/// How long an action waits for Chrome's announced pages to be registered
/// before naming the tabs it opened.
const REGISTRATION_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// The tabs the action opened (those not in `before`): `(id, URL)`, the
/// URL of a Chrome tab asked of the browser (one round trip, only when a
/// tab opened).
async fn tabs_opened(
    handler: &McpHandler,
    browser: BrowserKind,
    ids: &TargetArgs,
    before: &HashSet<String>,
) -> Vec<(String, String)> {
    if browser == BrowserKind::Chrome {
        chrome_registrations(handler, ids).await;
    }
    let there = pages_open_before(handler, browser, ids).await;
    let opened = opened_tabs(before, &there, tabs_now(handler, browser, ids).await);
    let current = match opened.iter().any(|tab| tab.target.is_some()) {
        true => chrome_targets(handler, ids).await,
        false => Vec::new(),
    };
    opened
        .into_iter()
        .map(|tab| {
            let now = current
                .iter()
                .find(|t| Some(&t.target_id) == tab.target.as_ref());
            (tab.id, now.map_or(tab.url, |t| t.url.clone()))
        })
        .collect()
}

/// The targets of the Chrome instance `ids` addresses (their current URLs).
async fn chrome_targets(
    handler: &McpHandler,
    ids: &TargetArgs,
) -> Vec<cdp_browser_lite::TargetInfo> {
    let Ok(session) = handler.session(ids.instance_id.clone()).await else {
        return Vec::new();
    };
    match session.browser_client().await.ok() {
        Some(client) => client.list_tabs().await.unwrap_or_default(),
        None => Vec::new(),
    }
}

/// The tabs of `now` that were not in `before`.
/// Neither those whose page was open when the server attached (`there`,
/// Chrome target ids): registered while the action ran, it did not open
/// them (ISSUE-97).
fn opened_tabs(
    before: &HashSet<String>,
    there: &HashSet<String>,
    now: Vec<KnownTab>,
) -> Vec<KnownTab> {
    let was_open = |tab: &KnownTab| tab.target.as_ref().is_some_and(|t| there.contains(t));
    now.into_iter()
        .filter(|tab| !before.contains(&tab.id) && !was_open(tab))
        .collect()
}

/// The Chrome pages that were open when the instance `ids` addresses
/// started watching its tabs (none for Firefox, whose session adopts its
/// open tabs before any action).
async fn pages_open_before(
    handler: &McpHandler,
    browser: BrowserKind,
    ids: &TargetArgs,
) -> HashSet<String> {
    if browser != BrowserKind::Chrome {
        return HashSet::new();
    }
    match handler.session(ids.instance_id.clone()).await {
        Ok(session) => crate::util::sync::read(&session.tabs).preexisting().clone(),
        Err(_) => HashSet::new(),
    }
}

/// How many tabs the instance `ids` addresses did not track, at its cap.
async fn untracked_now(handler: &McpHandler, browser: BrowserKind, ids: &TargetArgs) -> u64 {
    match browser {
        BrowserKind::Chrome => match handler.session(ids.instance_id.clone()).await {
            Ok(session) => crate::util::sync::read(&session.tabs).untracked,
            Err(_) => 0,
        },
        BrowserKind::Firefox => match handler.firefox(ids.instance_id.as_deref()).await {
            Ok(session) => crate::util::sync::read(&session.tabs).untracked,
            Err(_) => 0,
        },
    }
}

/// The sentence a reply adds for the tabs an action opened that the
/// instance did not track, `before` and `now` being its untracked counts
/// (ISSUE-95: they were dropped without a word, and stayed in front).
fn untracked_note(before: u64, now: u64) -> Option<String> {
    let max = crate::handler::MAX_TABS;
    let why = format!(
        "this instance already has {max} tabs, the most it tracks; close the tabs you no longer need with close_tab (list_tabs shows them) for the next ones to be tracked."
    );
    match now.saturating_sub(before) {
        0 => None,
        1 => Some(format!(
            "The action opened a tab that is not tracked (it has no tab_id, so neither switch_tab nor close_tab can reach it): {why}"
        )),
        many => Some(format!(
            "The action opened {many} tabs that are not tracked (they have no tab_id, so neither switch_tab nor close_tab can reach them): {why}"
        )),
    }
}

/// Brings the active tab of the instance `ids` address back to the front
/// (ISSUE-68), after the browser showed a tab an action opened.
async fn front_active(handler: &McpHandler, browser: BrowserKind, ids: &TargetArgs) {
    match browser {
        BrowserKind::Chrome => {
            let Ok(session) = handler.session(ids.instance_id.clone()).await else {
                return;
            };
            crate::handler::chrome_instance::tab_lifecycle::front_active(&session.tabs).await;
        }
        BrowserKind::Firefox => {
            let Ok(session) = handler.firefox(ids.instance_id.as_deref()).await else {
                return;
            };
            crate::backend::bidi::session::front_active(&session.tabs).await;
        }
    }
}

/// The sentence a reply adds for the tabs an action opened: nothing told
/// the agent to look at them.
fn opened_note(opened: &[(String, String)]) -> Option<String> {
    let named: Vec<String> = opened
        .iter()
        .map(|(id, url)| match url.as_str() {
            "" | "about:blank" => id.clone(),
            url => format!("{id} ({url})"),
        })
        .collect();
    match named.as_slice() {
        [] => None,
        [one] => Some(format!(
            "The action opened tab {one}: call switch_tab with its tab_id to act in it."
        )),
        many => Some(format!(
            "The action opened tabs {}: call switch_tab with a tab_id to act in one.",
            many.join(", ")
        )),
    }
}

/// The tabs of the instance `ids` addresses that were there `before` an
/// action and are gone (a page that called `window.close()`), sorted.
async fn tabs_closed(
    handler: &McpHandler,
    browser: BrowserKind,
    ids: &TargetArgs,
    before: &HashSet<String>,
) -> Vec<String> {
    let now: HashSet<String> = tabs_now(handler, browser, ids)
        .await
        .into_iter()
        .map(|tab| tab.id)
        .collect();
    let mut closed: Vec<String> = before.difference(&now).cloned().collect();
    closed.sort();
    closed
}

/// [`tabs_closed`], waiting up to [`CLOSE_WAIT`] for the browser to report
/// the closing, for an action whose tab no longer answers.
async fn tabs_closing(
    handler: &McpHandler,
    browser: BrowserKind,
    ids: &TargetArgs,
    before: &HashSet<String>,
) -> Vec<String> {
    let deadline = tokio::time::Instant::now() + CLOSE_WAIT;
    loop {
        let closed = tabs_closed(handler, browser, ids, before).await;
        if !closed.is_empty() || tokio::time::Instant::now() >= deadline {
            return closed;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
}

/// How long an action whose tab no longer answers waits for the browser
/// to report that tab closed.
const CLOSE_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

/// The active tab of the instance `ids` addresses.
async fn active_tab(
    handler: &McpHandler,
    browser: BrowserKind,
    ids: &TargetArgs,
) -> Option<String> {
    match browser {
        BrowserKind::Chrome => {
            let session = handler.session(ids.instance_id.clone()).await.ok()?;
            crate::util::sync::read(&session.tabs).active_tab_id.clone()
        }
        BrowserKind::Firefox => {
            let session = handler.firefox(ids.instance_id.as_deref()).await.ok()?;
            crate::util::sync::read(&session.tabs).active.clone()
        }
    }
}

/// The note for the tabs the action `before` describes closed, waiting for
/// the browser to report them (`wait`) when the action's tab no longer
/// answers, unless it is paused in the debugger.
async fn closed_after(handler: &McpHandler, before: &NetworkBefore, wait: bool) -> Option<String> {
    let (browser, ids) = (before.browser, &before.ids);
    // A tab paused in the debugger did not close: no wait for it.
    if wait && paused_at(handler, browser, ids).await.is_some() {
        return None;
    }
    let closed = match wait {
        true => tabs_closing(handler, browser, ids, &before.tabs).await,
        false => tabs_closed(handler, browser, ids, &before.tabs).await,
    };
    if closed.is_empty() {
        return None;
    }
    closed_note(&closed, active_tab(handler, browser, ids).await.as_deref())
}

/// The sentence a reply adds for the tabs that closed during an action
/// (ISSUE-90: a click whose page closed its tab was reported as a
/// protocol error on Firefox, and as nothing on Chrome), naming the tab
/// now active. Only that they closed then is known, not who closed them.
fn closed_note(closed: &[String], active: Option<&str>) -> Option<String> {
    let now = active
        .map(|tab| format!("; the active tab is now {tab}"))
        .unwrap_or_default();
    match closed {
        [] => None,
        [one] => Some(format!(
            "Tab {one} closed during the action (a page that closes itself){now}."
        )),
        many => Some(format!(
            "Tabs {} closed during the action{now}.",
            many.join(", ")
        )),
    }
}

/// The page of the tab `ids` address, unless the action left it blocked
/// (a dialog open, or paused in the debugger): it answers nothing then.
async fn page_after(
    handler: &McpHandler,
    browser: BrowserKind,
    ids: &TargetArgs,
) -> Option<settle::Page> {
    match browser {
        BrowserKind::Chrome => {
            let target =
                super::resolve_target(handler, ids.instance_id.clone(), ids.tab_id.clone());
            let target = target.await.ok()?;
            target
                .paused()
                .await
                .is_none()
                .then_some(settle::Page::Chrome(target))
        }
        BrowserKind::Firefox => {
            let (session, id, tab) = crate::backend::bidi::tools::target(handler, ids)
                .await
                .ok()?;
            let paused = crate::backend::bidi::debugger::paused(&session, Some(&id)).await;
            paused.is_none().then_some(settle::Page::Firefox(tab.tab))
        }
    }
}

/// `result` of an input action once the page settled, with a line saying
/// how it reacted, when it did.
async fn settled(
    handler: &McpHandler,
    before: NetworkBefore,
    mut result: CallToolResult,
) -> CallToolResult {
    let opened = before.page.dialog_since().await;
    let page = match opened {
        Some(_) => None,
        None => page_after(handler, before.browser, &before.ids).await,
    };
    let Some(page) = page else {
        return unwatched(handler, &before, opened, result).await;
    };
    let (reacted, interruption) = reaction(handler, &before, &page, &result).await;
    // Its page gone (Chrome's `Inspector.detached`): the tab may be closing,
    // which the browser reports a moment later (ISSUE-90).
    let gone = before.page.dialog.lock().await.crashed;
    let (opened, untracked) = tab_notes(handler, &before).await;
    let (downloads, begun) = &before.downloads;
    let started = crate::handler::downloads::wait_ended(downloads, *begun, ACTION_WAIT).await;
    let downloaded = crate::handler::downloads::action_note(&started);
    let page_notes = before.page.notes().await;
    let closed = closed_after(handler, &before, gone).await;
    let notes = [reacted, opened, untracked, closed, downloaded];
    let notes = notes.into_iter().flatten();
    append_notes(&mut result, interruption, notes.chain(page_notes));
    result
}

/// The notes for the tabs an action opened, and those the instance could
/// not track; the agent's tab is brought back to the front when there are
/// any (the browser shows the new tab).
async fn tab_notes(
    handler: &McpHandler,
    before: &NetworkBefore,
) -> (Option<String>, Option<String>) {
    let opened = tabs_opened(handler, before.browser, &before.ids, &before.tabs).await;
    let untracked = untracked_now(handler, before.browser, &before.ids).await;
    let untracked = untracked_note(before.untracked, untracked);
    if !opened.is_empty() || untracked.is_some() {
        front_active(handler, before.browser, &before.ids).await;
    }
    (opened_note(&opened), untracked)
}

/// `result` of an input action whose page was not watched: it no longer
/// answers (the tab may have closed itself, ISSUE-90), or a dialog it
/// `opened`, or a pause, blocks it (that tab did not close; what does is noted
/// unless `result` tells it). The dialog is read again when none was seen: the
/// one that keeps the page from answering reaches the tab's state on
/// another task, and may have since the first read (a tab taken for
/// closing was waited for, 2 s). The tabs it opened are noted all the same.
async fn unwatched(
    handler: &McpHandler,
    before: &NetworkBefore,
    opened: Option<crate::handler::interruption::Interruption>,
    mut result: CallToolResult,
) -> CallToolResult {
    let opened = match opened {
        Some(opened) => Some(opened),
        None => before.page.dialog_since().await,
    };
    let (tabs, untracked) = tab_notes(handler, before).await;
    let closed = closed_after(handler, before, opened.is_none()).await;
    let blocked = match opened {
        Some(opened) => Some(opened),
        None => {
            let paused = paused_at(handler, before.browser, &before.ids).await;
            paused.map(|Paused(at)| crate::handler::interruption::Interruption::Paused(at))
        }
    };
    let blocked = blocked.and_then(|blocked| untold(blocked, &result));
    let notes = [tabs, untracked, closed].into_iter().flatten();
    append_notes(&mut result, blocked, notes);
    result
}

/// How the page reacted to the action (its note: where the tab goes, when it
/// is on its way to another page), and what interrupted it while it settled,
/// if anything: also a dialog that opened before the watch listened, unless
/// `reply` tells it.
async fn reaction(
    handler: &McpHandler,
    before: &NetworkBefore,
    page: &settle::Page,
    reply: &CallToolResult,
) -> (
    Option<String>,
    Option<crate::handler::interruption::Interruption>,
) {
    let watched = settle::settle(page, &before.network, &before.known);
    match unless_blocked(handler, before, page, watched).await {
        Ok(reaction) => {
            // The watch reads the page from the server, which a paused page
            // still answers (ISSUE-65: a handler pausing after an `await`
            // went unnoted): a pause it ended in is the action's.
            if let Some(Paused(at)) = paused_at(handler, before.browser, &before.ids).await {
                let paused = crate::handler::interruption::Interruption::Paused(at);
                return (None, Some(paused));
            }
            let opened = before.page.dialog_since().await;
            let left = before.page.dialog.lock().await.leaves.clone();
            let note = match left {
                Some(leaving) => Some(leaving.note()),
                None => reaction.and_then(|r| r.note()),
            };
            (note, opened.and_then(|dialog| untold(dialog, reply)))
        }
        // A tab that closed is noted with the tabs closed (ISSUE-90).
        Err(crate::handler::interruption::Interruption::Closed) => (None, None),
        Err(interruption) => (None, Some(interruption)),
    }
}

/// Appends to the first text of `result` what interrupted the action, if
/// anything, then one line per note.
fn append_notes(
    result: &mut CallToolResult,
    interruption: Option<crate::handler::interruption::Interruption>,
    notes: impl Iterator<Item = String>,
) {
    let first_text = result.content.iter_mut().find_map(|block| match block {
        rust_mcp_sdk::schema::ContentBlock::TextContent(text) => Some(text),
        _ => None,
    });
    let Some(text) = first_text else { return };
    if let Some(interruption) = interruption {
        text.text = interruption.appended_to(&text.text);
    }
    for note in notes {
        text.text.push('\n');
        text.text.push_str(&note);
    }
}

/// Runs `watch` (the page settling after an action) unless the page pauses
/// in the debugger or opens a dialog meanwhile, as a handler does after an
/// async step (an `await`, a timer): the blocked page would keep the watch
/// waiting for its limit (ISSUE-65).
async fn unless_blocked<T>(
    handler: &McpHandler,
    before: &NetworkBefore,
    page: &settle::Page,
    watch: impl std::future::Future<Output = T>,
) -> Result<T, crate::handler::interruption::Interruption> {
    match page {
        settle::Page::Chrome(target) => target.race_interruptions("the watch", watch).await,
        settle::Page::Firefox(_) => {
            let target = crate::backend::bidi::tools::target(handler, &before.ids);
            let Some((session, id, tab)) = target.await.ok() else {
                return Ok(watch.await);
            };
            crate::backend::bidi::debugger::race_blockers(&session, &id, &tab.dialog, watch).await
        }
    }
}

/// Where the tab a call addresses is stopped in the debugger, if it is. A
/// target that cannot be resolved is left to the tool, which reports why.
async fn paused_target(
    handler: &McpHandler,
    browser: BrowserKind,
    params: &CallToolRequestParams,
) -> Option<Paused> {
    paused_at(handler, browser, &target_args(params)).await
}

/// Where the tab `ids` address is paused in the debugger, if it is.
pub(super) async fn paused_at(
    handler: &McpHandler,
    browser: BrowserKind,
    ids: &TargetArgs,
) -> Option<Paused> {
    match browser {
        BrowserKind::Chrome => {
            let (instance, tab) = (ids.instance_id.clone(), ids.tab_id.clone());
            let target = super::resolve_target(handler, instance, tab);
            target.await.ok()?.paused().await
        }
        BrowserKind::Firefox => {
            let session = handler.firefox(ids.instance_id.as_deref()).await.ok()?;
            crate::backend::bidi::debugger::paused(&session, ids.tab_id.as_deref()).await
        }
    }
}

fn unknown_tool(name: String) -> CallToolError {
    match RENAMED.iter().find(|(old, _)| *old == name) {
        Some((old, new)) => CallToolError::from_message(format!(
            "Tool '{old}' was renamed to '{new}' in browser-control-mcp."
        )),
        None => CallToolError::unknown_tool(name),
    }
}

/// Refuses an argument the tool's schema does not have: serde ignores
/// unknown fields, so a typo (`tabId`) silently fell back to a default (the
/// active tab) and the call ran on the wrong target.
///
/// The hint names only the arguments tools/list shows: without
/// `allow_cookie_import` the cookie-import ones are hidden there (#111),
/// yet still accepted here, so the tool's own error names the flag.
fn check_arguments(
    tool: &Tool,
    allow_cookie_import: bool,
    params: &CallToolRequestParams,
) -> Result<(), CallToolError> {
    let known: Vec<&str> = tool
        .input_schema
        .properties
        .iter()
        .flat_map(|properties| properties.keys().map(String::as_str))
        .collect();
    let hidden = |name: &&str| {
        !allow_cookie_import && crate::handler::schema_compat::COOKIE_IMPORT_ARGS.contains(name)
    };
    let shown: Vec<&str> = known.iter().copied().filter(|name| !hidden(name)).collect();
    let unknown = params
        .arguments
        .iter()
        .flat_map(|arguments| arguments.keys())
        .find(|key| !known.contains(&key.as_str()));
    let Some(unknown) = unknown else {
        return Ok(());
    };
    let squashed = |name: &str| name.replace('_', "").to_ascii_lowercase();
    let hint = match shown.iter().find(|k| squashed(k) == squashed(unknown)) {
        Some(meant) => format!("did you mean `{meant}`?"),
        None if shown.is_empty() => "it takes no arguments".to_string(),
        None => format!("Valid arguments: {}", shown.join(", ")),
    };
    Err(CallToolError::from_message(format!(
        "Unknown argument `{unknown}` for `{}`; {hint}",
        params.name
    )))
}

fn argument(params: &CallToolRequestParams, key: &str) -> Option<serde_json::Value> {
    params.arguments.as_ref().and_then(|a| a.get(key)).cloned()
}

/// The browser the call addresses: `open_instance`'s `browser` argument (or
/// the default browser), else the instance named by `instance_id`.
fn target_browser(handler: &McpHandler, params: &CallToolRequestParams) -> BrowserKind {
    if params.name == "open_instance" {
        return argument(params, "browser")
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or(handler.default_browser);
    }
    let id = argument(params, "instance_id");
    handler.browser_of(id.as_ref().and_then(|v| v.as_str()))
}

/// Capabilities some optional arguments need on top of the tool's own.
fn argument_needs(params: &CallToolRequestParams) -> impl Iterator<Item = Capability> {
    let cookies = argument(params, "copy_cookies") == Some(serde_json::Value::Bool(true));
    let features = argument(params, "features")
        .and_then(|v| v.as_array().map(|a| !a.is_empty()))
        .unwrap_or(false);
    let ws_only = argument(params, "type_filter")
        .and_then(|v| v.as_str().map(|t| t.eq_ignore_ascii_case("websocket")))
        .unwrap_or(false);
    [
        cookies.then_some(Capability::CookieImport),
        features.then_some(Capability::LaunchFeatures),
        ws_only.then_some(Capability::WebsocketFrames),
    ]
    .into_iter()
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::cdp_domains::own_world::snippet_of;
    use std::collections::BTreeSet;

    fn names(tools: Vec<Tool>) -> BTreeSet<String> {
        tools.into_iter().map(|t| t.name).collect()
    }

    /// ISSUE-14: with --secrets, a value in a tool's result or error comes
    /// back masked, and never reaches the logs.
    #[tokio::test]
    async fn secrets_are_masked_in_outcomes() {
        use crate::handler::cdp_domains::tests::{mock_handler, reply_text, spawn_recording_mock};
        // Given a page whose evaluation answers a secret, then throws it
        let (logs, _guard) = crate::util::log_capture::capture();
        let mock = spawn_recording_mock().await;
        mock.respond_with("Runtime.evaluate", |_| {
            serde_json::json!({"result": {"result": {"type": "string", "value": "pw=hunter22"}}})
        });
        let mut handler = mock_handler(mock.http_port);
        handler.secrets = crate::secrets::Secrets::parse("PASS=hunter22").unwrap();
        // When evaluate_js reads it
        let args = serde_json::json!({"expression": "document.cookie"});
        let reply = call(&handler, params("evaluate_js", args.clone()))
            .await
            .unwrap();
        // Then the reply has the name, not the value
        let text = reply_text(&reply);
        assert!(
            text.contains("pw=<secret:PASS>") && !text.contains("hunter22"),
            "{text}"
        );
        // And an error carrying it is masked too
        mock.respond_with("Runtime.evaluate", |_| {
            serde_json::json!({"result": {"result": {"type": "object"}, "exceptionDetails": {
                "text": "Uncaught", "lineNumber": 0, "columnNumber": 0,
                "exception": {"type": "string", "value": "bad hunter22"}}}})
        });
        let error = call(&handler, params("evaluate_js", args))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("bad <secret:PASS>"), "{error}");
        // And the value never reached the logs
        assert!(!logs.text().contains("hunter22"));
    }

    /// A page's answer to an evaluation: the settle snippet sees
    /// `mutations`; the click snippet finds the element at (10, 20).
    fn page_reacting(params: &serde_json::Value, mutations: u64) -> serde_json::Value {
        let expression = snippet_of(params);
        let value = if expression.contains("MutationObserver") {
            serde_json::json!(true)
        } else if expression == settle::READ {
            serde_json::json!({"mutations": mutations, "quiet_ms": 1000.0})
        } else {
            serde_json::json!({"status": "ok", "x": 10, "y": 20})
        };
        serde_json::json!({"result": {"result": {"type": "object", "value": value}}})
    }

    /// ISSUE-90: the tabs that were there before an action and are gone
    /// are found, and the active tab named (Firefox instance, tab-1 open).
    #[tokio::test]
    async fn tabs_gone_since_an_action_are_found() {
        use crate::backend::bidi::test_support as ts;
        let mock = bidi_browser_lite::test_support::MockFirefox::start(false)
            .await
            .unwrap();
        let handler = ts::handler(&mock);
        let session = handler.firefox(None).await.unwrap();
        session.tab(None).await.unwrap();
        let ids = TargetArgs::default();
        let before: HashSet<String> = ["tab-1", "tab-9"].map(String::from).into();
        let closed = tabs_closed(&handler, BrowserKind::Firefox, &ids, &before).await;
        assert_eq!(closed, ["tab-9"]);
        let active = active_tab(&handler, BrowserKind::Firefox, &ids).await;
        assert_eq!(active.as_deref(), Some("tab-1"));
        ts::stop(&handler).await;
    }

    /// ISSUE-95: an input action during which the page opened a tab the
    /// instance could not track (at its cap) says so and how to free room.
    #[test]
    fn untracked_tabs_are_noted() {
        let one = untracked_note(3, 4).unwrap();
        assert!(one.contains("opened a tab that is not tracked"), "{one}");
        assert!(one.contains("close_tab"), "{one}");
        let two = untracked_note(3, 5).unwrap();
        assert!(two.contains("opened 2 tabs that are not tracked"), "{two}");
        assert_eq!(untracked_note(3, 3), None);
    }

    /// ISSUE-90: an input action during which tabs closed says so, naming
    /// the tab now active.
    #[test]
    fn closed_tabs_are_noted() {
        // ISSUE-90: a tab the action closed is named, with the active one
        let one = closed_note(&["tab-2".to_string()], Some("tab-1"));
        assert_eq!(
            one.as_deref(),
            Some(
                "Tab tab-2 closed during the action (a page that closes itself); the active tab is now tab-1."
            )
        );
        let two = closed_note(&["tab-2".to_string(), "tab-3".to_string()], None);
        assert_eq!(
            two.as_deref(),
            Some("Tabs tab-2, tab-3 closed during the action.")
        );
        assert_eq!(closed_note(&[], Some("tab-1")), None);
    }

    /// ISSUE-97: pages that were open when the server attached, registered
    /// while an action ran, are not tabs the action opened; a page Chrome
    /// created since is.
    #[test]
    fn pages_already_open_are_not_opened_by_an_action() {
        let before: HashSet<String> = ["tab-1".to_string()].into();
        let there: HashSet<String> = ["T-old".to_string()].into();
        let tab = |id: &str, target: &str| KnownTab {
            id: id.into(),
            target: Some(target.into()),
            url: String::new(),
        };
        let now = vec![
            tab("tab-1", "T-1"),
            tab("tab-2", "T-old"),
            tab("tab-3", "T-new"),
        ];
        let opened: Vec<String> = opened_tabs(&before, &there, now)
            .into_iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(opened, ["tab-3"]);
    }

    /// ISSUE-41: an input action that opened tabs says so, naming each
    /// with its URL (none while it is still blank) and how to act in it.
    #[test]
    fn opened_tabs_are_noted() {
        let before: HashSet<String> = ["tab-1".to_string()].into();
        let tab = |id: &str, url: &str| KnownTab {
            id: id.into(),
            target: None,
            url: url.into(),
        };
        let named = |tabs: Vec<KnownTab>| -> Vec<(String, String)> {
            opened_tabs(&before, &HashSet::new(), tabs)
                .into_iter()
                .map(|t| (t.id, t.url))
                .collect()
        };
        let opened = named(vec![
            tab("tab-1", "http://a/"),
            tab("tab-2", "http://a/b.html"),
        ]);
        assert_eq!(
            opened_note(&opened).as_deref(),
            Some(
                "The action opened tab tab-2 (http://a/b.html): call switch_tab with its tab_id to act in it."
            )
        );
        let two = named(vec![tab("tab-3", "about:blank"), tab("tab-4", "")]);
        assert_eq!(
            opened_note(&two).as_deref(),
            Some(
                "The action opened tabs tab-3, tab-4: call switch_tab with a tab_id to act in one."
            )
        );
        assert_eq!(opened_note(&named(Vec::new())), None);
    }

    /// ISSUE-81: an action that opened a file chooser, or changed the URL
    /// without loading a page, says so.
    #[test]
    fn page_event_notes() {
        assert_eq!(
            chooser_note(1, true).as_deref(),
            Some(
                "The action opened a file chooser (several files allowed): set its files with upload_file on the file input."
            )
        );
        assert_eq!(
            chooser_note(1, false).as_deref(),
            Some(
                "The action opened a file chooser: set its files with upload_file on the file input."
            )
        );
        assert_eq!(chooser_note(0, true), None);
        assert_eq!(
            moved_note(1, Some("http://a/pushed")).as_deref(),
            Some(
                "The URL changed to http://a/pushed without loading a new page (history API or #fragment)."
            )
        );
        assert_eq!(moved_note(0, Some("http://a/")), None);
    }

    /// #210: an action during which the page raised uncaught errors says
    /// how many, quoting the newest (at most 3) still logged; none adds
    /// nothing.
    #[test]
    fn uncaught_error_notes() {
        let lines = |texts: &[&str]| texts.iter().map(|t| t.to_string()).collect::<Vec<_>>();
        assert_eq!(uncaught_note(0, &[]), None);
        assert_eq!(
            uncaught_note(1, &lines(&["Uncaught TypeError: x is undefined"])).as_deref(),
            Some(
                "The page raised 1 uncaught error(s) while the action ran: Uncaught TypeError: x is undefined (see get_console_logs)."
            )
        );
        let newest = lines(&[
            "Uncaught Error: c",
            "Uncaught Error: d",
            "Uncaught Error: e",
        ]);
        assert_eq!(
            uncaught_note(5, &newest).as_deref(),
            Some(
                "The page raised 5 uncaught error(s) while the action ran, the 3 newest: Uncaught Error: c; Uncaught Error: d; Uncaught Error: e (see get_console_logs)."
            )
        );
        // A navigation cleared them: only the count
        assert_eq!(
            uncaught_note(2, &[]).as_deref(),
            Some(
                "The page raised 2 uncaught error(s) while the action ran (see get_console_logs)."
            )
        );
    }

    /// #210 (Chrome): a click whose handler throws says so in its reply,
    /// after how the page reacted, the error's first line quoted.
    #[tokio::test]
    async fn input_actions_note_the_uncaught_errors_raised() {
        use crate::handler::cdp_domains::tests::{mock_handler, reply_text, spawn_recording_mock};
        // Given a page whose click handler throws once it is watched
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let log = session.log_state(None).unwrap();
        mock.respond_with("Runtime.evaluate", move |params| {
            let watching = params["expression"]
                .to_string()
                .contains("MutationObserver");
            if let (true, Ok(mut log)) = (watching, log.try_lock()) {
                log.push_message(cdp_domains::log::ConsoleMessage {
                    source: "exception".into(),
                    level: "error".into(),
                    text: "TypeError: cart is undefined\n    at buy (http://a/cart.js:3:5)".into(),
                    uncaught: true,
                    ..Default::default()
                });
            }
            page_reacting(params, 3)
        });
        // When the element is clicked
        let args = serde_json::json!({"selector": "#b"});
        let reply = call(&handler, params("click_element", args)).await.unwrap();
        // Then the reply ends with the error, quoted
        let text = reply_text(&reply);
        assert!(
            text.ends_with("\nThe page raised 1 uncaught error(s) while the action ran: Uncaught TypeError: cart is undefined (see get_console_logs)."),
            "{text}"
        );
        assert!(text.contains("The page reacted"), "{text}");
    }

    /// #417 (Chrome): a click whose handler opens a tab, then a dialog,
    /// names both, and the active tab is back in front (the tab opened went
    /// unnamed, and stayed there).
    #[tokio::test]
    async fn a_tab_opened_before_a_dialog_is_noted() {
        use crate::handler::cdp_domains::tests::reply_text;
        use crate::handler::chrome_instance::tab_lifecycle::tests::{activated, two_tabs};
        use crate::handler::chrome_instance::tab_registry::NewTab;
        // Given tab-1 and the active tab-2, whose button opens tab-3 and an alert
        let (mock, handler, browser) = two_tabs().await;
        let session = handler.session(None).await.unwrap();
        mock.respond_with("Runtime.evaluate", |params| page_reacting(params, 0));
        let dialog = session.dialog_state(Some("tab-2".into())).unwrap();
        let tab = std::sync::Mutex::new(Some(browser.attach("T-page-3").await.unwrap()));
        mock.respond_with("Input.dispatchMouseEvent", move |params| {
            let tab = tab
                .lock()
                .unwrap()
                .take_if(|_| params["type"] == "mouseReleased");
            if let (Some(tab), Ok(mut dialog)) = (tab, dialog.try_lock()) {
                let mut tabs = crate::util::sync::write(&session.tabs);
                let info = NewTab::new(None, "http://a/new");
                tabs.register_tab(tab, info, false).unwrap();
                let alert = serde_json::json!({"type": "alert", "message": "done"});
                dialog.open = Some(crate::handler::dialogs::OpenDialog::from_chrome(&alert));
            }
            serde_json::json!({"result": {}})
        });
        // When it is clicked
        let args = serde_json::json!({"selector": "#b"});
        let reply = call(&handler, params("click_element", args)).await.unwrap();
        // Then the reply names the dialog and the tab, and tab-2 is in front
        let text = reply_text(&reply);
        assert!(
            text.contains("JavaScript alert dialog (\"done\")"),
            "{text}"
        );
        assert!(
            text.ends_with("\nThe action opened tab tab-3 (http://a/new): call switch_tab with its tab_id to act in it."),
            "{text}"
        );
        assert_eq!(activated(mock), ["T-page-2"]);
    }

    /// ISSUE-77 (Chrome): a click that downloads a file says where the
    /// file went (it only said the page reacted).
    #[tokio::test]
    async fn input_actions_name_their_downloads() {
        use crate::handler::cdp_domains::tests::{mock_handler, reply_text, spawn_recording_mock};
        use crate::handler::downloads::{Download, DownloadStatus};
        // Given a link whose click downloads data.csv while the page settles
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let downloads = session.downloads.clone();
        mock.respond_with("Runtime.evaluate", move |params| {
            let watching = params["expression"]
                .to_string()
                .contains("MutationObserver");
            if let (true, Ok(mut state)) = (watching, downloads.try_lock()) {
                let mut download = Download::begun("g1", "http://a/download", "data.csv", None);
                download.state = DownloadStatus::Completed;
                download.path = Some(std::path::PathBuf::from("/dl/data.csv"));
                download.received_bytes = Some(8);
                state.begin(download);
            }
            page_reacting(params, 0)
        });
        // When it is clicked
        let args = serde_json::json!({"selector": "#dl"});
        let reply = call(&handler, params("click_element", args)).await.unwrap();
        // Then the reply names the file
        let text = reply_text(&reply);
        let path = std::path::Path::new("/dl/data.csv").display();
        assert!(
            text.ends_with(&format!(
                "\nThe action downloaded data.csv (8 bytes) to {path}."
            )),
            "{text}"
        );
    }

    /// ISSUE-21: after an input action the page is watched until it
    /// settles (the server reads the page's count of changes), and the
    /// reply says how it reacted; an action nothing reacts to keeps its
    /// reply.
    #[tokio::test]
    async fn input_actions_wait_for_the_page_to_settle() {
        use crate::handler::cdp_domains::tests::{mock_handler, reply_text, spawn_recording_mock};
        for mutations in [3, 0] {
            // Given a page whose DOM changes (or not) after the click
            let mock = spawn_recording_mock().await;
            mock.respond_with("Runtime.evaluate", move |params| {
                page_reacting(params, mutations)
            });
            let handler = mock_handler(mock.http_port);
            // When the element is clicked
            let args = serde_json::json!({"selector": "#b"});
            let reply = call(&handler, params("click_element", args)).await.unwrap();
            // Then the page was watched once, and read without awaiting
            // anything of the page (its timers wait 1 s in the background)
            let evaluated = mock.commands_named("Runtime.evaluate");
            let expression =
                |c: &&cdp_browser_lite::test_support::mock_devtools::RecordedCommand| {
                    snippet_of(&c.params).to_string()
                };
            let watched = evaluated.iter().filter(|c| expression(c) == settle::WATCH);
            let read = evaluated.iter().filter(|c| expression(c) == settle::READ);
            // (twice: at once, and once QUIET passed since the watch began, or only then
            // on a busy machine)
            assert_eq!(watched.count(), 1);
            assert!(matches!(read.count(), 1 | 2));
            assert!(evaluated.iter().all(|c| c.params["awaitPromise"] != true));
            // And the reply says how the page reacted, only when it did
            let text = reply_text(&reply);
            assert!(
                text.starts_with("Successfully clicked on element '#b'"),
                "{text}"
            );
            let noted = text.contains(
                "
The page reacted (the DOM changed) and settled after ",
            );
            assert_eq!(noted, mutations > 0, "{text}");
        }
    }

    /// #254 (Chrome): input actions sent at once act one after another:
    /// each click's press and release come before the next click's press,
    /// so the page gets every click the calls answered.
    #[tokio::test]
    async fn input_actions_sent_at_once_act_one_after_another() {
        use crate::handler::cdp_domains::tests::{mock_handler, spawn_recording_mock};
        // Given a page with a button
        let mock = spawn_recording_mock().await;
        mock.respond_with("Runtime.evaluate", |params| page_reacting(params, 0));
        let handler = mock_handler(mock.http_port);
        // When three clicks are sent at once
        let click = || {
            call(
                &handler,
                params("click_element", serde_json::json!({"selector": "#b"})),
            )
        };
        let (a, b, c) = tokio::join!(click(), click(), click());
        assert!(a.is_ok() && b.is_ok() && c.is_ok());
        // Then each press is followed by its release before the next press
        let buttons: Vec<String> = mock
            .commands_named("Input.dispatchMouseEvent")
            .iter()
            .filter_map(|c| c.params["type"].as_str().map(str::to_string))
            .filter(|kind| kind != "mouseMoved")
            .collect();
        assert_eq!(buttons, ["mousePressed", "mouseReleased"].repeat(3));
    }

    /// #324 (Chrome): input actions sent at once run in the order the
    /// transport read them, whatever order their calls start in (each
    /// request runs in a task of its own), and the stamp is no argument of
    /// the tool.
    #[tokio::test]
    async fn input_actions_run_in_the_order_they_were_read() {
        use crate::handler::cdp_domains::tests::{mock_handler, spawn_recording_mock};
        use rust_mcp_sdk::schema::{ClientJsonrpcRequest, ClientMessage};
        // Given a page with buttons, and three clicks the transport read in order
        let mock = spawn_recording_mock().await;
        mock.respond_with("Runtime.evaluate", |params| page_reacting(params, 0));
        let handler = mock_handler(mock.http_port);
        let mut read = Vec::new();
        for i in 0..3 {
            let mut message: ClientMessage = serde_json::from_value(serde_json::json!({
                "jsonrpc": "2.0", "id": i, "method": "tools/call",
                "params": {"name": "click_element", "arguments": {"selector": format!("#b{i}")}}}))
            .unwrap();
            handler.arrivals.stamp(&mut message);
            let ClientMessage::Request(ClientJsonrpcRequest::CallToolRequest(request)) = message
            else {
                panic!("not a tools/call");
            };
            read.push(request.params);
        }
        // When their calls start last first
        let calls = read.into_iter().rev().map(|p| call(&handler, p));
        let replies = futures_util::future::join_all(calls).await;
        // Then each succeeded, and the page got them in the order they came
        assert!(replies.iter().all(Result::is_ok), "{replies:?}");
        let mut clicked: Vec<usize> = Vec::new();
        for command in mock.commands_named("Runtime.evaluate") {
            let expression = command.params["expression"].as_str().unwrap_or_default();
            let button = (0..3).find(|i| expression.contains(&format!("#b{i}")));
            if let Some(button) = button.filter(|b| clicked.last() != Some(b)) {
                clicked.push(button);
            }
        }
        assert_eq!(clicked, [0, 1, 2]);
    }

    /// #298 (Chrome): an input action on a hidden page (a tab in the
    /// background) shows the page to itself while it runs, then hides it
    /// again: Chrome holds a mouse move until the page draws, which a
    /// hidden page never does (the move answered after 5 s). A shown page
    /// without the focus is focused the same way (its focus handlers ran
    /// between the first keys); a focused page is left as it is.
    #[tokio::test]
    async fn input_on_a_hidden_page_shows_it_while_it_runs() {
        use crate::handler::cdp_domains::tests::{mock_handler, spawn_recording_mock};
        for state in ["hidden", "unfocused", "focused"] {
            // Given a page in that state, with a button
            let mock = spawn_recording_mock().await;
            mock.respond_with("Runtime.evaluate", move |params| {
                match snippet_of(params) == cdp_domains::input::background::PAGE_STATE {
                    true => serde_json::json!({"result": {"result": {"type": "string", "value": state}}}),
                    false => page_reacting(params, 0),
                }
            });
            let handler = mock_handler(mock.http_port);
            // When the button is clicked
            let args = serde_json::json!({"selector": "#b"});
            call(&handler, params("click_element", args)).await.unwrap();
            // Then a hidden page was shown before the mouse moved, and
            // hidden again once it settled (sent without waiting, #305)
            let shown = || mock.commands_named("Emulation.setFocusEmulationEnabled");
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
            while state != "focused" && shown().len() < 2 && tokio::time::Instant::now() < deadline
            {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            let sent: Vec<String> = mock
                .commands()
                .into_iter()
                .filter_map(|c| match c.method.as_str() {
                    "Emulation.setFocusEmulationEnabled" => {
                        Some(format!("shown {}", c.params["enabled"]))
                    }
                    "Input.dispatchMouseEvent" => c.params["type"].as_str().map(str::to_string),
                    "Runtime.evaluate"
                        if c.params["expression"]
                            .to_string()
                            .contains("MutationObserver") =>
                    {
                        Some("watched".to_string())
                    }
                    _ => None,
                })
                .collect();
            let input = ["mouseMoved", "mousePressed", "mouseReleased", "watched"];
            let wanted: Vec<&str> = match state {
                "hidden" | "unfocused" => ["shown true"]
                    .into_iter()
                    .chain(input)
                    .chain(["shown false"])
                    .collect(),
                _ => input.to_vec(),
            };
            assert_eq!(sent, wanted, "{state}");
        }
    }

    /// A call that failed because the browser did not answer a command in
    /// time says why when the server knows (a dialog a page's timer opened
    /// after the tool started, a crash): the timeout named a protocol
    /// command and nothing to do. Any other error is left as it is.
    #[tokio::test]
    async fn an_unanswered_command_says_what_blocks_the_tab() {
        use crate::handler::cdp_domains::tests::{mock_handler, spawn_recording_mock};
        let failed = |text: &str| Err::<CallToolResult, _>(CallToolError::from_message(text));
        // Given errors of both protocols' timeouts, and others
        let cdp = "CDP Error: Command Runtime.evaluate timed out after 10s";
        let bidi = "Firefox (BiDi) protocol error in script.evaluate: Command script.evaluate timed out after 10s";
        assert_eq!(unanswered(failed(cdp)).err().as_deref(), Some(cdp));
        assert_eq!(unanswered(failed(bidi)).err().as_deref(), Some(bidi));
        assert!(unanswered(failed("Element not found for selector: #a")).is_ok());
        assert!(unanswered(failed("Timed out after 3002 ms waiting for the text")).is_ok());
        // Given a Chrome tab nothing blocks, Then nothing is added
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        session.target(None).await.unwrap();
        let ids = TargetArgs::default();
        assert_eq!(tab_blocker(&handler, BrowserKind::Chrome, &ids).await, None);
        // When a dialog is open on it, Then it is named, with what to do
        let alert = serde_json::json!({"type": "alert", "message": "late"});
        let dialog = session.dialog_state(None).unwrap();
        dialog.lock().await.open = Some(crate::handler::dialogs::OpenDialog::from_chrome(&alert));
        let why = tab_blocker(&handler, BrowserKind::Chrome, &ids)
            .await
            .unwrap();
        assert!(
            why.starts_with("A JavaScript alert dialog is open on this tab (\"late\") and blocks the page. Call 'handle_dialog'"),
            "{why}"
        );
        // And a crashed page says to load it again
        *dialog.lock().await = crate::handler::dialogs::DialogState {
            crashed: true,
            ..Default::default()
        };
        let why = tab_blocker(&handler, BrowserKind::Chrome, &ids)
            .await
            .unwrap();
        assert_eq!(why, crate::handler::interruption::PAGE_CRASHED);
    }

    /// What kind of evaluation a recorded command is, for the order tests.
    fn step_of(
        command: &cdp_browser_lite::test_support::mock_devtools::RecordedCommand,
    ) -> Option<&'static str> {
        let expression = command.params["expression"].to_string();
        match command.method.as_str() {
            "Input.dispatchMouseEvent" => Some("mouse"),
            "Runtime.evaluate" if expression.contains("outline-read") => Some("outline"),
            "Runtime.evaluate" if expression.contains("MutationObserver") => Some("watch"),
            _ => None,
        }
    }

    /// #312 (Chrome): a click that asks for the changes reads the outline
    /// before the mouse moves and once the page settled, and its reply
    /// lists the lines that differ after its own notes; a click that does
    /// not ask reads no outline.
    #[tokio::test]
    async fn a_click_asking_for_the_changes_lists_them() {
        use crate::handler::cdp_domains::tests::{mock_handler, reply_text, spawn_recording_mock};
        // Given a page whose outline gains a menu between two reads
        let mock = spawn_recording_mock().await;
        let reads = std::sync::atomic::AtomicUsize::new(0);
        mock.respond_with("Runtime.evaluate", move |params| {
            if !params["expression"].to_string().contains("outline-read") {
                return page_reacting(params, 1);
            }
            let read = reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut lines = vec!["- button \"Menu\" [ref=e1]"];
            lines.extend((read % 2 == 1).then_some("- menu \"Options\" [ref=e2]"));
            let value =
                serde_json::json!({"same": true, "lines": lines, "truncated": false, "refs": 2});
            serde_json::json!({"result": {"result": {"type": "object", "value": value}}})
        });
        let handler = mock_handler(mock.http_port);
        // When it is clicked asking for the changes
        let args = serde_json::json!({"selector": "#b", "report_changes": true});
        let reply = call(&handler, params("click_element", args)).await.unwrap();
        // Then the reply ends with the new line, after the page's reaction
        let text = reply_text(&reply);
        assert!(
            text.ends_with("Outline changes observed during this call (+ new, - gone):\n+ - menu \"Options\" [ref=e2]"),
            "{text}"
        );
        assert!(text.contains("The page reacted"), "{text}");
        // And the outline was read before the mouse moved and after the watch
        let steps: Vec<&str> = mock.commands().iter().filter_map(step_of).collect();
        assert_eq!(steps.first(), Some(&"outline"), "{steps:?}");
        assert_eq!(&steps[steps.len() - 2..], ["watch", "outline"], "{steps:?}");
        // And a click that does not ask reads none
        mock.clear_commands();
        let plain = serde_json::json!({"selector": "#b"});
        let reply = call(&handler, params("click_element", plain))
            .await
            .unwrap();
        assert!(!reply_text(&reply).contains("Outline changes"));
        let steps: Vec<&str> = mock.commands().iter().filter_map(step_of).collect();
        assert!(!steps.contains(&"outline"), "{steps:?}");
    }

    /// The pause of a Chrome tab at cart.js:3, as its debugger state keeps it.
    fn paused_at_cart(debugger: &mut crate::handler::DebuggerState) {
        debugger.paused_call_frame_id = Some("f1".into());
        debugger.paused_at = Some(debugging::PauseLocation {
            url: Some("http://a/cart.js".into()),
            script_id: None,
            line: 3,
            column: 2,
        });
    }

    /// A page's answers to a click that asks for the changes, whose outlines read
    /// alike but for number `pausing` (from 0): it pauses the page at cart.js:3.
    fn pausing_at_outline(
        pausing: usize,
        state: Arc<Mutex<crate::handler::DebuggerState>>,
    ) -> impl Fn(&serde_json::Value) -> serde_json::Value {
        use serde_json::json;
        let reads = std::sync::atomic::AtomicUsize::new(0);
        move |params| {
            if !params["expression"].to_string().contains("outline-read") {
                return page_reacting(params, 0);
            }
            let read = reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            match state.try_lock() {
                Ok(mut debugger) if read == pausing => {
                    paused_at_cart(&mut debugger);
                    json!({"error": {"code": -32000, "message": "held"}})
                }
                _ => {
                    let value = json!({"same": true, "lines": [], "truncated": false});
                    json!({"result": {"result": {"type": "object", "value": value}}})
                }
            }
        }
    }

    /// #463 (Chrome): the outline read before a click runs the page's own code (a
    /// getter of a custom element's class). When that pauses the page, the click is
    /// not sent, which Chrome would drop, and the reply names the pause; when the
    /// read after the click pauses it, the click is told as done, and the pause named.
    #[tokio::test]
    async fn a_pause_an_outline_meets_is_named() {
        use crate::handler::cdp_domains::tests::{mock_handler, reply_text, spawn_recording_mock};
        let at = "The page paused in the debugger at http://a/cart.js line 3, column 2 (0-based)";
        let before = format!(
            "{at} before the action: click_element did nothing. Inspect the paused frame with evaluate_on_call_frame, continue with resume or step_over, and call it again: without report_changes if the page paused in code that reading its elements runs (a getter), as it would once more."
        );
        let after = format!(
            "Outline changes observed during this call: not compared. {at}: inspect the paused frame with evaluate_on_call_frame, then continue with resume or step_over."
        );
        for (pausing, sent) in [(0, 0), (1, 3)] {
            // Given a page that the first outline, or the second, pauses
            let mock = spawn_recording_mock().await;
            let handler = mock_handler(mock.http_port);
            let session = handler.session(None).await.unwrap();
            let state = session.debugger_state(None).unwrap();
            mock.respond_with("Runtime.evaluate", pausing_at_outline(pausing, state));
            // When it is clicked asking for the changes
            let args = serde_json::json!({"selector": "#b", "report_changes": true});
            let reply = call(&handler, params("click_element", args)).await;
            // Then the pause is named, and the mouse was used only after a whole read
            let mouse = mock.commands_named("Input.dispatchMouseEvent").len();
            assert_eq!(mouse, sent, "{reply:?}");
            let said = reply.map(|reply| reply_text(&reply));
            match said.map_err(|error| error.to_string()) {
                Err(error) => assert_eq!((pausing, error), (0, before.clone())),
                Ok(text) => {
                    assert!(text.starts_with("Successfully clicked"), "{text}");
                    assert!(text.ends_with(&after), "{text}");
                }
            }
        }
    }

    /// #463 (Firefox): a call whose outline runs code of the page's that pauses it
    /// fails at once, naming the pause. A click was sent: a paused page says that
    /// `<html>` is at every point, so it failed after 1.6 s as if something covered the
    /// element. A snapshot waited 10 s for its answer.
    #[tokio::test]
    async fn a_pause_an_outline_meets_ends_the_call_on_firefox() {
        use crate::backend::bidi::test_support as ts;
        use serde_json::json;
        for (tool, args, says) in [
            (
                "click_element",
                json!({"selector": "#go", "report_changes": true}),
                "before the action: click_element did nothing.",
            ),
            ("snapshot", json!({}), "while running snapshot"),
            (
                "find_in_snapshot",
                json!({"text": "Go"}),
                "while running find_in_snapshot",
            ),
        ] {
            // Given a tab with a breakpoint, in code that the outline runs
            let mock = ts::firefox_with_debugger().await;
            let mut handler = ts::started(&mock).await;
            handler.tool_groups = vec![ToolGroup::Debug];
            let point = json!({"url": "http://a/app.js", "line_number": 0, "column_number": 0});
            let set = call(&handler, params("set_breakpoint", point)).await;
            set.unwrap();
            mock.bidi().clear_commands();
            mock.bidi().stop_replying();
            let paused = async {
                let outline = mock.bidi().wait_for_command("script.evaluate", ts::WAIT);
                let script = outline.await.unwrap().params["expression"].to_string();
                assert!(script.contains(crate::util::outline::ASKER), "{script}");
                mock.rdp().unwrap().pause("breakpoint", None);
            };
            // When a tool that reads the outline is called
            let start = std::time::Instant::now();
            let (reply, ()) = tokio::join!(call(&handler, params(tool, args)), paused);
            // Then it fails at once, naming the pause, and no input was sent
            let (error, took) = (reply.unwrap_err().to_string(), start.elapsed());
            assert!(
                error.starts_with("The page paused in the debugger at ") && error.contains(says),
                "{error}"
            );
            assert!(
                took < std::time::Duration::from_millis(1400),
                "{tool}: {took:?}"
            );
            assert!(
                mock.bidi()
                    .commands_named("input.performActions")
                    .is_empty()
            );
        }
    }

    /// #463: the error of an input tool whose page paused meanwhile names the pause,
    /// once: it may be why it failed.
    #[tokio::test]
    async fn an_error_met_in_a_pause_names_it() {
        use crate::handler::cdp_domains::tests::{mock_handler, spawn_recording_mock};
        // Given a tab, and a tool that failed on it
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        session.target(None).await.unwrap();
        let ids = TargetArgs::default();
        let named =
            |failed: &str| named_pause(&handler, (BrowserKind::Chrome, &ids), failed.to_string());
        // When it runs, Then the error is as it was
        assert_eq!(named("It is covered.").await, "It is covered.");
        // And once it is paused the error names the pause, unless it does
        paused_at_cart(&mut *session.debugger_state(None).unwrap().lock().await);
        let error = named("It is covered.").await;
        let at = "It is covered. The page paused in the debugger at http://a/cart.js line 3, column 2 (0-based): inspect";
        assert!(error.starts_with(at), "{error}");
        assert_eq!(named(&error).await, error);
    }

    /// ISSUE-65 (Chrome): a handler that pauses in the debugger after an
    /// async step (an `await`, a timer), while the page is being watched
    /// to settle, ends the watch at once and the reply notes the pause, as
    /// for a handler that pauses right away.
    #[tokio::test]
    async fn a_pause_while_settling_is_noted_at_once() {
        use crate::handler::cdp_domains::tests::{mock_handler, reply_text, spawn_recording_mock};
        // Given a click that starts a request still loading, whose handler
        // pauses at cart.js:3 once the page is being watched
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let network = session.network_state(None).unwrap();
        mock.respond_with("Runtime.evaluate", move |params| {
            let watching = params["expression"].to_string().contains("MutationObserver");
            if let (true, Ok(mut log)) = (watching, network.try_lock()) {
                let request = crate::handler::NetworkRequest {
                    url: "http://a/api".into(),
                    ..Default::default()
                };
                log.insert_request("r65".into(), request);
                let frame = serde_json::json!({"callFrameId": "f1", "url": "http://a/cart.js", "location": {"scriptId": "35", "lineNumber": 3, "columnNumber": 2}});
                let paused = serde_json::json!({"reason": "other", "callFrames": [frame]});
                mock.emit("Debugger.paused", paused, None);
            }
            page_reacting(params, 0)
        });
        // When the element is clicked
        let start = std::time::Instant::now();
        let args = serde_json::json!({"selector": "#b"});
        let reply = call(&handler, params("click_element", args)).await.unwrap();
        // Then the reply notes the pause, well before the 1 s watch ended
        let text = reply_text(&reply);
        assert!(text.contains("The page paused in the debugger"), "{text}");
        assert!(text.contains("\"paused\": true"), "{text}");
        assert!(start.elapsed() < std::time::Duration::from_millis(900));
    }

    /// ISSUE-65 (Chrome): the watch reads the page from the server, and a
    /// page paused in the debugger still answers its reads: a pause it
    /// ended in is noted, though no pause event raced it (the click on a
    /// handler that paused after an `await` was answered as a plain click).
    #[tokio::test]
    async fn a_pause_the_watch_ended_in_is_noted() {
        use crate::handler::cdp_domains::tests::{mock_handler, reply_text, spawn_recording_mock};
        // Given a click whose page is paused once the watch first read it
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let state = session.debugger_state(None).unwrap();
        mock.respond_with("Runtime.evaluate", move |params| {
            if snippet_of(params) == settle::READ
                && let Ok(mut debugger) = state.try_lock()
            {
                paused_at_cart(&mut debugger);
            }
            page_reacting(params, 0)
        });
        // When the element is clicked
        let args = serde_json::json!({"selector": "#b"});
        let reply = call(&handler, params("click_element", args)).await.unwrap();
        // Then the reply notes where the page paused
        let text = reply_text(&reply);
        assert!(
            text.contains("The page paused in the debugger at http://a/cart.js line 3"),
            "{text}"
        );
    }

    /// tests/differential/leave_matrix.py (Chrome): a dialog that opens
    /// after the click's last command answered, before the page is watched
    /// (a `history.back()` meeting a `beforeunload`), was in the tab's
    /// state but in no reply, and the watch waited for its limit: it is
    /// noted, once, and the blocked page is not watched.
    #[tokio::test]
    async fn a_dialog_opened_before_the_watch_is_noted() {
        use crate::handler::cdp_domains::tests::{mock_handler, reply_text, spawn_recording_mock};
        // Given a click whose release opens a beforeunload the press did
        // not see
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let dialog = session.dialog_state(None).unwrap();
        mock.respond_with("Input.dispatchMouseEvent", move |params| {
            if params["type"] == "mouseReleased"
                && let Ok(mut state) = dialog.try_lock()
            {
                let open = serde_json::json!({"type": "beforeunload", "message": "Leave?"});
                state.open = Some(crate::handler::dialogs::OpenDialog::from_chrome(&open));
            }
            serde_json::json!({})
        });
        mock.respond_with("Runtime.evaluate", |params| page_reacting(params, 0));
        // When the element is clicked
        let start = std::time::Instant::now();
        let args = serde_json::json!({"selector": "#b"});
        let reply = call(&handler, params("click_element", args)).await.unwrap();
        // Then the reply notes the dialog once, and the page was not watched
        let text = reply_text(&reply);
        assert_eq!(text.matches("beforeunload dialog").count(), 1, "{text}");
        assert!(text.contains("\"type\": \"beforeunload\""), "{text}");
        let watched = mock.commands_named("Runtime.evaluate").iter().any(|c| {
            c.params["expression"]
                .to_string()
                .contains("MutationObserver")
        });
        assert!(!watched, "{text}");
        assert!(start.elapsed() < std::time::Duration::from_millis(900));
    }

    /// ISSUE-17: on a page paused in the debugger, the input tools refuse
    /// to run (the page would handle their events only after `resume`),
    /// naming the pause; nothing is sent to the page.
    #[tokio::test]
    async fn input_tools_refuse_to_run_while_paused() {
        use crate::handler::cdp_domains::debugger::process_debugger_event;
        use crate::handler::cdp_domains::tests::{make_event, mock_handler, spawn_recording_mock};
        // Given a Chrome tab paused in http://a/cart.js
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let state = session.debugger_state(None).unwrap();
        let parsed = serde_json::json!({"scriptId": "35", "hash": "h", "url": "http://a/cart.js"});
        process_debugger_event(&make_event("Debugger.scriptParsed", parsed), &state).await;
        state.lock().await.breakpoints.add(
            crate::handler::cdp_domains::debugger::frames::ChromeBreakpoint::on_tab(
                "1:3:0:http://a/cart.js",
            ),
        );
        let frame = serde_json::json!({"callFrameId": "f1", "url": "", "location": {"scriptId": "35", "lineNumber": 3, "columnNumber": 2}});
        let paused = serde_json::json!({"reason": "other", "callFrames": [frame]});
        process_debugger_event(&make_event("Debugger.paused", paused), &state).await;
        // When each input tool runs
        let field = serde_json::json!({"selector": "#n", "value": "x"});
        for (name, arguments) in [
            ("click_element", serde_json::json!({"selector": "#b"})),
            ("hover", serde_json::json!({"selector": "#b"})),
            (
                "fill_input",
                serde_json::json!({"selector": "#n", "text": "x"}),
            ),
            ("fill_form", serde_json::json!({"fields": [field]})),
            ("press_key", serde_json::json!({"key": "Enter"})),
        ] {
            let error = call(&handler, params(name, arguments)).await.unwrap_err();
            // Then it fails naming the pause and the tool
            let message = error.to_string();
            assert!(
                message.contains("paused in the debugger at http://a/cart.js line 3")
                    && message.contains(name),
                "{message}"
            );
        }
        // And nothing reached the page (only the session's setup)
        let sent: Vec<String> = mock.commands().into_iter().map(|c| c.method).collect();
        let acts = |m: &String| {
            m.starts_with("Input.") || m.starts_with("DOM.") || m == "Runtime.evaluate"
        };
        assert!(!sent.iter().any(acts), "{sent:?}");
    }

    /// RFC-03: Listing and calling use the same tool table.
    #[tokio::test]
    async fn disabled_tools_are_neither_listed_nor_callable() {
        // Given a handler without --proxy-server and without --enable-webmcp
        let handler = McpHandler::new_test();
        // Then the gated tools are not listed
        let listed = names(listed_tools(&handler));
        assert!(!listed.contains("enable_proxy_auth"));
        assert!(!listed.iter().any(|n| n.starts_with("webmcp_")));
        // And calling one fails naming the missing flag
        let params: CallToolRequestParams = serde_json::from_value(
            serde_json::json!({"name": "enable_proxy_auth", "arguments": {}}),
        )
        .unwrap();
        let message = format!("{:?}", call(&handler, params).await.err().unwrap());
        assert!(message.contains("--proxy-server"), "{message}");
    }

    /// TOOLS-01: opt-in groups are neither listed nor callable until
    /// `--tool-groups` names them (or `all`); the error names the flag.
    #[tokio::test]
    async fn tool_groups_are_opt_in() {
        // Given a handler without tool groups
        let mut handler = McpHandler::new_test();
        let listed = names(listed_tools(&handler));
        // Then no group's tool is listed, and calling one names its group
        for name in [
            "cookies",
            "web_storage",
            "upload_file",
            "send_cdp_command",
            "get_custom_events",
            "get_performance_metrics",
            "profile_page_performance",
            "audit_page",
            "emulate",
            "send_bidi_command",
            "send_rdp_request",
            "set_breakpoint",
            "call_stack",
        ] {
            assert!(!listed.contains(name), "{name} listed by default");
        }
        assert!(listed.contains("snapshot") && listed.contains("evaluate_js"));
        let message = format!(
            "{:?}",
            call(
                &handler,
                params("cookies", serde_json::json!({"action": "get"}))
            )
            .await
            .err()
            .unwrap()
        );
        assert!(message.contains("--tool-groups storage"), "{message}");
        let line = serde_json::json!({"url": "a.js", "line_number": 1});
        let refused = call(&handler, params("set_breakpoint", line)).await.err();
        let message = format!("{refused:?}");
        assert!(message.contains("--tool-groups debug"), "{message}");
        // When one group is enabled, only its tools are added
        handler.tool_groups = vec![ToolGroup::Storage];
        let with_storage = names(listed_tools(&handler));
        assert_eq!(with_storage.len(), listed.len() + 2);
        assert!(with_storage.contains("cookies") && !with_storage.contains("emulate"));
        // The debugger is a group of its own: its 10 tools (resume is always
        // listed, so a page that paused itself can go on)
        assert!(listed.contains("resume"));
        handler.tool_groups = vec![ToolGroup::Debug];
        let with_debug = names(listed_tools(&handler));
        assert_eq!(with_debug.len(), listed.len() + 10);
        assert!(with_debug.contains("set_breakpoint") && with_debug.contains("pause_on_load"));
    }

    /// RFC-04: Every listed tool is callable and every callable tool is listed.
    #[test]
    fn listed_and_callable_tools_match() {
        // Given a handler with every flag enabled
        let mut handler = McpHandler::new_test();
        handler.proxy.proxy_server = Some("http://p:1".into());
        handler.flags.enable_webmcp = true;
        handler.tool_groups = vec![crate::cli::ToolGroup::All];
        // Then the listed names equal the table's names, without duplicates
        let listed = listed_tools(&handler);
        let table_names: Vec<String> = table().iter().map(|e| (e.tool)().name).collect();
        assert_eq!(listed.len(), table_names.len());
        assert_eq!(names(listed), table_names.into_iter().collect());
    }

    /// ISSUE-82: every value a tool's input schema lists in an `enum` (of
    /// an argument or of its array items) is accepted by the tool: strict
    /// tool-calling engines only send those values.
    #[test]
    fn every_schema_enum_value_is_accepted() {
        // Given every tool of the table, with the schema clients are sent
        let mut refused = Vec::new();
        let mut checked = 0;
        for entry in table() {
            let tool =
                crate::handler::schema_compat::normalize_tool_with_options((entry.tool)(), true);
            for (label, arguments) in enum_arguments(&tool) {
                // When an argument takes one of its listed values
                checked += 1;
                // Then it deserializes (a missing required argument is
                // reported only after every given one is read)
                match (entry.parse)(arguments) {
                    Err(e) if !e.starts_with("missing field") => {
                        refused.push(format!("{label}: {e}"))
                    }
                    _ => {}
                }
            }
        }
        assert!(checked > 20, "only {checked} enum values found");
        assert!(refused.is_empty(), "refused: {refused:#?}");
    }

    /// For each value an `enum` of `tool`'s schema lists (of an argument or
    /// of its array items): `tool.argument = value` and the arguments that
    /// give it.
    fn enum_arguments(tool: &Tool) -> Vec<(String, serde_json::Value)> {
        let properties = tool.input_schema.properties.clone().unwrap_or_default();
        let mut out = Vec::new();
        for (name, property) in properties {
            let property = serde_json::Value::Object(property);
            let (values, in_array) = match property["enum"].as_array() {
                Some(values) => (values.clone(), false),
                None => (
                    property["items"]["enum"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default(),
                    true,
                ),
            };
            out.extend(values.into_iter().map(|value| {
                let label = format!("{}.{name} = {value}", tool.name);
                let given = if in_array {
                    serde_json::json!([value])
                } else {
                    value
                };
                (label, serde_json::json!({ name.clone(): given }))
            }));
        }
        out
    }

    fn params(name: &str, arguments: serde_json::Value) -> CallToolRequestParams {
        serde_json::from_value(serde_json::json!({"name": name, "arguments": arguments})).unwrap()
    }

    /// A handler with a registered Firefox instance "ff" (no session behind it:
    /// any dispatch to an implementation would fail with "not found").
    fn handler_with_firefox() -> McpHandler {
        let mut handler = McpHandler::new_test();
        handler.tool_groups = vec![ToolGroup::All];
        let mut desc =
            crate::handler::chrome_instance::registry::InstanceDescriptor::default_instance(
                0,
                vec![],
            );
        desc.id = "ff".into();
        desc.is_default = false;
        desc.browser = BrowserKind::Firefox;
        handler.registry.register_descriptor(desc);
        handler
    }

    async fn error_of(handler: &McpHandler, name: &str, arguments: serde_json::Value) -> String {
        let result = call(handler, params(name, arguments)).await;
        format!("{:?}", result.expect_err("the call must fail"))
    }

    /// AUD-RW-12: an argument the tool does not have fails the call before
    /// anything runs, naming the argument it was probably meant to be (a
    /// `tabId` typo used to run on the active tab).
    #[tokio::test]
    async fn unknown_arguments_are_refused() {
        // Given a handler with no browser
        let handler = McpHandler::new_test();
        // When evaluate_js gets `tabId` instead of `tab_id`
        let error = error_of(
            &handler,
            "evaluate_js",
            serde_json::json!({"expression": "1", "tabId": "tab-2"}),
        )
        .await;
        // Then it fails naming the argument and its likely meaning
        assert!(
            error.contains("Unknown argument `tabId` for `evaluate_js`"),
            "{error}"
        );
        assert!(error.contains("did you mean `tab_id`?"), "{error}");
        // And an argument with no close match lists the valid ones
        let error = error_of(&handler, "list_tabs", serde_json::json!({"verbose": true})).await;
        assert!(error.contains("Valid arguments: instance_id"), "{error}");
        let error = error_of(&handler, "list_instances", serde_json::json!({"all": true})).await;
        assert!(error.contains("it takes no arguments"), "{error}");
    }

    /// #196, #197: mock_route no longer takes `upstream` nor
    /// `remove_headers` (removed in 1.0.0-rc.1): a route answers requests
    /// itself, and an agent that still sends them is told so.
    #[tokio::test]
    async fn mock_route_refuses_the_removed_upstream_arguments() {
        let mut handler = McpHandler::new_test();
        handler.tool_groups = vec![ToolGroup::Network];
        for removed in ["upstream", "remove_headers"] {
            let mut arguments = serde_json::json!({"url_pattern": "*/api/*"});
            arguments[removed] = serde_json::json!(true);
            let error = error_of(&handler, "mock_route", arguments).await;
            let expected = format!("Unknown argument `{removed}` for `mock_route`");
            assert!(error.contains(&expected), "{error}");
        }
    }

    /// AUD-RW-13 (#111): without --allow-cookie-import the hint lists the
    /// arguments tools/list shows, not the hidden cookie-import ones; one
    /// of those still reaches the tool, whose error names the flag.
    #[tokio::test]
    async fn the_hint_lists_only_the_arguments_tools_list_shows() {
        // Given a handler without --allow-cookie-import
        let handler = McpHandler::new_test();
        // When navigate gets an argument it does not have
        let args = serde_json::json!({"url": "about:blank", "foo": 1});
        let error = error_of(&handler, "navigate", args).await;
        // Then the hint lists the arguments tools/list shows
        let listed = "Valid arguments: history, init_script, instance_id, tab_id, url)";
        assert!(error.ends_with(listed), "{error}");
        // And a hidden one is not "unknown": the tool says what enables it
        let args = serde_json::json!({"url": "about:blank", "copy_cookies": true});
        let error = error_of(&handler, "navigate", args).await;
        assert!(error.contains("--allow-cookie-import"), "{error}");
    }

    /// REV-10: once shutdown started, tool calls are refused (a call in
    /// flight would otherwise launch a browser nothing stops).
    #[tokio::test]
    async fn calls_after_shutdown_are_refused() {
        // Given a handler whose browsers were stopped for shutdown
        let handler = McpHandler::new_test();
        handler
            .shutdown_hook()
            .stop_all(std::time::Duration::from_secs(1))
            .await;
        // When a tool is called
        let message = error_of(&handler, "list_instances", serde_json::json!({})).await;
        // Then it is refused
        assert!(message.contains("shutting down"), "{message}");
    }

    /// IDLE-10 (#260): the note of --idle-timeout goes to the instance a
    /// call reaches: the one it names, else the default one for a tool
    /// that takes an instance; a tool that takes none reaches none.
    #[test]
    fn calls_reach_the_instance_they_name_or_the_default_one() {
        let reached = |name: &str, arguments| reached_instance(&params(name, arguments));
        let id = |id: &str| Some(id.to_string());
        assert_eq!(reached("list_tabs", serde_json::json!({})), id("default"));
        let named = serde_json::json!({"instance_id": "b", "tab_id": "tab-1"});
        assert_eq!(reached("evaluate_js", named), id("b"));
        let closed = serde_json::json!({"instance_id": "c"});
        assert_eq!(reached("close_instance", closed), id("c"));
        assert_eq!(reached("list_instances", serde_json::json!({})), None);
        let opened = serde_json::json!({"label": "d"});
        assert_eq!(reached("open_instance", opened), None);
        assert_eq!(reached("no_such_tool", serde_json::json!({})), None);
    }

    /// TOL-01: The tool list has the 0.1.0 names.
    #[test]
    fn tool_list_has_v0_1_names() {
        let mut handler = McpHandler::new_test();
        handler.proxy.proxy_server = Some("http://p:1".into());
        handler.flags.enable_webmcp = true;
        handler.tool_groups = vec![crate::cli::ToolGroup::All];
        let listed = names(listed_tools(&handler));
        assert_eq!(listed.len(), 66);
        assert!(listed.contains("restart_browser") && listed.contains("stop_browser"));
        assert!(!listed.contains("restart_chrome") && !listed.contains("stop_chrome"));
    }

    /// TOL-02: Old tool names are rejected with a hint.
    #[tokio::test]
    async fn old_tool_names_point_to_new_ones() {
        let handler = McpHandler::new_test();
        let message = error_of(&handler, "restart_chrome", serde_json::json!({})).await;
        assert!(
            message.contains("renamed to 'restart_browser'"),
            "{message}"
        );
        let message = error_of(&handler, "stop_chrome", serde_json::json!({})).await;
        assert!(message.contains("renamed to 'stop_browser'"), "{message}");
    }

    /// CAP-02: Every tool declares the capabilities it needs.
    #[test]
    fn every_tool_declares_its_capabilities() {
        let instance_tools = [
            "open_instance",
            "close_instance",
            "list_instances",
            "restart_browser",
            "stop_browser",
        ];
        for entry in table() {
            let name = (entry.tool)().name;
            assert_eq!(
                entry.needs.is_empty(),
                instance_tools.contains(&name.as_str()),
                "{name}"
            );
        }
    }

    /// BKD-03: open_instance creates an instance of the requested browser.
    #[tokio::test]
    async fn open_instance_creates_requested_browser() {
        // Given a Chrome default and a Firefox binary that does not exist
        let mut handler = McpHandler::new_test();
        handler.firefox_spec.firefox.firefox_path = Some("/nonexistent/firefox".into());
        // When open_instance asks for Firefox
        let open = serde_json::json!({"browser": "firefox", "label": "ff"});
        let message = error_of(&handler, "open_instance", open).await;
        // Then the Firefox implementation ran (it failed to launch that
        // binary) and no instance was left behind
        assert!(message.contains("/nonexistent/firefox"), "{message}");
        assert!(handler.registry.get_firefox("ff").is_none());
        // And with "chrome" the instance is a Chrome one under the label
        let open = serde_json::json!({"browser": "chrome", "label": "cc"});
        call(&handler, params("open_instance", open)).await.unwrap();
        assert_eq!(handler.browser_of(Some("cc")), BrowserKind::Chrome);
    }

    /// CAP-03: A tool the browser cannot serve fails with a capability error.
    #[tokio::test]
    async fn unsupported_tool_fails_without_touching_the_browser() {
        // Given an instance backed by Firefox (BiDi)
        let handler = handler_with_firefox();
        // When the agent calls "pause_on_load" on it
        let message = error_of(
            &handler,
            "pause_on_load",
            serde_json::json!({"instance_id": "ff"}),
        )
        .await;
        // Then the error names the tool and the browser, and no implementation ran
        assert!(
            message.contains("`pause_on_load` is not available on Firefox (BiDi)"),
            "{message}"
        );
    }

    /// RDP-01: Debugger tools need the Firefox debugger port.
    #[tokio::test]
    async fn debugger_tools_need_rdp() {
        // Given a Firefox instance started with --no-firefox-debugger
        let mut handler = handler_with_firefox();
        handler.firefox_spec.firefox.no_firefox_debugger = true;
        // When a debugger tool is called on it
        let args =
            serde_json::json!({"instance_id": "ff", "url": "http://x/a.js", "line_number": 0});
        let message = error_of(&handler, "set_breakpoint", args).await;
        // Then the capability error names the missing debugger port
        assert!(message.contains("debugger port"), "{message}");
    }

    /// #378: what a Firefox instance can do follows from how it was
    /// started, not from the default instance: one the server launched has
    /// its debugger, though the default one was attached to without it.
    #[tokio::test]
    async fn a_launched_firefox_has_its_debugger_beside_an_attached_one() {
        use crate::backend::bidi::{launch::FirefoxSpec, session::FirefoxSession};
        use crate::handler::chrome_instance::registry::InstanceDescriptor;
        use Capability::{JsDebugger, RawRdp, WebsocketFrames};
        // Given a default instance attached to a Firefox without a debugger port
        let mut handler = McpHandler::new_test();
        handler.default_browser = BrowserKind::Firefox;
        handler.firefox_spec.firefox.firefox_port = Some(9333);
        handler.firefox(None).await.unwrap();
        // And instances the server launches, as open_instance registers them
        let add = |id: &str, spec: FirefoxSpec| {
            let mut desc = InstanceDescriptor::default_instance(0, Vec::new());
            (desc.id, desc.is_default, desc.browser) = (id.into(), false, BrowserKind::Firefox);
            let session = Arc::new(FirefoxSession::new(spec));
            handler.registry.add_firefox(desc, session).unwrap();
        };
        add("launched", FirefoxSpec::default());
        let mut without = FirefoxSpec::default();
        without.firefox.no_firefox_debugger = true;
        add("without", without);
        // Then only the one launched with its debugger port has the tools
        for (id, debugger) in [
            (None, false),
            (Some("launched"), true),
            (Some("without"), false),
        ] {
            let capabilities = handler.capabilities(BrowserKind::Firefox, id);
            for needed in [JsDebugger, RawRdp, WebsocketFrames] {
                assert_eq!(capabilities.has(needed), debugger, "{id:?} {needed:?}");
            }
        }
    }

    /// CAP-05: Optional arguments that need a capability are checked too.
    #[tokio::test]
    async fn capability_gated_arguments_are_checked() {
        let mut handler = handler_with_firefox();
        handler.flags.allow_cookie_import = true;
        let open = serde_json::json!({"browser": "firefox", "features": ["WEBGL_SOFTWARE"]});
        let message = error_of(&handler, "open_instance", open).await;
        assert!(
            message.contains("`open_instance` is not available on Firefox"),
            "{message}"
        );
        let nav =
            serde_json::json!({"instance_id": "ff", "url": "http://a/", "copy_cookies": true});
        let message = error_of(&handler, "navigate", nav).await;
        assert!(message.contains("cookie import"), "{message}");
    }

    /// CAP-06: Raw tools are bound to their protocol (CDP half; BiDi/RDP in F8).
    #[tokio::test]
    async fn raw_tools_are_bound_to_their_protocol() {
        let handler = handler_with_firefox();
        let raw = serde_json::json!({"instance_id": "ff", "method": "Page.reload"});
        let message = error_of(&handler, "send_cdp_command", raw).await;
        assert!(
            message.contains("not available on Firefox (BiDi)"),
            "{message}"
        );
    }

    /// Argument and result field names that descriptions quote.
    const ARGUMENT_NAMES: &[&str] = &[
        "active_tab_id",
        "click_count",
        "collect_garbage",
        "color_scheme",
        "confirm_restart",
        "copy_cookies",
        "current_navigation_only",
        "device_scale_factor",
        "disable_cache",
        "duration_ms",
        "error_reason",
        "forced_colors",
        "frame_index",
        "full_page",
        "http_only",
        "save_path",
        "include_details",
        "include_sensitive_headers",
        "instance_id",
        "is_default",
        "prewarm_url",
        "profile_dir",
        "prompt_text",
        "reduced_motion",
        "resource_type",
        "same_site",
        "show_values",
        "source_profile",
        "tab_id",
        "target_id",
        "timeout_ms",
        "type_filter",
        "value_length",
    ];

    fn all_tools() -> Vec<Tool> {
        table().into_iter().map(|e| (e.tool)()).collect()
    }

    /// The capabilities of `browser` with every server flag on.
    fn all_flags(browser: BrowserKind) -> Capabilities {
        let flags = CapabilityFlags {
            server: crate::cli::ServerFlags {
                allow_cookie_import: true,
                enable_webmcp: true,
                local: false,
            },
            proxy: true,
            firefox_debugger: true,
        };
        Capabilities::new(browser, flags)
    }

    /// TOL-03: Chrome-only tools say so in their description.
    #[test]
    fn browser_limited_tools_say_so() {
        let firefox = all_flags(BrowserKind::Firefox);
        for entry in table() {
            let tool = (entry.tool)();
            let description = tool.description.unwrap_or_default();
            let chrome_only = entry.needs.iter().any(|c| !firefox.has(*c));
            let says_so = description.ends_with("Chrome only (not available on Firefox).");
            assert_eq!(chrome_only, says_so, "{}: {description}", tool.name);
        }
    }

    /// The `readOnlyHint` and `destructiveHint` a tool declares.
    fn hints(name: &str) -> (Option<bool>, Option<bool>) {
        let tool = all_tools().into_iter().find(|t| t.name == name).unwrap();
        let annotations = tool.annotations.unwrap_or_default();
        (annotations.read_only_hint, annotations.destructive_hint)
    }

    /// TOOL-ANN-01: the MCP annotations say which tools only read (every
    /// `get_*` and `list_*` among them) and which change nothing that cannot
    /// be undone; a tool that can lose data or act for the user keeps the
    /// protocol's defaults (not read-only, maybe destructive).
    #[test]
    fn annotations_mark_read_only_and_harmless_tools() {
        for tool in all_tools() {
            // A tool whose `clear` removes what it read is not read-only.
            let schema = serde_json::to_value(&tool.input_schema).unwrap();
            let clears = schema["properties"]["clear"].is_object();
            let reads = tool.name.starts_with("get_") || tool.name.starts_with("list_");
            let expected = match (reads, clears) {
                (_, true) => (None, None),
                (true, false) => (Some(true), None),
                (false, false) => continue,
            };
            assert_eq!(hints(&tool.name), expected, "{}", tool.name);
        }
        for name in [
            "snapshot",
            "find_in_snapshot",
            "capture_screenshot",
            "wait_for",
            "call_stack",
        ] {
            assert_eq!(hints(name), (Some(true), None), "{name}");
        }
        for name in [
            "emulate",
            "open_tab",
            "set_breakpoint",
            "mock_route",
            "scroll",
        ] {
            assert_eq!(hints(name), (None, Some(false)), "{name}");
        }
    }

    /// TOOL-ANN-02: a tool that can lose data or act for the user keeps
    /// the protocol's default annotations.
    #[test]
    fn risky_tools_keep_the_default_annotations() {
        let risky = [
            "navigate",
            "click_element",
            "fill_input",
            "evaluate_js",
            "close_tab",
            "close_instance",
            "stop_browser",
            "restart_browser",
            "cookies",
            "web_storage",
            "save_pdf",
            "handle_dialog",
            "send_cdp_command",
            "send_bidi_command",
            "send_rdp_request",
            "webmcp_invoke_tool",
            "enable_proxy_auth",
        ];
        for name in risky {
            assert_eq!(hints(name), (None, None), "{name}");
        }
    }

    /// CTX-04: a shorter navigate description keeps the copy_cookies
    /// warning tools/list shows with --allow-cookie-import.
    #[test]
    fn the_copy_cookies_warning_stays() {
        // Given navigate's description in the source
        let navigate = all_tools().into_iter().find(|t| t.name == "navigate");
        let description = navigate.and_then(|t| t.description).unwrap_or_default();
        // Then it ends with the note schema_compat cuts without the flag
        assert!(
            description.contains(" Note: copy_cookies")
                && description.contains("ask the user first"),
            "{description}"
        );
    }

    /// TOL-06: Descriptions only reference existing tools.
    #[test]
    fn descriptions_reference_existing_tools() {
        let tools = all_tools();
        let known: BTreeSet<String> = tools.iter().map(|t| t.name.clone()).collect();
        for tool in &tools {
            let description = tool.description.clone().unwrap_or_default();
            for quoted in description.split(['\'', '`']).skip(1).step_by(2) {
                let is_tool_like = quoted.contains('_')
                    && quoted.chars().all(|c| c.is_ascii_lowercase() || c == '_');
                let arguments = ARGUMENT_NAMES;
                if is_tool_like && !arguments.contains(&quoted) {
                    assert!(
                        known.contains(quoted),
                        "{} references unknown `{quoted}`",
                        tool.name
                    );
                }
            }
        }
        let remove = tools
            .iter()
            .find(|t| t.name == "remove_breakpoint")
            .unwrap();
        assert!(
            !remove
                .description
                .clone()
                .unwrap_or_default()
                .contains("requires an active, paused")
        );
    }

    /// BID-21 / FWS-05: WebSocket frames on Firefox need the debugger port.
    #[tokio::test]
    async fn websocket_frames_need_the_firefox_debugger() {
        let mut handler = handler_with_firefox();
        handler.firefox_spec.firefox.no_firefox_debugger = true;
        let args = serde_json::json!({"instance_id": "ff", "type_filter": "websocket"});
        let message = error_of(&handler, "get_network_logs", args).await;
        assert!(message.contains("--no-firefox-debugger"), "{message}");
    }

    /// RDP-13 / CAP-06: raw Firefox tools need their protocol and the debugger port.
    #[tokio::test]
    async fn raw_rdp_needs_rdp() {
        let mut handler = handler_with_firefox();
        handler.firefox_spec.firefox.no_firefox_debugger = true;
        let args =
            serde_json::json!({"instance_id": "ff", "to": "root", "request_type": "listTabs"});
        let message = error_of(&handler, "send_rdp_request", args).await;
        assert!(message.contains("--no-firefox-debugger"), "{message}");
        let mut chrome = McpHandler::new_test();
        chrome.tool_groups = vec![ToolGroup::All];
        let message = error_of(
            &chrome,
            "send_bidi_command",
            serde_json::json!({"method": "x.y"}),
        )
        .await;
        assert!(
            message.contains("not available on Chrome (CDP)"),
            "{message}"
        );
    }

    /// The section of the README that starts at `heading`.
    fn readme_section<'a>(readme: &'a str, heading: &str) -> &'a str {
        let start = readme.find(heading).expect(heading);
        let rest = &readme[start + heading.len()..];
        &rest[..rest.find("\n## ").unwrap_or(rest.len())]
    }

    /// #377: the text `--help` gives for a tool group, and its row in the
    /// README, name the tools the group adds: `perf` left out
    /// `lighthouse_report`, and `emulation` `virtual_authenticator`. The
    /// debugger's are counted in the help, the raw protocols' described.
    #[test]
    fn groups_name_their_tools_in_the_help_and_the_readme() {
        use clap::ValueEnum;
        let readme = readme_section(include_str!("../../README.md"), "## Tool groups");
        for group in ToolGroup::value_variants() {
            // Given the tools the group adds
            let of_group = |entry: &ToolEntry| entry.gate == Gate::Group(*group);
            let added = table().into_iter().filter(of_group);
            let added: Vec<String> = added.map(|entry| (entry.tool)().name).collect();
            // When its text in --help and its row in the README are read
            let help = group.to_possible_value().unwrap();
            let help = help.get_help().unwrap().to_string();
            let row = format!("| `{}` |", group.name());
            let row = readme.lines().find(|line| line.starts_with(&row));
            for tool in &added {
                // Then both name the tool
                let quoted = format!("`{tool}`");
                let told = match group {
                    ToolGroup::Debug => help.contains(&format!("{} tools", added.len())),
                    ToolGroup::Raw => tool.starts_with("send_") || help.contains(&quoted),
                    _ => help.contains(&quoted),
                };
                assert!(told, "--help, {}: {tool} is not in {help}", group.name());
                assert!(
                    row.is_some_and(|row| row.contains(&quoted)),
                    "{row:?}: {tool}"
                );
            }
        }
    }

    /// DOC-02: The README feature matrix matches the tool table, and every
    /// tool Firefox cannot serve is listed under "Limitations and TODO".
    #[test]
    fn readme_matrix_matches_tool_table() {
        // Given the README and the capabilities of each browser
        let readme = include_str!("../../README.md");
        let matrix = readme_section(readme, "## Feature matrix");
        let limitations = readme_section(readme, "## Limitations and TODO");
        let (chrome, firefox) = (
            all_flags(BrowserKind::Chrome),
            all_flags(BrowserKind::Firefox),
        );
        for entry in table() {
            let name = (entry.tool)().name;
            // When the tool's matrix row is read
            let rows: Vec<&str> = matrix
                .lines()
                .filter(|l| l.starts_with(&format!("| `{name}` |")))
                .collect();
            assert_eq!(rows.len(), 1, "{name} appears once in the matrix");
            let cells: Vec<&str> = rows[0].split('|').map(str::trim).collect();
            // Then each verdict matches what the browser can serve
            let serves = |caps: &Capabilities| entry.needs.iter().all(|c| caps.has(*c));
            let firefox_ok =
                serves(&firefox) && (entry.firefox.is_some() || entry.needs.is_empty());
            assert_eq!(cells[2] != "✗", serves(&chrome), "{name}: Chrome cell");
            assert_eq!(cells[3] != "✗", firefox_ok, "{name}: Firefox cell");
            if !firefox_ok {
                assert!(
                    limitations.contains(&format!("`{name}`")),
                    "{name} not in Limitations"
                );
            }
        }
    }
}
