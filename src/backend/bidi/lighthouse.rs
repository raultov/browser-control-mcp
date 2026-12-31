//! Firefox's `lighthouse_report`: the same load and report as on Chrome
//! with what WebDriver BiDi gives. The viewport and the device pixel ratio
//! are emulated and the cache bypassed, but the report throttles neither
//! CPU nor network, and has no touch and no trace: FCP and LCP come from the Web
//! Performance APIs, TBT, CLS and Speed Index cannot be measured, so the
//! performance category has no score; the other three are scored.

use super::page;
use super::tools::{ids, target};
use crate::backend::BackendError;
use crate::handler::cdp_domains::page::emulate::NetworkThrottling;
use crate::handler::lighthouse::scoring::Metric;
use crate::handler::lighthouse::trace::LoadMetrics;
use crate::handler::lighthouse::{Findings, LighthouseReportTool};
use crate::handler::{McpHandler, insights, parse_args};
use bidi_browser_lite::Tab;
use rust_mcp_sdk::schema::{CallToolError, CallToolRequestParams, CallToolResult};
use serde_json::{Value, json};

/// What Firefox's report cannot measure, and how fast its load ran: at the
/// network throttling `emulate` gave the tab, if any (#366).
fn no_trace_note(own: Option<NetworkThrottling>) -> String {
    let speed = match own {
        Some(network) => format!("with the tab's network_throttling '{}'", network.as_str()),
        None => "at full speed".to_string(),
    };
    format!(
        "Firefox: the report has no CPU or network throttling, touch or trace: the load ran {speed}, FCP and LCP come from the Web Performance APIs, and total_blocking_time_ms, cumulative_layout_shift and speed_index_ms cannot be measured"
    )
}

/// The page's viewport and device pixel ratio.
const VIEWPORT: &str = "({ width: innerWidth, height: innerHeight, ratio: devicePixelRatio })";

/// How long the page runs after `load`.
#[cfg(not(test))]
const SETTLE: std::time::Duration = std::time::Duration::from_secs(2);
#[cfg(test)]
const SETTLE: std::time::Duration = std::time::Duration::from_millis(10);

/// `browsingContext.setViewport` of `tab` (`None`: the window's own).
async fn set_viewport(tab: &Tab, size: Option<(u64, u64, f64)>) -> Result<(), BackendError> {
    let params = match size {
        Some((width, height, ratio)) => json!({"context": tab.context_id(),
            "viewport": {"width": width, "height": height}, "devicePixelRatio": ratio}),
        None => json!({"context": tab.context_id(), "viewport": null, "devicePixelRatio": null}),
    };
    page::command(tab, "browsingContext.setViewport", params).await?;
    Ok(())
}

/// A measured viewport as `(width, height, ratio)`.
fn viewport_of(measured: &Value) -> Option<(u64, u64, f64)> {
    Some((
        measured["width"].as_u64()?,
        measured["height"].as_u64()?,
        measured["ratio"].as_f64()?,
    ))
}

/// Puts the viewport the page had back: the window's own if that is what
/// it was, else the size it had (an emulation BiDi cannot read back).
async fn restore_viewport(tab: &Tab, before: Option<(u64, u64, f64)>) {
    if set_viewport(tab, None).await.is_err() {
        return;
    }
    let now = page::run_snippet(tab, VIEWPORT).await.ok();
    if now.as_ref().and_then(viewport_of) != before && before.is_some() {
        let _ = set_viewport(tab, before).await;
    }
}

/// The load metrics Firefox gives: FCP and LCP.
fn metrics_of(vitals: &Value) -> LoadMetrics {
    let mut metrics = LoadMetrics::default();
    let read = |key: &str| vitals[key].as_f64();
    metrics.set(
        Metric::FirstContentfulPaint,
        read("first_contentful_paint_ms"),
    );
    metrics.set(
        Metric::LargestContentfulPaint,
        read("largest_contentful_paint_ms"),
    );
    metrics
}

/// What the page's checks found, when the report scores them, the refs of
/// their elements numbered as `refs` says.
async fn checks(
    args: &LighthouseReportTool,
    tab: &super::session::FirefoxTab,
    refs: crate::handler::frames::TabRefs<'_>,
) -> Result<Option<serde_json::Value>, BackendError> {
    let Some(audit) = args.audit() else {
        return Ok(None);
    };
    let found = page::run_snippet(&tab.tab, &audit.snippet(refs)).await?;
    refs.saw(&found);
    Ok(Some(found))
}

/// Loads `url` from `about:blank` in the device's viewport, the cache
/// bypassed, and reads what the report needs. With `local` (`--local`), a load
/// redirected to an address that is not local fails (#105).
async fn examine(
    args: &LighthouseReportTool,
    (tab, refs): (
        &super::session::FirefoxTab,
        crate::handler::frames::TabRefs<'_>,
    ),
    url: &str,
    local: bool,
) -> Result<Findings, BackendError> {
    page::navigate(&tab.tab, "about:blank", local).await?;
    let since = crate::handler::lighthouse::now_ms();
    let navigation = page::navigate(&tab.tab, url, local);
    let outcome = super::tools::unless_auth(tab, navigation).await?;
    let outcome = super::tools::with_page(tab, outcome, url).await?;
    LighthouseReportTool::check_shown(url, &outcome)?;
    tokio::time::sleep(SETTLE).await;
    let page = checks(args, tab, refs).await?;
    let mut findings = args.findings(outcome, page, (&tab.log, since)).await;
    if args.wants_performance() {
        let vitals = page::run_snippet(&tab.tab, crate::util::js::PAGE_VITALS).await?;
        findings.metrics = Some(metrics_of(&vitals));
        let mut annotated = insights::annotate_on_firefox(
            page::run_snippet(&tab.tab, &insights::snippet(None)).await?,
        );
        insights::add_unused_code(&mut annotated, Err(super::performance::NO_COVERAGE.into()));
        insights::add_forced_reflows(&mut annotated, Err(super::performance::NO_TRACE.into()));
        findings.insights = Some(annotated);
    }
    Ok(findings)
}

/// The page to report on: `given` (the `url` argument), else the one the
/// tab shows, when it is a web page.
async fn page_to_report(
    given: Option<String>,
    session: &super::session::FirefoxSession,
    tab: &super::session::FirefoxTab,
    local: bool,
) -> Result<String, CallToolError> {
    if let Some(url) = given {
        return Ok(url);
    }
    let shown = session.url_now(tab).await;
    if !shown.starts_with("http") && !shown.starts_with("file:") {
        return Err(CallToolError::from_message(
            "The tab shows no web page to report on: give 'url'.",
        ));
    }
    LighthouseReportTool::checked_page(shown, local)
}

/// What `examine` finds in the viewport of the device `args` name and without
/// the cache, both as they were after it.
async fn in_conditions<T>(
    args: &LighthouseReportTool,
    tab: &super::session::FirefoxTab,
    examine: impl AsyncFnOnce() -> Result<T, BackendError>,
) -> Result<T, BackendError> {
    let before = viewport_of(&page::run_snippet(&tab.tab, VIEWPORT).await?);
    let c = args.device().conditions();
    set_viewport(&tab.tab, Some((c.width.into(), c.height.into(), c.scale))).await?;
    super::performance::set_cache_behavior(&tab.tab, "bypass").await?;
    let found = examine().await;
    let _ = super::performance::set_cache_behavior(&tab.tab, "default").await;
    restore_viewport(&tab.tab, before).await;
    found
}

/// `lighthouse_report` on Firefox.
pub(crate) async fn report(
    params: CallToolRequestParams,
    handler: &McpHandler,
) -> Result<CallToolResult, CallToolError> {
    let args: LighthouseReportTool = parse_args(params)?;
    let given = args.checked_url(handler.flags.local)?.map(str::to_string);
    let (session, id, tab) = target(handler, &ids(&args.instance_id, &args.tab_id)).await?;
    let _turn = session.measuring.lock().await;
    super::debugger::watch_session_tab(&session, &id, &tab).await;
    let url = page_to_report(given, &session, &tab, handler.flags.local).await?;
    let refs = crate::handler::frames::TabRefs::page(&session.frames, Some(&id));
    let mut found = in_conditions(&args, &tab, async || {
        examine(&args, (&tab, refs), &url, handler.flags.local).await
    })
    .await?;
    let emulated = super::emulation::state(&session, (&id, &tab)).await;
    found.own_network = emulated.network_throttling();
    if args.wants_performance() {
        found.notes.push(no_trace_note(found.own_network));
    }
    Ok(args.report("Firefox", found))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// LH-FF-01: Firefox's report gives FCP and LCP only.
    #[test]
    fn firefox_gives_the_paints() {
        let vitals =
            json!({"first_contentful_paint_ms": 120.5, "largest_contentful_paint_ms": null});
        let metrics = metrics_of(&vitals);
        assert_eq!(metrics.get(Metric::FirstContentfulPaint), Some(120.5));
        assert_eq!(metrics.get(Metric::LargestContentfulPaint), None);
        assert_eq!(metrics.get(Metric::TotalBlockingTime), None);
        assert_eq!(
            viewport_of(&json!({"width": 412, "height": 823, "ratio": 1.75})),
            Some((412, 823, 1.75))
        );
    }

    /// #366: the report says at which speed the load ran: the tab's own
    /// throttling, which the report leaves on, or full speed.
    #[test]
    fn the_note_names_the_tabs_own_throttling() {
        let slow = no_trace_note(Some(NetworkThrottling::Slow3g));
        assert!(
            slow.contains("ran with the tab's network_throttling 'slow-3g'"),
            "{slow}"
        );
        assert!(no_trace_note(None).contains("ran at full speed"));
    }
}
