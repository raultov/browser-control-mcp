//! Firefox's parent process, as its debugger (RDP) port gives it: whether
//! that port is the browser's own, the captures BiDi does not take, and what
//! else only code run there does ([`text`]).

use super::page::ShotRequest;
use super::session::FirefoxSession;
use crate::backend::error::BackendError;
use bidi_browser_lite::bidi_lite::rdp::client::RdpClient;
use bidi_browser_lite::{BidiError, BidiResult, Browser};
use serde_json::{Value, json};
use std::time::Duration;
use tokio_stream::StreamExt;

/// How long a Firefox just launched may take to say which process it is.
const IDENTITY: Duration = Duration::from_secs(5);

/// The target of Firefox's parent process: its console actor and its
/// process id, among others.
pub(crate) async fn process(client: &RdpClient) -> Option<Value> {
    let process = client.request("root", "getProcess", json!({"id": 0})).await;
    let process = process.ok()?.body;
    let descriptor = process["processDescriptor"]["actor"].as_str()?;
    let target = client.request(descriptor, "getTarget", json!({})).await;
    Some(target.ok()?.body["process"].take())
}

/// Whether the debugger port of `browser` is another Firefox's (#394). It is
/// picked before Firefox is launched, and another one may take it first:
/// Firefox then runs without a debugger, and says so nowhere. Both sides
/// name their process; one that does not is taken for ours.
pub(crate) async fn is_anothers(browser: &Browser) -> bool {
    let named = async {
        let session = browser.client().await.ok()?.session()?;
        let debugger = browser.rdp_client().await.ok()?;
        let process = process(&debugger).await?;
        let ours = session.capabilities.get("moz:processID");
        Some(differ(ours, &process["processID"]))
    };
    let named = tokio::time::timeout(IDENTITY, named).await;
    named.ok().flatten().unwrap_or(false)
}

/// Whether both process ids are known, and are not the same.
fn differ(ours: Option<&Value>, debuggers: &Value) -> bool {
    let ours = ours.and_then(Value::as_u64);
    let both = ours.zip(debuggers.as_u64());
    both.is_some_and(|(ours, debuggers)| ours != debuggers)
}

/// Evaluates `text` on `console`, the parent process's: the grip of its
/// value, a promise's once it settles. How long it may take is for who asks.
pub(crate) async fn evaluate(client: &RdpClient, console: &str, text: &str) -> BidiResult<Value> {
    // Subscribed before it is sent: the result comes after the reply.
    let mut results = client.on_actor(console);
    let params = json!({"text": text, "mapped": {"await": true}});
    let asked = client.request(console, "evaluateJSAsync", params).await?;
    let asked = &asked.body["resultID"];
    while let Some(packet) = results.next().await {
        if let Ok(mut packet) = packet
            && packet.r#type.as_deref() == Some("evaluationResult")
            && packet.body["resultID"] == *asked
        {
            return Ok(packet.body["result"].take());
        }
    }
    Err(BidiError::Disconnected)
}

/// The error of an evaluation that did not run, or gave nothing.
fn failed(message: impl Into<String>) -> BackendError {
    BackendError::RdpProtocol {
        request: "evaluateJSAsync".into(),
        message: message.into(),
    }
}

/// The text `snippet` gives in the parent process, if it gives any, within
/// `limit`.
pub(crate) async fn text(
    client: &RdpClient,
    snippet: &str,
    limit: Duration,
) -> Result<Option<String>, BackendError> {
    let process = process(client).await;
    let process = process.ok_or_else(|| failed("Firefox named no parent process"))?;
    let console = process["consoleActor"].as_str().unwrap_or_default();
    let reading = async {
        let grip = evaluate(client, console, snippet).await?;
        client.text_of(&grip).await
    };
    let read = tokio::time::timeout(limit, reading).await;
    // Its target goes, and what it holds with it: it would last as long as
    // the connection.
    if let Some(target) = process["actor"].as_str() {
        let _ = client.request(target, "detach", json!({})).await;
    }
    let late = |_| failed(format!("no answer within {} s", limit.as_secs()));
    let read = read.map_err(late)?;
    read.map_err(|e| super::rdp_protocol_error("evaluateJSAsync", &e))
}

/// How long a capture may take, as long as BiDi's.
const CAPTURE: Duration = Duration::from_secs(10);

/// Why what is before the document's origin is not captured.
const NO_DEBUGGER: &str = "Part of this page is to the left of (or above) where it opens, as on a right-to-left page, and Firefox captures that part only through its debugger port, which is not available (--no-firefox-debugger, or an attached Firefox without --firefox-rdp-port): nothing was captured. Scroll there and capture the viewport instead.";

/// Captures a box of the tab showing `CONTEXT` as Firefox's own BiDi does,
/// but for the box, which that one cuts to `(0, 0)` and on. A failure is
/// told in the value: the console gives no reason of a promise's.
const SCREENSHOT: &str = r#"(async () => {
  try {
    const shared = name => ChromeUtils.importESModule(`chrome://remote/content/shared/${name}.sys.mjs`);
    const context = shared("NavigableManager").NavigableManager.getBrowsingContextById(CONTEXT);
    const { capture } = shared("Capture");
    const canvas = await capture.canvas(context.topChromeWindow, context, ...BOX);
    return capture.toBase64(canvas, ...FORMAT);
  } catch (error) {
    return `${FAILED}${error}`;
  }
})()"#;

/// What starts the value of a [`SCREENSHOT`] that failed: no base64 does.
const FAILED: &str = "failed: ";

/// The snippet of `request` for the tab showing the BiDi `context`.
fn screenshot_snippet(context: &str, request: &ShotRequest<'_>) -> String {
    let (x, y, width, height) = request.clip.unwrap_or_default();
    let quality = request.quality.map(|q| f64::from(q.min(100)) / 100.0);
    let format = json!([format!("image/{}", request.format), quality.unwrap_or(1.0)]);
    SCREENSHOT
        .replace("CONTEXT", &json!(context).to_string())
        .replace("BOX", &json!([x, y, width, height]).to_string())
        .replace("FORMAT", &format.to_string())
        .replace("${FAILED}", FAILED)
}

/// Base64 image data of the box `request` asks for, of the tab showing the
/// BiDi `context`, taken in Firefox's parent process: for one that starts
/// before the document's origin (#424).
pub(crate) async fn screenshot(
    session: &FirefoxSession,
    context: &str,
    request: &ShotRequest<'_>,
) -> Result<String, BackendError> {
    let browser = session.browser().await?;
    let client = browser.rdp_client().await;
    let client = client.map_err(|_| BackendError::InvalidArgument(NO_DEBUGGER.into()))?;
    let image = text(&client, &screenshot_snippet(context, request), CAPTURE).await?;
    let image = image.ok_or_else(|| failed("Firefox gave no image"))?;
    match image.strip_prefix(FAILED) {
        Some(reason) => Err(failed(reason)),
        None => Ok(image),
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support as ts;
    use super::*;

    /// What the capture of a box before the origin gives when the parent
    /// process answers `value`.
    async fn captured(value: Value) -> Result<String, String> {
        let mock = ts::firefox_with_debugger().await;
        let handler = ts::started(&mock).await;
        let session = handler.firefox(None).await.unwrap();
        ts::parent_answers(&mock, &session, &value).await;
        let request = ShotRequest {
            format: "webp",
            quality: Some(40),
            full_page: true,
            clip: Some((-1080.0, -5.5, 100.0, 300.0)),
        };
        let taken = screenshot(&session, "ctx-0", &request).await;
        ts::stop(&handler).await;
        taken.map_err(|e| e.to_string())
    }

    /// #424 (Firefox): what the parent process answers a capture with is its
    /// image, fetched whole when it is long; a capture that failed there
    /// fails with its reason, and one without an image says so.
    #[tokio::test]
    async fn a_capture_is_what_the_parent_process_answers() {
        assert_eq!(captured(json!("UklGRg==")).await.unwrap(), "UklGRg==");
        let refused = captured(json!("failed: UnsupportedOperationError: too wide")).await;
        assert_eq!(
            refused.unwrap_err(),
            "Firefox (RDP) protocol error in evaluateJSAsync: UnsupportedOperationError: too wide"
        );
        let none = captured(json!({"type": "undefined"})).await.unwrap_err();
        assert!(none.ends_with("Firefox gave no image"), "{none}");
    }

    /// #424 (Firefox): the box, the format and the quality of a capture are
    /// those asked for, and Firefox's own quality when none is.
    #[test]
    fn a_capture_asks_for_its_box_and_format() {
        let mut request = ShotRequest {
            format: "jpeg",
            quality: Some(40),
            full_page: true,
            clip: Some((-1080.0, 0.0, 100.0, 300.0)),
        };
        let snippet = screenshot_snippet("ctx-0", &request);
        for part in [
            r#"getBrowsingContextById("ctx-0")"#,
            "context, ...[-1080.0,0.0,100.0,300.0])",
            r#"toBase64(canvas, ...["image/jpeg",0.4])"#,
            "return `failed: ${error}`",
        ] {
            assert!(snippet.contains(part), "{part}: {snippet}");
        }
        (request.format, request.quality) = ("png", None);
        let snippet = screenshot_snippet("ctx-0", &request);
        assert!(snippet.contains(r#"["image/png",1.0]"#), "{snippet}");
    }

    /// #394: a debugger port that answers as another process is another
    /// Firefox's; the same one is ours, and so is one when either side does
    /// not say which it is.
    #[tokio::test]
    async fn a_debugger_of_another_process_is_anothers() {
        // Given a Firefox and a debugger port captured from two of them
        let mock = ts::firefox_with_debugger().await;
        let handler = ts::handler(&mock);
        let session = handler.firefox(None).await.unwrap();
        let browser = session.browser().await.unwrap();
        // When their processes are compared, Then the port is another's
        assert!(is_anothers(&browser).await);
        ts::stop(&handler).await;
        // And only two known processes that differ say so
        assert!(differ(Some(&json!(12)), &json!(34)));
        assert!(!differ(Some(&json!(12)), &json!(12)));
        assert!(!differ(None, &json!(12)));
        assert!(!differ(Some(&json!(12)), &Value::Null));
    }
}
