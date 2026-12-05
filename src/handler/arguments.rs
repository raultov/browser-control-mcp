//! Argument types several tools share.

use serde_json::{Map, Value, json};
use std::time::Duration;

/// The wait a tool's `timeout_ms` asks for: `default` without one; one
/// outside 1 to `max_ms` is refused, naming the bounds, before any
/// browser work.
pub fn wait(timeout_ms: Option<u64>, default: Duration, max_ms: u64) -> Result<Duration, String> {
    match timeout_ms {
        None => Ok(default),
        Some(ms @ 1..) if ms <= max_ms => Ok(Duration::from_millis(ms)),
        Some(ms) => Err(format!(
            "timeout_ms must be between 1 and {max_ms}, got {ms}"
        )),
    }
}

/// `waited` as a reply says it: whole seconds as `10 s`, else as `500 ms`.
pub fn duration_text(waited: Duration) -> String {
    match waited.as_millis() {
        ms if ms % 1000 == 0 => format!("{} s", ms / 1000),
        ms => format!("{ms} ms"),
    }
}

/// An argument that carries a JSON object for the browser (a raw command's
/// `params`, a WebMCP tool's `input`). The schema asks for the object's
/// JSON text, which strict tool-calling engines take (they refuse an object
/// without declared properties); a client that does not check the schema
/// sends the object itself, and it is taken as well: refusing it failed
/// every such call (`invalid type: map, expected a string`).
#[derive(Debug, Clone, PartialEq, ::serde::Deserialize, ::serde::Serialize)]
#[serde(transparent)]
pub struct JsonObject(Value);

impl JsonObject {
    /// The schema `tools/list` gives the argument: the object's JSON text.
    pub fn json_schema() -> Map<String, Value> {
        let mut schema = Map::new();
        schema.insert("type".to_string(), json!("string"));
        schema
    }

    /// The object `argument` carries: the object given, or the one its text
    /// holds; empty text is the empty object. Anything else is refused,
    /// naming `argument`, before the browser is asked.
    pub fn object(&self, argument: &str) -> Result<Value, String> {
        let not_object = |given: &Value| format!("'{argument}' must be a JSON object, got {given}");
        match &self.0 {
            Value::Object(_) => Ok(self.0.clone()),
            Value::Null => Ok(json!({})),
            Value::String(text) if text.trim().is_empty() => Ok(json!({})),
            Value::String(text) => match serde_json::from_str::<Value>(text) {
                Ok(object @ Value::Object(_)) => Ok(object),
                Ok(other) => Err(not_object(&other)),
                Err(e) => Err(format!("Invalid JSON in '{argument}': {e}")),
            },
            other => Err(not_object(other)),
        }
    }
}

/// The object an optional [`JsonObject`] argument carries; the empty object
/// when it is absent.
pub fn object_or_empty(given: Option<&JsonObject>, argument: &str) -> Result<Value, String> {
    given.map_or_else(|| Ok(json!({})), |given| given.object(argument))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// AUD-EV-24: a `timeout_ms` is the wait, within its bounds; none is
    /// the default; one outside them is refused naming them.
    #[test]
    fn a_timeout_is_the_wait_within_its_bounds() {
        // Given a tool that waits 10 s by default, 30 s at most
        let asked = |ms: Option<u64>| wait(ms, Duration::from_secs(10), 30_000);
        // Then no timeout_ms is the default, one within the bounds is the wait
        assert_eq!(asked(None), Ok(Duration::from_secs(10)));
        assert_eq!(asked(Some(30_000)), Ok(Duration::from_secs(30)));
        // And one outside them is refused, naming them
        assert_eq!(
            asked(Some(0)),
            Err("timeout_ms must be between 1 and 30000, got 0".into())
        );
        assert!(asked(Some(30_001)).unwrap_err().contains("got 30001"));
        // And a wait is told in seconds when whole, else in milliseconds
        assert_eq!(duration_text(Duration::from_secs(10)), "10 s");
        assert_eq!(duration_text(Duration::from_millis(1500)), "1500 ms");
    }

    fn given(value: Value) -> JsonObject {
        serde_json::from_value(value).unwrap()
    }

    /// AUD-RW-18: a JSON object argument is taken as its text or as the
    /// object itself, and anything that is no object is refused naming it.
    #[test]
    fn an_object_argument_is_taken_as_text_or_as_an_object() {
        // Given the forms clients send
        let object = json!({"expression": "1"});
        // When each is read
        let read = |value: Value| given(value).object("params");
        // Then the text and the object give the same object
        assert_eq!(read(json!("{\"expression\": \"1\"}")), Ok(object.clone()));
        assert_eq!(read(object.clone()), Ok(object));
        // And empty text or null is the empty object, as an absent one
        assert_eq!(read(json!("  ")), Ok(json!({})));
        assert_eq!(read(Value::Null), Ok(json!({})));
        assert_eq!(object_or_empty(None, "params"), Ok(json!({})));
        // And what is no object is refused, naming the argument
        let refused = [
            json!("[1]"),
            json!("\"x\""),
            json!([1]),
            json!(5),
            json!("not json"),
        ];
        for value in refused {
            let error = read(value.clone()).unwrap_err();
            assert!(error.contains("'params'"), "{value}: {error}");
        }
    }
}
