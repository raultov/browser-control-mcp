//! Firefox over WebDriver BiDi (via `bidi-browser-lite`), with the Firefox
//! RDP for the JavaScript debugger.
//!
//! One `FirefoxSession` per instance owns its `Browser` (and so
//! its single BiDi session), subscribes once to the events the tools need
//! and routes them by browsing context into per-tab state (the pump).

pub(crate) mod css;
pub(crate) mod debugger;
mod documents;
pub(crate) mod emulation;
mod frame_moves;
pub(crate) mod frame_value;
pub(crate) mod frames;
pub(crate) mod grip;
pub(crate) mod init_script;
pub(crate) mod inline_sources;
pub(crate) mod launch;
pub(crate) mod lighthouse;
pub(crate) mod login_prompt;
pub(crate) mod page;
pub(crate) mod parent;
mod pauses;
pub(crate) mod performance;
pub(crate) mod proxy;
pub(crate) mod pump;
pub(crate) mod raw;
pub mod remote_value;
pub(crate) mod routes;
pub(crate) mod service_workers;
pub(crate) mod session;
pub(crate) mod storage;
#[cfg(test)]
pub(crate) mod test_support;
pub(crate) mod tools;
pub(crate) mod user_context;
pub(crate) mod watch;
pub(crate) mod workers;

use super::BrowserKind;
use super::error::BackendError;

/// A `bidi-browser-lite` error as a tool error. Messages are the library's
/// (they never contain command payloads) plus what the agent can do.
pub(crate) fn lifecycle_error(error: bidi_browser_lite::BrowserError) -> BackendError {
    use bidi_browser_lite::BrowserError as E;
    let hint = match &error {
        E::SessionBusy { .. } => {
            " — that Firefox already has an automation session (another client, or an orphan session): stop that client or restart that Firefox"
        }
        E::ExecutableNotFound { .. } => " — install Firefox or pass --firefox-path",
        _ => "",
    };
    BackendError::Launch(format!("Firefox: {error}{hint}"))
}

/// A BiDi command error as a tool error.
pub(crate) fn protocol_error(method: &str, error: &bidi_browser_lite::BidiError) -> BackendError {
    BackendError::Protocol {
        browser: BrowserKind::Firefox,
        method: method.to_string(),
        message: error_message(error),
    }
}

/// What a lost debugger connection means for the agent: unlike WebDriver
/// BiDi's, it is not opened again for the tabs it had.
const DEBUGGER_DROPPED: &str = "the connection to Firefox's debugger dropped (Firefox stopped, or a reply over 256 MB closed it), and with it this tab's breakpoints and the reduced_motion, media and network_throttling emulate set. If Firefox still runs, a tab opened now (open_tab) has a new one";

/// The error of a failed RDP `request` (Firefox's debugger protocol).
pub(crate) fn rdp_protocol_error(
    request: &str,
    error: &bidi_browser_lite::BidiError,
) -> BackendError {
    BackendError::RdpProtocol {
        request: request.to_string(),
        message: match error {
            bidi_browser_lite::BidiError::Disconnected => DEBUGGER_DROPPED.to_string(),
            other => other.to_string(),
        },
    }
}

/// What a protocol failure says, with advice for a dropped connection.
fn error_message(error: &bidi_browser_lite::BidiError) -> String {
    match error {
        // A message over the client's 256 MB limit (bidi-lite's
        // MAX_MESSAGE_SIZE) closes the WebSocket; the session reconnects on
        // the next call.
        bidi_browser_lite::BidiError::Disconnected => {
            "the connection to Firefox dropped. A reply over 256 MB (a huge evaluate_js result or page) closes it: keep results small (slice strings, query the DOM). The next call reconnects; tab ids are re-assigned (call list_tabs).".to_string()
        }
        other => other.to_string(),
    }
}

#[cfg(test)]
mod lost_connection_tests {
    /// AUD-EV-23 (Firefox): a dropped connection says why and what follows.
    #[test]
    fn lost_connection_is_explained() {
        let error = super::protocol_error(
            "script.evaluate",
            &bidi_browser_lite::BidiError::Disconnected,
        );
        let text = error.to_string();
        assert!(
            text.contains("256 MB") && text.contains("next call reconnects"),
            "{text}"
        );
    }

    /// #366 (Firefox): a dropped debugger connection says what went with it
    /// and what to do: the next call does not open it again for this tab.
    #[test]
    fn lost_debugger_connection_is_explained() {
        let error = super::rdp_protocol_error(
            "setNetworkThrottling",
            &bidi_browser_lite::BidiError::Disconnected,
        );
        let text = error.to_string();
        assert!(
            text.contains("network_throttling") && text.contains("open_tab"),
            "{text}"
        );
        assert!(!text.contains("next call reconnects"), "{text}");
    }
}
