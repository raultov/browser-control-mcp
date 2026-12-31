//! Recording one Chrome trace, and what holds the page once it ends:
//! shared by `profile_page_performance` and `lighthouse_report`.

use super::TracingState;
use crate::handler::cdp_domains::cdp_target::CdpTarget;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::sync::{Mutex, mpsc};

/// How long to wait for `Tracing.tracingComplete` after `Tracing.end`.
#[cfg(not(test))]
const COMPLETION_TIMEOUT: Duration = Duration::from_secs(10);
#[cfg(test)]
const COMPLETION_TIMEOUT: Duration = Duration::from_millis(100);

/// Sends `method`; its error as text.
pub(crate) async fn send(target: &CdpTarget, method: &str, params: Value) -> Result<Value, String> {
    let reply = target.send_raw_command(method, params).await;
    let reply = reply.map_err(|e| format!("{method} failed: {e}"))?;
    Ok(reply.result.unwrap_or_default())
}

/// Runs `during` while Chrome traces `categories`: its output and the raw
/// trace. The completion channel is cleared on every path. Chrome records one
/// trace at a time, whichever tab asks, so the caller holds the browser's turn
/// (`BrowserSession::trace`): a second call Chrome refused cleared the channel
/// of the first, whose trace was lost (#456).
pub(crate) async fn traced<T>(
    target: &CdpTarget,
    tracing: &Mutex<TracingState>,
    categories: &str,
    during: impl Future<Output = T>,
) -> Result<(T, String), String> {
    let (tx, mut rx) = mpsc::channel(1);
    tracing.lock().await.completion_channel = Some(tx);
    let start = json!({"transferMode": "ReturnAsStream", "categories": categories});
    let recorded = match send(target, "Tracing.start", start).await {
        Ok(_) => {
            let output = during.await;
            let ended = send(target, "Tracing.end", json!({})).await;
            let completed = tokio::time::timeout(COMPLETION_TIMEOUT, rx.recv()).await;
            match (ended, completed) {
                (Ok(_), Ok(Some(handle))) => Ok((output, read_stream(target, &handle).await)),
                (Err(e), _) => Err(e),
                _ => Err("Timeout waiting for Tracing.tracingComplete".to_string()),
            }
        }
        Err(e) => Err(e),
    };
    tracing.lock().await.completion_channel = None;
    recorded
}

/// Reads a CDP IO stream to the end, then closes it.
async fn read_stream(target: &CdpTarget, handle: &str) -> String {
    let mut data = String::new();
    loop {
        let reply = target
            .send_raw_command("IO.read", json!({ "handle": handle }))
            .await;
        let Some(result) = reply.ok().and_then(|r| r.result) else {
            break;
        };
        data.push_str(result.get("data").and_then(|v| v.as_str()).unwrap_or(""));
        if result.get("eof").and_then(|v| v.as_bool()) == Some(true) {
            break;
        }
    }
    let _ = target
        .send_raw_command("IO.close", json!({ "handle": handle }))
        .await;
    data
}

/// What holds a page.
#[derive(Debug, Clone)]
pub(crate) struct Held {
    /// What does, and what to do about it.
    pub(crate) why: String,
    /// Whether the page answers what it is asked all the same.
    pub(crate) answers: bool,
}

/// What holds the page now, if anything: an open dialog, or its tab being on
/// its way to another page, which is waited for as any call does (#442), whose
/// page answers nothing, so `tool` says so instead of asking it; or a pause in
/// the debugger, whose page does.
pub(crate) async fn held(target: &CdpTarget, tool: &str) -> Option<Held> {
    let silent = |why| Held {
        why,
        answers: false,
    };
    if let Some(open) = target.open_dialog().await {
        return Some(silent(open.blocking()));
    }
    if target.is_paused().await {
        let why = format!(
            "The page is paused in the debugger: resume it (resume), then call {tool} again."
        );
        return Some(Held { why, answers: true });
    }
    let answers = target.page_answers(None).await;
    answers.err().map(|leaving| silent(leaving.note()))
}
