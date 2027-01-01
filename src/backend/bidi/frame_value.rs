//! The value of an evaluation in a paused frame on Firefox
//! (`evaluate_on_call_frame`), read as `evaluate_js` reads one: an object
//! is asked of the page ([`evaluation::READ`]), by the rule both browsers
//! follow ([`evaluation::reading`]), and a long string is fetched whole.
//!
//! The debugger answers an evaluation with a grip, which only previews an
//! object: its first ten properties or items, a nested object as its
//! class, a long string as its first characters. That preview was the
//! value: an object of 15 keys came back with 10, and a `Date`, a `URL` or
//! a `Proxy` with `value: null`. The page functions `evaluate_js` reads an
//! object with are run on it instead, in a second evaluation where the
//! debugger binds the object as `_self` (`TargetThread::evaluate_on_object`).

use super::grip::{self, Held};
use crate::backend::error::BackendError;
use crate::handler::evaluation::{self, Evaluation};
use bidi_browser_lite::bidi_lite::rdp::client::RdpClient;
use bidi_browser_lite::bidi_lite::rdp::thread::TargetThread;
use serde_json::{Value, json};

/// Where a paused thread evaluates: the thread whose console gave the
/// grip, and the connection a long string's actor answers on.
pub(crate) struct Console<'a> {
    /// The connection the grips' actors live on.
    pub(crate) rdp: &'a RdpClient,
    /// The thread that is paused.
    pub(crate) thread: &'a TargetThread,
}

impl Console<'_> {
    /// The whole text of a string grip: a long one comes as its first
    /// characters, and the rest is asked of its actor. `None` for a grip
    /// that is no string.
    async fn text(&self, grip: &Value) -> Result<Option<String>, BackendError> {
        let text = self.rdp.text_of(grip).await;
        text.map_err(|e| super::rdp_protocol_error("substring", &e))
    }

    /// The text the page function `declaration` answers for the object
    /// `actor` holds: `None` when it threw or answered no text.
    async fn call(&self, actor: &str, declaration: &str) -> Result<Option<String>, BackendError> {
        let evaluated = self.thread.evaluate_on_object(actor, declaration).await;
        let evaluated = evaluated.map_err(|e| super::rdp_protocol_error("evaluateJSAsync", &e))?;
        if evaluated.exception.is_some() {
            return Ok(None);
        }
        self.text(&evaluated.result).await
    }
}

/// The expression that runs [`evaluation::READ`] on the object bound as
/// `_self`, of Chrome's `subtype`: its answer is text, which a grip cuts
/// nothing of but its length (fetched, see `Console::text`).
fn read_text(subtype: Option<&str>) -> String {
    let limit = evaluation::EVAL_MAX_CHARS;
    let subtype = serde_json::to_string(&subtype).unwrap_or_else(|_| "null".into());
    format!("({}).call(_self, {limit}, {subtype})", evaluation::READ)
}

/// The expression that gives the source of the function bound as `_self`.
fn source_text() -> String {
    format!("({}).call(_self)", super::page::DESCRIBE_FUNCTION)
}

/// The shared result for the grip an evaluation in a frame gave: what its
/// preview shows alone when nothing more can be read.
pub(crate) async fn read(console: &Console<'_>, grip: &Value) -> Result<Evaluation, BackendError> {
    let read = match grip::held(grip) {
        Held::Text => {
            let text = console.text(grip).await?;
            text.map(|text| Evaluation::json("string", None, json!(text)))
        }
        Held::Function(actor) => {
            let source = console.call(actor, &source_text()).await?;
            source.map(|source| Evaluation::described("function", None, &source))
        }
        Held::Object { actor, subtype } => {
            let read = console.call(actor, &read_text(subtype)).await?;
            read.and_then(|read| evaluation::from_read("object", subtype, &read))
        }
        Held::Described => None,
    };
    Ok(read.unwrap_or_else(|| grip::evaluation(grip)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A read runs the page function on the object bound as `_self`, with
    /// the reply's limit and the object's subtype; its answer is text.
    #[test]
    fn a_read_runs_the_function_on_self() {
        // When the expressions that read a Map and a plain object are built
        let map = read_text(Some("map"));
        let plain = read_text(None);
        // Then READ runs on `_self` with the limit and the subtype
        let reader = format!("(function {}(limit, subtype) {{", evaluation::READER);
        assert!(map.starts_with(&reader), "{map}");
        assert!(map.ends_with(").call(_self, 100000, \"map\")"), "{map}");
        assert!(plain.ends_with(").call(_self, 100000, null)"), "{plain}");
        assert!(source_text().ends_with(").call(_self)"));
    }
}
