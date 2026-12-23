//! Firefox RDP value grips as plain JSON (evaluation in a paused frame).

use crate::handler::evaluation::{self, Evaluation, Reading};
use serde_json::{Map, Value};

/// How the value a grip stands for is read (`frame_value::read`).
#[derive(Debug, PartialEq)]
pub(crate) enum Held<'a> {
    /// A long string: its text is fetched from its actor.
    Text,
    /// A function, held by this actor: described by its source.
    Function(&'a str),
    /// An object, held by `actor`, read in the page with
    /// [`evaluation::READ`].
    Object {
        /// The grip's actor.
        actor: &'a str,
        /// Chrome's name for the kind of object ([`subtype`]).
        subtype: Option<&'static str>,
    },
    /// The grip says it all ([`evaluation()`]): a primitive, or a kind of
    /// object that is described.
    Described,
}

/// How `grip` is read: an object as `evaluate_js` reads one of its kind
/// ([`evaluation::reading`]).
pub(crate) fn held(grip: &Value) -> Held<'_> {
    let Some(object) = grip.as_object() else {
        return Held::Described;
    };
    let text = |key: &str| object.get(key).and_then(Value::as_str);
    let actor = match (text("type"), text("actor")) {
        (Some("longString"), _) => return Held::Text,
        (Some("object"), Some(actor)) => actor,
        _ => return Held::Described,
    };
    let subtype = subtype(object);
    match (text("class"), evaluation::reading(subtype)) {
        (Some("Function"), _) => Held::Function(actor),
        (Some("Window"), _) | (_, Reading::Described) => Held::Described,
        (_, Reading::Page) => Held::Object { actor, subtype },
    }
}

/// The classes of the typed arrays.
const TYPED_ARRAYS: [&str; 12] = [
    "Int8Array",
    "Uint8Array",
    "Uint8ClampedArray",
    "Int16Array",
    "Uint16Array",
    "Int32Array",
    "Uint32Array",
    "Float16Array",
    "Float32Array",
    "Float64Array",
    "BigInt64Array",
    "BigUint64Array",
];

/// Chrome's `subtype` of an object grip, from what the debugger states of
/// it: that it is an error or a DOM node, else its class (the engine's,
/// `Object` for an instance of a page's class). `None` for a plain object
/// and a class the two browsers share no name for.
pub(crate) fn subtype(object: &Map<String, Value>) -> Option<&'static str> {
    let class = object.get("class").and_then(Value::as_str)?;
    let kind = object
        .get("preview")
        .and_then(|preview| preview.get("kind"));
    if object.get("isError") == Some(&Value::Bool(true)) {
        return Some("error");
    }
    if kind.and_then(Value::as_str) == Some("DOMNode") {
        return Some("node");
    }
    Some(match class {
        "Array" | "NodeList" | "HTMLCollection" => "array",
        "Date" => "date",
        "Proxy" => "proxy",
        "RegExp" => "regexp",
        "Map" => "map",
        "Set" => "set",
        "Promise" => "promise",
        "WeakMap" => "weakmap",
        "WeakSet" => "weakset",
        "ArrayBuffer" => "arraybuffer",
        "DataView" => "dataview",
        "Generator" => "generator",
        class if TYPED_ARRAYS.contains(&class) => "typedarray",
        class if class.ends_with(" Iterator") => "iterator",
        _ => return None,
    })
}

/// A grip as the shared evaluation result (`evaluate_on_call_frame`), with
/// Chrome's `typeof` / `subtype` names.
pub(crate) fn evaluation(grip: &Value) -> Evaluation {
    let Some(object) = grip.as_object() else {
        return match grip {
            Value::Null => Evaluation::json("object", Some("null"), Value::Null),
            Value::String(_) => Evaluation::json("string", None, grip.clone()),
            Value::Bool(_) => Evaluation::json("boolean", None, grip.clone()),
            _ => Evaluation::json("number", None, grip.clone()),
        };
    };
    let text = |key: &str| object.get(key).and_then(Value::as_str).unwrap_or_default();
    match text("type") {
        "undefined" => Evaluation::json("undefined", None, Value::Null),
        "null" => Evaluation::json("object", Some("null"), Value::Null),
        special @ ("NaN" | "Infinity" | "-Infinity" | "-0") => {
            crate::handler::evaluation::special_number(special)
        }
        "longString" => Evaluation::json("string", None, to_json(grip)),
        "symbol" => Evaluation::described("symbol", None, &format!("Symbol({})", text("name"))),
        "BigInt" => Evaluation::described("bigint", None, &format!("{}n", text("text"))),
        _ => object_evaluation(object, grip),
    }
}

/// An object grip: plain objects and arrays by their preview, the rest
/// described by their class.
fn object_evaluation(object: &Map<String, Value>, grip: &Value) -> Evaluation {
    let class = object
        .get("class")
        .and_then(Value::as_str)
        .unwrap_or("Object");
    let preview = object.get("preview");
    let kind = preview
        .and_then(|p| p.get("kind"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    match (class, kind) {
        ("Function", _) => {
            let name = object
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            Evaluation::described("function", None, format!("function {name}").trim_end())
        }
        ("Array", _) => Evaluation::json("object", Some("array"), to_json(grip)),
        ("Object", _) => Evaluation::json("object", None, to_json(grip)),
        (_, "DOMNode") => Evaluation::described("object", Some("node"), &node_description(preview)),
        (_, "Error") => {
            let field = |key: &str| preview.and_then(|p| p.get(key)).and_then(Value::as_str);
            let description = match (field("name"), field("message")) {
                (Some(name), Some(message)) => format!("{name}: {message}"),
                _ => class.to_string(),
            };
            Evaluation::described("object", Some("error"), &description)
        }
        _ => {
            // A RegExp is described by its source, as `evaluate_js` does.
            let shown = object.get("displayString").and_then(Value::as_str);
            Evaluation::described("object", subtype(object), shown.unwrap_or(class))
        }
    }
}

/// `div#id.class`, as Chrome describes an element.
fn node_description(preview: Option<&Value>) -> String {
    let attribute = |key: &str| {
        preview
            .and_then(|p| p.get("attributes"))
            .and_then(|a| a.get(key))
            .and_then(Value::as_str)
            .unwrap_or_default()
    };
    let name = preview
        .and_then(|p| p.get("nodeName"))
        .and_then(Value::as_str)
        .unwrap_or("node")
        .to_lowercase();
    let mut description = name;
    if !attribute("id").is_empty() {
        description = format!("{description}#{}", attribute("id"));
    }
    for class in attribute("class").split_whitespace() {
        description = format!("{description}.{class}");
    }
    description
}

/// What an `evaluationResult` packet, or a pause's exception grip (`raw`
/// null), says was thrown.
pub(crate) fn thrown(raw: &Value, exception: &Value) -> String {
    if let Some(message) = raw.get("exceptionMessage").and_then(Value::as_str) {
        return message
            .strip_prefix("uncaught exception: ")
            .unwrap_or(message)
            .to_string();
    }
    // It has no JSON form: as one it was `null`, another value (#369).
    if exception["type"] == "undefined" {
        return "undefined".to_string();
    }
    let evaluation = evaluation(exception);
    match evaluation.description {
        Some(description) => description,
        None => evaluation.as_text(),
    }
}

/// Converts a grip (spike H18) into plain JSON: primitives as they are,
/// `undefined`/`null` grips as `null`, objects from their preview, long
/// strings as their first characters with the total length.
pub fn to_json(grip: &Value) -> Value {
    let Some(object) = grip.as_object() else {
        return grip.clone();
    };
    match object.get("type").and_then(Value::as_str) {
        Some("undefined" | "null") => Value::Null,
        Some("NaN") => Value::String("NaN".into()),
        Some("Infinity") => Value::String("Infinity".into()),
        Some("-Infinity") => Value::String("-Infinity".into()),
        Some("longString") => {
            let initial = object
                .get("initial")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let length = object.get("length").and_then(Value::as_u64).unwrap_or(0);
            Value::String(format!("{initial}…({length} chars)"))
        }
        Some("object") => from_preview(object),
        _ => grip.clone(),
    }
}

fn from_preview(object: &Map<String, Value>) -> Value {
    let preview = object.get("preview");
    if let Some(items) = preview
        .and_then(|p| p.get("items"))
        .and_then(Value::as_array)
    {
        return Value::Array(items.iter().map(to_json).collect());
    }
    if let Some(props) = preview
        .and_then(|p| p.get("ownProperties"))
        .and_then(Value::as_object)
    {
        let map = props
            .iter()
            .map(|(k, v)| (k.clone(), to_json(v.get("value").unwrap_or(v))))
            .collect();
        return Value::Object(map);
    }
    let class = object
        .get("class")
        .and_then(Value::as_str)
        .unwrap_or("Object");
    Value::String(format!("[object {class}]"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// An object grip of `class`, held by the actor `obj1`.
    fn held_grip(class: &str, kind: &str, error: bool) -> Value {
        json!({"type": "object", "actor": "obj1", "class": class, "isError": error, "preview": {"kind": kind}})
    }

    /// A grip's object is read as `evaluate_js` reads one of its kind:
    /// asked of the page, by the grip's actor, with its subtype (a grip's
    /// own preview was the value: ten properties of an object, and `null`
    /// for a Date, a URL or a Proxy). Classes as Firefox 161 gives them.
    #[test]
    fn grips_are_read_by_the_kind_of_their_object() {
        // Given object grips of each kind, held by an actor
        let read = |class: &str, error: bool| match held(&held_grip(class, "Object", error)) {
            Held::Object {
                actor: "obj1",
                subtype,
            } => subtype,
            other => panic!("{class}: {other:?}"),
        };
        // Then each is asked of the page with its subtype, whatever its class
        for (class, error, subtype) in [
            ("Object", false, None),
            ("URL", false, None),
            ("DOMTokenList", false, None),
            ("Array", false, Some("array")),
            ("NodeList", false, Some("array")),
            ("Date", false, Some("date")),
            ("Proxy", false, Some("proxy")),
            ("Map", false, Some("map")),
            ("Set", false, Some("set")),
            ("Uint8Array", false, Some("typedarray")),
            ("TypeError", true, Some("error")),
        ] {
            assert_eq!(read(class, error), subtype, "{class}");
        }
        // And a function is described by its source, read by its actor
        let function = held_grip("Function", "", false);
        assert_eq!(held(&function), Held::Function("obj1"));
    }

    /// The kinds of object whose JSON form is `{}`, a node and a window
    /// are described from their grip, a RegExp by its source; a long
    /// string is fetched, and a primitive is its own value.
    #[test]
    fn grips_that_say_it_all_are_not_read() {
        for (class, kind) in [
            ("RegExp", ""),
            ("Promise", "Object"),
            ("WeakMap", "MapLike"),
            ("Array Iterator", "Object"),
            ("HTMLBodyElement", "DOMNode"),
            ("Window", "ObjectWithURL"),
        ] {
            let grip = held_grip(class, kind, false);
            assert_eq!(held(&grip), Held::Described, "{class}");
        }
        let long = json!({"type": "longString", "actor": "str1", "initial": "xx", "length": 20000});
        assert_eq!(held(&long), Held::Text);
        for primitive in [json!(1), json!("s"), json!({"type": "undefined"})] {
            assert_eq!(held(&primitive), Held::Described);
        }
        let regexp =
            json!({"type": "object", "actor": "obj1", "class": "RegExp", "displayString": "/x/g"});
        assert_eq!(
            evaluation(&regexp).to_json(),
            json!({"value": null, "type": "object", "subtype": "regexp", "description": "/x/g"})
        );
    }

    /// DBG-02 / EVL (Firefox frames): grips in the shared evaluation shape.
    #[test]
    fn grips_become_evaluations() {
        let rows = [
            (json!(11), json!({"value": 11, "type": "number"})),
            (
                json!({"type": "undefined"}),
                json!({"value": null, "type": "undefined"}),
            ),
            (
                json!({"type": "NaN"}),
                json!({"value": null, "type": "number", "description": "NaN"}),
            ),
            (
                json!({"type": "-0"}),
                json!({"value": 0, "type": "number", "description": "-0"}),
            ),
            (
                json!({"type": "BigInt", "text": "10"}),
                json!({"value": null, "type": "bigint", "description": "10n"}),
            ),
            (
                json!({"type": "object", "class": "Array", "preview": {"items": [1, 2]}}),
                json!({"value": [1, 2], "type": "object", "subtype": "array"}),
            ),
            (
                json!({"type": "object", "class": "Function", "name": "f"}),
                json!({"value": null, "type": "function", "description": "function f"}),
            ),
            (
                json!({"type": "object", "class": "HTMLDivElement", "preview": {"kind": "DOMNode", "nodeName": "DIV", "attributes": {"id": "t", "class": "a b"}}}),
                json!({"value": null, "type": "object", "subtype": "node", "description": "div#t.a.b"}),
            ),
            (
                json!({"type": "object", "class": "ReferenceError", "preview": {"kind": "Error", "name": "ReferenceError", "message": "y is not defined"}}),
                json!({"value": null, "type": "object", "subtype": "error", "description": "ReferenceError: y is not defined"}),
            ),
        ];
        for (grip, expected) in rows {
            assert_eq!(evaluation(&grip).to_json(), expected, "{grip}");
        }
    }

    /// DBG-05 (Firefox half): what was thrown, without RDP's prefix.
    #[test]
    fn thrown_reads_the_exception_message() {
        let raw = json!({"exceptionMessage": "ReferenceError: y is not defined"});
        assert_eq!(
            thrown(&raw, &Value::Null),
            "ReferenceError: y is not defined"
        );
        let raw = json!({"exceptionMessage": "uncaught exception: boom"});
        assert_eq!(thrown(&raw, &json!("boom")), "boom");
        assert_eq!(thrown(&json!({}), &json!("boom")), "boom");
    }

    /// #369: a pause on `throw undefined` names it, apart from `throw null`
    /// (both were `null`).
    #[test]
    fn a_thrown_undefined_is_not_null() {
        for (exception, named) in [
            (json!({"type": "undefined"}), "undefined"),
            (json!({"type": "null"}), "null"),
            (Value::Null, "null"),
        ] {
            assert_eq!(thrown(&Value::Null, &exception), named, "{exception}");
        }
    }

    /// RDP-08: Grips become plain JSON.
    #[test]
    fn grips_become_json() {
        let rows = [
            (json!(10), json!(10)),
            (json!({"type":"undefined"}), Value::Null),
            (
                json!({"type":"longString","initial":"abc","length":5000}),
                json!("abc…(5000 chars)"),
            ),
            (
                json!({"type":"object","class":"Object","preview":{"ownProperties":{"a":{"value":1}}}}),
                json!({"a":1}),
            ),
            (
                json!({"type":"object","class":"Array","preview":{"items":[1,2]}}),
                json!([1, 2]),
            ),
        ];
        for (grip, expected) in rows {
            assert_eq!(to_json(&grip), expected, "{grip}");
        }
    }
}
