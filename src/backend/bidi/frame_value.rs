//! The value of an evaluation in a paused frame on Firefox
//! (`evaluate_on_call_frame`), read as `evaluate_js` reads one: the JSON
//! form or the preview of an object is asked of the page, by the rule both
//! browsers follow ([`evaluation::reading`]), and a long string is fetched
//! whole.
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

    /// What the page function `declaration` answers for the object `actor`
    /// holds, as JSON: `None` when it threw, or answered what has no JSON
    /// form (a window, which the caller then describes).
    async fn call(&self, actor: &str, declaration: &str) -> Result<Option<Value>, BackendError> {
        let text = read_text(declaration);
        let evaluated = self.thread.evaluate_on_object(actor, &text).await;
        let evaluated = evaluated.map_err(|e| super::rdp_protocol_error("evaluateJSAsync", &e))?;
        if evaluated.exception.is_some() {
            return Ok(None);
        }
        let json = self.text(&evaluated.result).await?;
        Ok(json.and_then(|json| serde_json::from_str(&json).ok()))
    }
}

/// The expression that runs the page function `declaration` on the object
/// bound as `_self`: its answer crosses as its JSON text, which a grip
/// cuts nothing of but its length (fetched, see `Console::text`).
fn read_text(declaration: &str) -> String {
    let limit = evaluation::EVAL_MAX_CHARS;
    format!("JSON.stringify(({declaration}).call(_self, {limit}))")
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
            let source = console.call(actor, super::page::DESCRIBE_FUNCTION).await?;
            let source = source.as_ref().and_then(Value::as_str);
            source.map(|source| Evaluation::described("function", None, source))
        }
        Held::Object {
            actor,
            subtype,
            declaration,
        } => {
            let json = console.call(actor, declaration).await?;
            json.map(|json| evaluation::from_measured("object", subtype, json))
        }
        Held::Described => None,
    };
    Ok(read.unwrap_or_else(|| grip::evaluation(grip)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A read runs the page function on the object bound as `_self`, and
    /// asks for its JSON text within the reply's limit.
    #[test]
    fn a_read_runs_the_function_on_self_and_asks_for_its_json() {
        // Given the page function that measures an object
        // When the expression that reads an object with it is built
        let text = read_text(evaluation::MEASURE);
        // Then the function runs on `_self`, and its answer is JSON text
        assert!(
            text.starts_with("JSON.stringify((function (limit) {"),
            "{text}"
        );
        assert!(text.ends_with(").call(_self, 100000))"), "{text}");
    }
}
