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
//! debugger binds the object as `_self` (`selectedObjectActor`).

use super::grip::{self, Held};
use crate::backend::error::BackendError;
use crate::handler::evaluation::{self, Evaluation};
use bidi_browser_lite::BidiError;
use bidi_browser_lite::bidi_lite::rdp::client::RdpClient;
use bidi_browser_lite::bidi_lite::rdp::resources::Evaluation as Evaluated;
use serde_json::{Value, json};
use tokio_stream::StreamExt;

/// The request that evaluates, answered later by an `evaluationResult`.
const EVALUATE: &str = "evaluateJSAsync";

/// How long the `evaluationResult` of a read is waited for.
const RESULT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Where a paused thread evaluates: its connection and its console actor.
pub(crate) struct Console<'a> {
    /// The connection the grips' actors live on.
    pub(crate) rdp: &'a RdpClient,
    /// The console actor of the thread that is paused.
    pub(crate) actor: &'a str,
}

fn failed(request: &str, error: &BidiError) -> BackendError {
    super::rdp_protocol_error(request, error)
}

fn no_result() -> BackendError {
    BackendError::RdpProtocol {
        request: "evaluationResult".to_string(),
        message: "no result for the read of the value in 10 s".to_string(),
    }
}

impl Console<'_> {
    /// `evaluateJSAsync` with `params`, then the `evaluationResult` that
    /// carries its `resultID` (`bidi-lite` evaluates a text in a frame,
    /// without other parameters).
    async fn evaluate(&self, params: Value) -> Result<Evaluated, BackendError> {
        // Subscribed before sending: the result is a later notification.
        let mut results = self.rdp.on_actor(self.actor);
        let reply = self.rdp.request(self.actor, EVALUATE, params).await;
        let reply = reply.map_err(|e| failed(EVALUATE, &e))?;
        let id = reply.str_field("resultID").map(str::to_string);
        let waiting = async {
            while let Some(packet) = results.next().await {
                let packet = packet.map_err(|e| failed(EVALUATE, &e))?;
                let result = packet.r#type.as_deref() == Some("evaluationResult");
                if result && id.is_some() && packet.str_field("resultID") == id.as_deref() {
                    return Ok(Evaluated::from_packet(&packet));
                }
            }
            Err(no_result())
        };
        let waited = tokio::time::timeout(RESULT_TIMEOUT, waiting).await;
        waited.unwrap_or_else(|_| Err(no_result()))
    }

    /// The whole text of a string grip: a long one comes as its first
    /// characters, and the rest is asked of its actor. `None` for a grip
    /// that is no string.
    async fn text(&self, grip: &Value) -> Result<Option<String>, BackendError> {
        if let Some(text) = grip.as_str() {
            return Ok(Some(text.to_string()));
        }
        let (Some(actor), Some(length)) = (grip["actor"].as_str(), grip["length"].as_u64()) else {
            return Ok(None);
        };
        let whole = json!({"start": 0, "end": length});
        let reply = self.rdp.request(actor, "substring", whole).await;
        let reply = reply.map_err(|e| failed("substring", &e))?;
        Ok(reply.str_field("substring").map(str::to_string))
    }

    /// What the page function `declaration` answers for the object `actor`
    /// holds, as JSON: `None` when it threw, or answered what has no JSON
    /// form (a window, which the caller then describes).
    async fn call(&self, actor: &str, declaration: &str) -> Result<Option<Value>, BackendError> {
        let evaluated = self.evaluate(read_params(actor, declaration)).await?;
        if evaluated.exception.is_some() {
            return Ok(None);
        }
        let json = self.text(&evaluated.result).await?;
        Ok(json.and_then(|json| serde_json::from_str(&json).ok()))
    }
}

/// The `evaluateJSAsync` parameters that run the page function
/// `declaration` on the object `actor` holds: the debugger binds it as
/// `_self`, and the answer crosses as its JSON text, which a grip cuts
/// nothing of but its length (fetched, see `Console::text`).
fn read_params(actor: &str, declaration: &str) -> Value {
    let limit = evaluation::EVAL_MAX_CHARS;
    let text = format!("JSON.stringify(({declaration}).call(_self, {limit}))");
    json!({"text": text, "selectedObjectActor": actor})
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

    /// A read runs the page function on the object the grip holds, bound
    /// as `_self`, and asks for its JSON text within the reply's limit.
    #[test]
    fn a_read_binds_the_object_and_asks_for_its_json() {
        // Given an object grip's actor
        let actor = "server1.conn1.obj26";
        // When its JSON form is asked
        let params = read_params(actor, evaluation::MEASURE);
        // Then the function runs on `_self`, the object of that actor
        assert_eq!(params["selectedObjectActor"], actor);
        let text = params["text"].as_str().unwrap();
        assert!(
            text.starts_with("JSON.stringify((function (limit) {"),
            "{text}"
        );
        assert!(text.ends_with(").call(_self, 100000))"), "{text}");
        // And it is evaluated in the page, not in a frame
        assert!(params.get("frameActor").is_none());
    }
}
