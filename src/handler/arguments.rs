//! Argument types several tools share.

use serde_json::{Map, Value, json};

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
