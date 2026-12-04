//! The result of `evaluate_js` (and `evaluate_on_call_frame`), the same on
//! both browsers: `{value, type, subtype?, description?}`.
//!
//! `type` is JavaScript's `typeof`; `subtype` refines objects with Chrome's
//! names (`array`, `null`, `node`, `date`, `regexp`, `map`, `set`, `error`,
//! `promise`...). `value` is the JSON form of the result, `null` when it has
//! none (functions, DOM nodes, symbols, `NaN`, bigints, maps...), and then
//! `description` says what it was. An object or array's `value` is its
//! `JSON.stringify` form, and an object that is not a plain one has its
//! class in `description` ([`MEASURE`]). Which objects are read so is one
//! rule for both browsers ([`reading`]), and what their JSON form is, is
//! asked of the page, never guessed from the kind of object: the browsers'
//! own lists of kinds differed, and left a `Date` or a `Proxy` without the
//! value `JSON.stringify` gives (#246;
//! `tests/differential/value_matrix.py` holds the kinds, with
//! `JSON.stringify` in the page as the oracle). A thrown exception is a tool error with
//! [`exception_message`]'s wording. A result over [`EVAL_MAX_CHARS`] is cut
//! (strings) or described (objects) and marked `truncated: true`.

use crate::util::top_level_await::AsyncForm;
use rust_mcp_sdk::schema::CallToolResult;
use serde_json::{Value, json};

/// A page function declaring `bcmPreview` (`previewer!`) first: `concat_preview!(head,
/// body)` is `head`, the declaration, then `body`.
macro_rules! concat_preview {
    ($head:literal, $body:literal) => {
        concat!($head, previewer!(), " ", $body)
    };
}

/// Most characters a result's `value` may take in a reply: larger results
/// flood the agent (and over 256 MB drop the browser connection).
pub(crate) const EVAL_MAX_CHARS: usize = 100_000;

/// How long Chrome lets an evaluation run before stopping it (ms), below
/// the 10 s command timeout: a script still running then (an endless loop)
/// kept the page's thread busy, and every later call on the tab failed.
pub(crate) const EVAL_TIMEOUT_MS: u64 = 8_000;

/// Why an evaluation Chrome stopped after [`EVAL_TIMEOUT_MS`] failed.
pub(crate) const STOPPED: &str =
    "the script ran for more than 8 s (an endless loop?) and was stopped; the page keeps working";

/// Why an evaluation got no result before the command timeout: no script
/// runs any more (Chrome stops those), so it waits for something.
pub(crate) const NO_RESULT: &str = "no result after 10 s: the expression waits for a promise that never settles; the page keeps working";

/// The marker [`MEASURE`] answers for an object over the limit.
const TOO_LARGE: &str = "__bcm_too_large__";

/// The keys of [`MEASURE`]'s answer for an object that is not a plain one.
const CLASS: &str = "__bcm_class__";
const VALUE: &str = "__bcm_value__";

/// The key of a preview's value in [`PREVIEW`]'s answer (with [`CLASS`]).
const PREVIEW_KEY: &str = "__bcm_preview__";

/// Declares `bcmPreview(value, limit)`: a bounded, JSON-safe preview of a
/// value without a JSON form, `{PREVIEW_KEY: preview, CLASS: label}`, or
/// `{TOO_LARGE: length}` when its JSON is over `limit` (ISSUE-88). A Map
/// is its `[key, value]` pairs, a Set or a typed array its items, an Error
/// `{name, message, stack}`, a node `[its class]`; an object or array
/// inside it is its JSON form, as a value returned alone (`toJSON` counts:
/// a `Date` inside a Map was `{}`, #252), and without one (a cycle, a
/// BigInt inside) or with one over `limit`, its own enumerable properties.
/// A cycle is `"[Circular]"`, a getter,
/// or an item that throws when read (a revoked `Proxy`, #258),
/// `"[Thrown: message]"`, a BigInt `"10n"`, a function
/// `"[function name]"`; at most 100 items a level, 6 levels and 500 values.
/// Every read is guarded, the root's too (an Error's `stack` getter that
/// throws is its `stack`, #264), and a Map, a Set or a typed array is
/// read through the built-in accessors, not a subclass's own `size` or
/// iterator. `label` is how Chrome names the value: `Map(2)`,
/// `Uint8Array(3)`, `TypeError: bad`, its class. Also declares
/// `bcmWellFormed(json)`: a lone surrogate (`\ud800`, half of a pair)
/// in `JSON.stringify`'s text as U+FFFD, which Chrome refuses to hand
/// over by value (`value: null`) and Firefox's connection cannot carry.
macro_rules! previewer {
    () => {
        "const bcmWellFormed = json => json.replace(/\\\\(?:\\\\|u(d[89a-f][0-9a-f]{2}))/g, (m, half) => half ? '\\\\ufffd' : m); \
     const bcmPreview = (root, limit) => { const path = new WeakSet(); let room = 500; \
     const thrown = e => { let m; try { m = (e && e.message) || String(e); } catch (x) { m = 'unreadable'; } return '[Thrown: ' + m + ']'; }; \
     const read = (v, key) => { try { return v[key]; } catch (e) { return thrown(e); } }; \
     const own = (proto, key, v) => Object.getOwnPropertyDescriptor(proto, key).get.call(v); \
     const typed = v => ArrayBuffer.isView(v) && !(v instanceof DataView); \
     const length = v => own(Object.getPrototypeOf(Int8Array.prototype), 'length', v); \
     const first = (items, n) => { const out = []; for (const x of items) { if (out.length >= n) break; out.push(x); } return out; }; \
     const named = v => { try { return (v.constructor && v.constructor.name) || Object.prototype.toString.call(v).slice(8, -1); } catch (e) { return 'Object'; } }; \
     const label = v => { try { if (v instanceof Error) { const name = read(v, 'name'), message = read(v, 'message'); return (name || 'Error') + (message ? ': ' + message : ''); } \
       if (v instanceof Map) return 'Map(' + own(Map.prototype, 'size', v) + ')'; if (v instanceof Set) return 'Set(' + own(Set.prototype, 'size', v) + ')'; \
       if (typed(v)) return named(v) + '(' + length(v) + ')'; \
       if (Array.isArray(v)) return 'Array(' + v.length + ')'; } catch (e) {} \
       return named(v); }; \
     const leaf = v => { const t = typeof v; if (t === 'bigint') return v + 'n'; if (t === 'symbol') return v.toString(); \
       if (t === 'number' && !isFinite(v)) return String(v); if (t === 'function') return '[function ' + (v.name || 'anonymous') + ']'; \
       return v === undefined ? null : v; }; \
     const walk = (v, depth) => { if (v === null || typeof v !== 'object') return leaf(v); \
       if (path.has(v)) return '[Circular]'; if (--room < 0) return '[…]'; if (depth > 5) return '[' + label(v) + ']'; \
       if (typeof Node !== 'undefined' && v instanceof Node) return '[' + label(v) + ']'; \
       path.add(v); try { \
         if (v instanceof Error) { const stack = read(v, 'stack'); \
           return { name: item(read(v, 'name'), depth + 1), message: item(read(v, 'message'), depth + 1), \
             stack: typeof stack === 'string' ? stack.split('\\n').slice(0, 10).join('\\n') : String(stack || '') }; } \
         if (v instanceof Map) return first(Map.prototype.entries.call(v), 100).map(([k, x]) => [item(k, depth + 1), item(x, depth + 1)]); \
         if (v instanceof Set) return first(Set.prototype.values.call(v), 100).map(x => item(x, depth + 1)); \
         if (typed(v)) { const out = []; for (let i = 0; i < Math.min(100, length(v)); i++) out.push(leaf(v[i])); return out; } \
         if (depth > 0) { let form; try { form = JSON.stringify(v); } catch (e) {} if (form !== undefined && form.length <= limit) return JSON.parse(form); } \
         if (Array.isArray(v)) return Array.prototype.slice.call(v, 0, 100).map(x => item(x, depth + 1)); \
         const out = {}; for (const key of Object.keys(v).slice(0, 100)) out[key] = item(read(v, key), depth + 1); \
         return out; } finally { path.delete(v); } }; \
     const item = (x, depth) => { try { return walk(x, depth); } catch (e) { return thrown(e); } }; \
     const preview = item(root, 0), json = JSON.stringify(preview); \
     if (json.length > limit) return { __bcm_too_large__: json.length }; \
     return JSON.parse(bcmWellFormed(JSON.stringify({ __bcm_preview__: preview, __bcm_class__: label(root) }))); };"
    };
}

/// Called on a value without a JSON form (a Map, a Set, a typed array,
/// an Error) with [`EVAL_MAX_CHARS`] as argument: its preview (see
/// `previewer!`), read with [`from_measured`].
pub(crate) const PREVIEW: &str =
    concat_preview!("function (limit) { ", "return bcmPreview(this, limit); }");

/// Called on an object result with [`EVAL_MAX_CHARS`] as argument: its
/// JSON form (`JSON.stringify`, so `toJSON` counts and functions drop out,
/// the same on every browser), `{TOO_LARGE: length}` when that is longer
/// (a large object never crosses the connection), its preview when it has
/// none (a cycle, a getter that throws, a BigInt inside: ISSUE-88), or a
/// window itself (described). An object that is not plain (`navigator`,
/// a `URL`, a `Date`, a class instance) answers `{CLASS: name, VALUE:
/// json}`: its JSON form alone was `{}` without a word. One without a
/// JSON form answers `{CLASS: name}` alone, and is described: a list of
/// nodes (a `NodeList` or an `HTMLCollection` of any realm, told by its
/// own `length` getter: its JSON form is a `{}` per node), named with its
/// length as Chrome names it, an object whose `toJSON` gives nothing
/// (it was returned as it was, which each browser serialises its own
/// way), and a `Date` whose JSON form is `null`, an invalid one, named as
/// it reads (`Invalid Date`). A lone surrogate inside is U+FFFD
/// (`bcmWellFormed`). Read with [`from_measured`].
pub(crate) const MEASURE: &str = concat_preview!(
    "function (limit) { ",
    "const name = () => { try { return (this.constructor && this.constructor.name) || Object.prototype.toString.call(this).slice(8, -1); } catch (e) { return 'Object'; } }; \
     const nodes = list => { try { return typeof list === 'function' && Object.getOwnPropertyDescriptor(list.prototype, 'length').get.call(this) >= 0; } catch (e) { return false; } }; \
     if (nodes(globalThis.NodeList) || nodes(globalThis.HTMLCollection)) return { __bcm_class__: name() + '(' + this.length + ')' }; \
     let json; try { json = JSON.stringify(this); } catch (e) { return this === this.window ? this : bcmPreview(this, limit); } \
     if (json === undefined) return { __bcm_class__: name() }; \
     if (json === 'null' && Object.prototype.toString.call(this) === '[object Date]') return { __bcm_class__: String(this) }; \
     if (json.length > limit) return { __bcm_too_large__: json.length }; \
     const value = JSON.parse(bcmWellFormed(json)), proto = Object.getPrototypeOf(this); \
     if (proto === Object.prototype || proto === null || Array.isArray(this)) return value; \
     return { __bcm_class__: name(), __bcm_value__: value }; }"
);

/// How `evaluate_js` reads an object result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reading {
    /// Its JSON form, asked of the page ([`MEASURE`]).
    Json,
    /// A preview of what it holds ([`PREVIEW`]).
    Preview,
    /// The browser's description: `value` is `null`.
    Described,
}

/// How an object of `subtype` (Chrome's names; `None` for a plain object
/// or a class instance) is read, on both browsers. Only the kinds whose
/// JSON form is `{}` whatever they hold are described instead: a kind not
/// named here is asked of the page, as a `Date` (its `toJSON`), a `Proxy`
/// (its target's form) and an array-like are; [`MEASURE`] tells the lists
/// of nodes among them.
pub(crate) fn reading(subtype: Option<&str>) -> Reading {
    match subtype {
        Some("map" | "set" | "typedarray" | "error") => Reading::Preview,
        Some(
            "null" | "node" | "regexp" | "promise" | "weakmap" | "weakset" | "iterator"
            | "generator" | "arraybuffer" | "dataview" | "webassemblymemory" | "wasmvalue",
        ) => Reading::Described,
        _ => Reading::Json,
    }
}

/// The shared result of an object of `kind`/`subtype` from what
/// [`MEASURE`] answered (`read`, as plain JSON).
pub(crate) fn from_measured(kind: &str, subtype: Option<&str>, read: Value) -> Evaluation {
    if let Some(chars) = measured_length(&read) {
        return Evaluation::too_large(kind, subtype, chars);
    }
    match read {
        Value::Object(mut named) if named.contains_key(PREVIEW_KEY) => {
            let class = named.remove(CLASS);
            let value = named.remove(PREVIEW_KEY).unwrap_or_default();
            Evaluation {
                description: class.as_ref().and_then(Value::as_str).map(str::to_string),
                preview: true,
                ..Evaluation::json(kind, subtype, value)
            }
        }
        Value::Object(mut named) if named.contains_key(CLASS) && named.contains_key(VALUE) => {
            let class = named.remove(CLASS);
            let value = named.remove(VALUE).unwrap_or_default();
            Evaluation {
                description: class.as_ref().and_then(Value::as_str).map(str::to_string),
                ..Evaluation::json(kind, subtype, value)
            }
        }
        Value::Object(named) if named.len() == 1 && named.contains_key(CLASS) => {
            let class = named[CLASS].as_str().unwrap_or("Object");
            Evaluation::described(kind, subtype, class)
        }
        other => Evaluation::json(kind, subtype, other),
    }
}

/// The JSON length [`MEASURE`] reported, when the object was over the limit.
pub(crate) fn measured_length(by_value: &Value) -> Option<u64> {
    by_value.get(TOO_LARGE).and_then(Value::as_u64)
}

/// An evaluation result in the shared shape.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Evaluation {
    /// The JSON form, or `null` when the value has none.
    pub(crate) value: Value,
    /// `typeof` the value.
    pub(crate) kind: String,
    /// What kind of object, for objects.
    pub(crate) subtype: Option<String>,
    /// What the value was, when `value` cannot show it.
    pub(crate) description: Option<String>,
    /// `value` was cut or dropped for size (see [`EVAL_MAX_CHARS`]).
    pub(crate) truncated: bool,
    /// `value` is a preview of a value without a JSON form ([`PREVIEW`]).
    pub(crate) preview: bool,
}

impl Evaluation {
    /// A value with a JSON form.
    pub(crate) fn json(kind: &str, subtype: Option<&str>, value: Value) -> Self {
        Self {
            value,
            kind: kind.to_string(),
            subtype: subtype.map(str::to_string),
            description: None,
            truncated: false,
            preview: false,
        }
    }

    /// A value without a JSON form, shown by `description`.
    pub(crate) fn described(kind: &str, subtype: Option<&str>, description: &str) -> Self {
        Self {
            value: Value::Null,
            kind: kind.to_string(),
            subtype: subtype.map(str::to_string),
            description: Some(description.to_string()),
            truncated: false,
            preview: false,
        }
    }

    /// An object whose JSON form (`chars` characters) is over the limit.
    pub(crate) fn too_large(kind: &str, subtype: Option<&str>, chars: u64) -> Self {
        Self {
            truncated: true,
            ..Self::described(
                kind,
                subtype,
                &format!(
                    "too large to return ({chars} characters of JSON); read parts of it with a narrower expression"
                ),
            )
        }
    }

    /// The result within [`EVAL_MAX_CHARS`]: a long string keeps its start,
    /// a larger JSON form is dropped for a description.
    pub(crate) fn bounded(&self) -> Self {
        if let Value::String(text) = &self.value {
            let length = text.chars().count();
            if length <= EVAL_MAX_CHARS {
                return self.clone();
            }
            return Self {
                value: Value::String(text.chars().take(EVAL_MAX_CHARS).collect()),
                description: Some(format!(
                    "string of {length} characters; value holds the first {EVAL_MAX_CHARS}"
                )),
                truncated: true,
                ..self.clone()
            };
        }
        let chars = self.value.to_string().chars().count();
        if chars <= EVAL_MAX_CHARS {
            return self.clone();
        }
        let chars = u64::try_from(chars).unwrap_or(u64::MAX);
        Self::too_large(&self.kind, self.subtype.as_deref(), chars)
    }

    /// The reply object.
    pub(crate) fn to_json(&self) -> Value {
        let mut reply = json!({"value": self.value, "type": self.kind});
        if let Some(subtype) = &self.subtype {
            reply["subtype"] = json!(subtype);
        }
        if let Some(description) = &self.description {
            reply["description"] = json!(description);
        }
        if self.truncated {
            reply["truncated"] = json!(true);
        }
        if self.preview {
            reply["preview"] = json!(true);
        }
        reply
    }

    /// The tool reply: the bounded reply object as pretty JSON.
    pub(crate) fn reply(&self) -> CallToolResult {
        let body = serde_json::to_string_pretty(&self.bounded().to_json()).unwrap_or_default();
        CallToolResult::text_content(vec![body.into()])
    }
}

/// The error text of a thrown exception: what was thrown (first line of an
/// error's description, or the thrown value) and its 1-based position.
pub(crate) fn exception_message(thrown: &str, line: i64, column: i64) -> String {
    let line = line.saturating_add(1);
    let column = column.saturating_add(1);
    format!("{thrown} (line {line}, column {column})")
}

/// The `(line L, column C)` that ends `message`, an exception's text
/// ([`exception_message`]): where the text before it ends, and the line
/// and column.
fn message_position(message: &str) -> Option<(usize, usize, usize)> {
    const OPEN: &str = " (line ";
    let at = message.rfind(OPEN)?;
    let (line, column) = message[at + OPEN.len()..]
        .strip_suffix(')')?
        .split_once(", column ")?;
    Some((at, line.trim().parse().ok()?, column.trim().parse().ok()?))
}

/// `message`, an exception's text, without its `(line L, column C)` when
/// that line is past the lines of `expression`: the position is then in
/// the evaluation's own wrapper (Firefox) or where a promise settled
/// (Chrome), not in the agent's code (ISSUE-88).
pub(crate) fn within_expression(message: &str, expression: &str) -> String {
    let lines = expression.lines().count().max(1);
    match message_position(message) {
        Some((at, line, _)) if line > lines => message[..at].to_string(),
        _ => message.to_string(),
    }
}

/// `message`, an exception's text with its position in the code that ran
/// (`form`'s wrapped code), with the position in the agent's code instead,
/// or none when it is in the wrapper (#221).
fn in_code(message: &str, form: &AsyncForm) -> String {
    let Some((at, line, column)) = message_position(message) else {
        return message.to_string();
    };
    let position = line
        .checked_sub(1)
        .zip(column.checked_sub(1))
        .and_then(|(line, column)| form.position_in_code(line, column));
    let text = &message[..at];
    match position {
        Some((line, column)) => exception_message(
            text,
            i64::try_from(line).unwrap_or(i64::MAX),
            i64::try_from(column).unwrap_or(i64::MAX),
        ),
        None => text.to_string(),
    }
}

/// The error `evaluate_js` answers with for the exception text `message`
/// of `expression`, run as `wrapped` when it was ([`in_code`]):
/// [`within_expression`], and for code too long to look for a top-level
/// `await` in, why and what to do
/// ([`crate::util::top_level_await::over_limit_note`]).
pub(crate) fn error_text(message: &str, expression: &str, wrapped: Option<&AsyncForm>) -> String {
    let message = match wrapped {
        Some(form) => in_code(message, form),
        None => message.to_string(),
    };
    let message = within_expression(&message, expression);
    match crate::util::top_level_await::over_limit_note(expression) {
        Some(note) => format!("{}. {note}", message.trim_end_matches('.')),
        None => message,
    }
}

/// How a CDP remote object is read ([`reading`]); what is not an object
/// (a symbol, a function, a primitive) is described or has its value.
pub(crate) fn cdp_reading(remote: &Value) -> Reading {
    if remote.get("type").and_then(Value::as_str) != Some("object") {
        return Reading::Described;
    }
    reading(remote.get("subtype").and_then(Value::as_str))
}

/// A CDP `RemoteObject` (from `returnByValue: false`) that was not read in
/// the page, in the shared shape: a primitive's value, anything else
/// described as Chrome describes it.
pub(crate) fn from_cdp(remote: &Value) -> Evaluation {
    let text = |key: &str| remote.get(key).and_then(Value::as_str);
    let kind = text("type").unwrap_or("undefined");
    let subtype = text("subtype");
    let description = text("unserializableValue")
        .or(text("description"))
        .unwrap_or(kind);
    match (kind, subtype) {
        ("undefined", _) | ("object", Some("null")) => Evaluation::json(kind, subtype, Value::Null),
        ("object", _) => Evaluation::described(kind, subtype, description),
        _ => match remote.get("value") {
            Some(value) if text("unserializableValue").is_none() => {
                Evaluation::json(kind, subtype, value.clone())
            }
            _ => Evaluation::described(kind, subtype, description),
        },
    }
}

/// The error text of CDP `exceptionDetails` (`evaluate_js`), of code that
/// ran with `below` frames under its own ([`cdp_frames_below`]).
pub(crate) fn cdp_exception(details: &Value, below: usize) -> String {
    let thrown = cdp_thrown(details);
    match cdp_place(details, below) {
        Some((line, column)) => exception_message(&thrown, line, column),
        None => thrown,
    }
}

/// How many frames Chrome lists under an evaluation's own, from the
/// `exceptionDetails` of a `throw` evaluated at the top level: none on a
/// running page, and on one paused in the debugger those of the stack it
/// is paused in, which were taken for the evaluated code's (the outermost
/// frame is, on a running page): `0;\nnull.x` got `line 1, column 16`, a
/// place of the script the page was paused in.
pub(crate) fn cdp_frames_below(details: &Value) -> usize {
    let frames = details
        .pointer("/stackTrace/callFrames")
        .and_then(Value::as_array);
    frames.map_or(0, |frames| frames.len().saturating_sub(1))
}

/// Where in the evaluated code an exception happened (0-based): the
/// innermost frame of that code, the script of the outermost frame once
/// the `below` frames under the evaluation are left out, which
/// has no URL (a function of a page script, of another evaluation or of
/// `new Function` the code called is not in the code, #229), not the
/// details' place, 1-based for a rejection (read from the error's stack,
/// #221). Without a stack, the details' place when they name a script (a
/// thrown value that is not an error); a rejected one has none.
fn cdp_place(details: &Value, below: usize) -> Option<(i64, i64)> {
    let number = |value: &Value, key: &str| value[key].as_i64().unwrap_or(0);
    let frames = details
        .pointer("/stackTrace/callFrames")
        .and_then(Value::as_array)
        .map(|frames| &frames[..frames.len().saturating_sub(below)])
        .filter(|frames| !frames.is_empty());
    match frames {
        Some(frames) => {
            let code = frames.last().map(|frame| &frame["scriptId"]);
            frames
                .iter()
                .filter(|frame| Some(&frame["scriptId"]) == code)
                .find(|frame| frame["url"].as_str().is_none_or(str::is_empty))
                .map(|frame| (number(frame, "lineNumber"), number(frame, "columnNumber")))
        }
        None => details.get("scriptId").map(|_| {
            (
                number(details, "lineNumber"),
                number(details, "columnNumber"),
            )
        }),
    }
}

/// What CDP `exceptionDetails` says was thrown: the first line of an
/// error's description, else the thrown value, else the summary text.
pub(crate) fn cdp_thrown(details: &Value) -> String {
    let exception = &details["exception"];
    exception
        .get("description")
        .and_then(Value::as_str)
        .and_then(|d| d.lines().next())
        .map(str::to_string)
        .or_else(|| exception.get("value").map(thrown_value))
        .unwrap_or_else(|| details["text"].as_str().unwrap_or("exception").to_string())
}

/// A thrown non-error value as text (a string as is, anything else as JSON).
fn thrown_value(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ISSUE-43: only objects are read by value; a symbol or a function
    /// keeps its description (it was read as `{}`).
    #[test]
    fn only_objects_are_read_by_value() {
        assert_eq!(cdp_reading(&json!({"type": "object"})), Reading::Json);
        let symbol = json!({"type": "symbol", "description": "Symbol(x)"});
        assert_eq!(cdp_reading(&symbol), Reading::Described);
        let function = json!({"type": "function"});
        assert_eq!(cdp_reading(&function), Reading::Described);
        let described = from_cdp(&symbol).to_json();
        assert_eq!(described["description"], "Symbol(x)");
    }

    /// #246: an object's JSON form is asked of the page whatever its kind
    /// (a `Date` has one through `toJSON`, a `Proxy` its target's), but for
    /// the kinds whose form is `{}` whatever they hold; and an object the
    /// page says has none is described by its class.
    #[test]
    fn the_page_says_what_an_objects_json_form_is() {
        // Given the kinds of object Chrome names
        for subtype in [None, Some("array"), Some("date"), Some("proxy")] {
            // Then their JSON form is asked of the page
            assert_eq!(reading(subtype), Reading::Json, "{subtype:?}");
        }
        for subtype in ["map", "set", "typedarray", "error"] {
            assert_eq!(reading(Some(subtype)), Reading::Preview, "{subtype}");
        }
        for subtype in ["node", "regexp", "promise", "weakmap", "arraybuffer"] {
            assert_eq!(reading(Some(subtype)), Reading::Described, "{subtype}");
        }
        // And a kind no list names is asked too
        assert_eq!(reading(Some("a-new-kind")), Reading::Json);
        // When the page answers a Date's form, with its class
        let date = json!({CLASS: "Date", VALUE: "1970-01-01T00:00:00.000Z"});
        // Then it is the value
        assert_eq!(
            from_measured("object", Some("date"), date).to_json(),
            json!({"value": "1970-01-01T00:00:00.000Z", "type": "object", "subtype": "date", "description": "Date"})
        );
        // When it answers a class alone (a list of nodes, a `toJSON` that gives nothing)
        let nodes = from_measured("object", Some("array"), json!({CLASS: "NodeList(6)"}));
        // Then the object is described
        assert_eq!(
            nodes.to_json(),
            json!({"value": null, "type": "object", "subtype": "array", "description": "NodeList(6)"})
        );
        assert!(MEASURE.contains("if (json === undefined) return { __bcm_class__: name() };"));
        assert!(MEASURE.contains("globalThis.NodeList") && MEASURE.contains("HTMLCollection"));
    }

    /// AUD-EV-02 / AUD-EV-12: MEASURE answers the JSON form, named or
    /// too large, with the markers the readers look for.
    #[test]
    fn measure_uses_the_markers() {
        assert!(MEASURE.contains("JSON.parse(bcmWellFormed(json))"));
        assert!(MEASURE.contains(CLASS) && MEASURE.contains(VALUE));
        assert!(MEASURE.contains(TOO_LARGE));
        assert_eq!(measured_length(&json!({TOO_LARGE: 7})), Some(7));
        assert_eq!(measured_length(&json!({"a": 7})), None);
    }

    /// AUD-EV-02: what MEASURE answered becomes the shared result: the
    /// JSON form, with the class of an object that is not a plain one
    /// (`navigator` and `new URL()` were `{}` without a word).
    #[test]
    fn measured_reads_name_the_class() {
        let navigator = json!({CLASS: "Navigator", VALUE: {}});
        assert_eq!(
            from_measured("object", None, navigator).to_json(),
            json!({"value": {}, "type": "object", "description": "Navigator"})
        );
        let url = json!({CLASS: "URL", VALUE: "http://a/b"});
        assert_eq!(
            from_measured("object", None, url).to_json(),
            json!({"value": "http://a/b", "type": "object", "description": "URL"})
        );
        assert_eq!(
            from_measured("object", Some("array"), json!([1])).to_json(),
            json!({"value": [1], "type": "object", "subtype": "array"})
        );
        let large = from_measured("object", None, json!({TOO_LARGE: 9}));
        assert!(large.truncated);
    }

    /// ISSUE-88: a value without a JSON form (a Map, a Set, a typed array,
    /// an Error, a cycle, a getter that throws) is previewed in the page:
    /// the preview is the value, its class the description, marked
    /// `preview: true` (it was `value: null`).
    #[test]
    fn previews_become_values() {
        let map = json!({PREVIEW_KEY: [["a", 1], ["b", {"c": 2}]], CLASS: "Map(2)"});
        assert_eq!(
            from_measured("object", Some("map"), map).to_json(),
            json!({"value": [["a", 1], ["b", {"c": 2}]], "type": "object", "subtype": "map", "description": "Map(2)", "preview": true})
        );
        // The page functions preview on failure, and for those types
        assert!(PREVIEW.contains(PREVIEW_KEY) && PREVIEW.contains("[Circular]"));
        assert!(PREVIEW.contains("[Thrown: "));
        assert!(MEASURE.contains("bcmPreview(this, limit)"));
        assert!(!PREVIEW.contains("JSON.parse(bcmWellFormed(json))"));
        // An object inside a preview is its JSON form (#252), when it has one
        assert!(PREVIEW.contains("form = JSON.stringify(v)"));
        assert!(PREVIEW.contains("form.length <= limit) return JSON.parse(form)"));
        // And over the limit it is described as before
        let large = from_measured("object", Some("map"), json!({TOO_LARGE: 9}));
        assert!(large.truncated && !large.preview);
    }

    /// #264: every read of a preview is guarded, the root's too (an
    /// Error's own `stack` getter that throws dropped the whole preview),
    /// and a Map, a Set or a typed array is read through the built-in
    /// accessors, not a subclass's own. #262: a lone surrogate inside the
    /// answer is U+FFFD, which both browsers hand over.
    #[test]
    fn previews_guard_every_read() {
        assert!(PREVIEW.contains("const preview = item(root, 0)"));
        assert!(PREVIEW.contains("const stack = read(v, 'stack')"));
        assert!(PREVIEW.contains("message: item(read(v, 'message'), depth + 1)"));
        assert!(PREVIEW.contains("own(Map.prototype, 'size', v)"));
        assert!(PREVIEW.contains("first(Map.prototype.entries.call(v), 100)"));
        assert!(PREVIEW.contains("first(Set.prototype.values.call(v), 100)"));
        assert!(PREVIEW.contains("own(Object.getPrototypeOf(Int8Array.prototype), 'length', v)"));
        assert!(PREVIEW.contains("out[key] = item(read(v, key), depth + 1)"));
        assert!(PREVIEW.contains(
            "JSON.parse(bcmWellFormed(JSON.stringify({ __bcm_preview__: preview, __bcm_class__: label(root) })))"
        ));
        assert!(MEASURE.contains(
            r"json.replace(/\\(?:\\|u(d[89a-f][0-9a-f]{2}))/g, (m, half) => half ? '\\ufffd' : m)"
        ));
    }

    /// ISSUE-88: an exception's position outside the expression's lines is
    /// the evaluation's wrapper's (Firefox), or of a promise's settling
    /// (Chrome): it is left out; one inside is kept.
    #[test]
    fn positions_outside_the_expression_are_dropped() {
        let one_line = "Promise.reject(new Error('x'))";
        assert_eq!(
            within_expression("Error: x (line 2, column 17)", one_line),
            "Error: x"
        );
        assert_eq!(
            within_expression("SyntaxError: bad (line 306, column 40)", "1 +"),
            "SyntaxError: bad"
        );
        assert_eq!(
            within_expression("RangeError: r (line 1, column 10)", one_line),
            "RangeError: r (line 1, column 10)"
        );
        assert_eq!(
            within_expression("TypeError: t (line 2, column 3)", "a;\nb.c"),
            "TypeError: t (line 2, column 3)"
        );
        assert_eq!(within_expression("no position", "x"), "no position");
    }

    /// AUD-EV-12: a reply never carries more than `EVAL_MAX_CHARS`: a long
    /// string is cut and marked, a large object is described.
    #[test]
    fn large_results_are_bounded() {
        let long = Evaluation::json("string", None, json!("x".repeat(EVAL_MAX_CHARS + 5)));
        let body = long.bounded().to_json();
        assert_eq!(body["value"].as_str().unwrap().len(), EVAL_MAX_CHARS);
        assert_eq!(body["truncated"], true);
        assert_eq!(
            body["description"],
            format!(
                "string of {} characters; value holds the first {EVAL_MAX_CHARS}",
                EVAL_MAX_CHARS + 5
            )
        );
        let big: Vec<u32> = (0..60_000).collect();
        let array = Evaluation::json("object", Some("array"), json!(big));
        let body = array.bounded().to_json();
        assert_eq!(body["value"], Value::Null);
        assert_eq!(body["truncated"], true);
        assert!(
            body["description"]
                .as_str()
                .unwrap()
                .starts_with("too large to return ("),
            "{body}"
        );
        let small = Evaluation::json("number", None, json!(3));
        assert_eq!(small.bounded(), small);
    }

    fn chrome(key: &str) -> Value {
        let all: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/cdp/runtime-evaluate-remote-objects.json"
        ))
        .unwrap();
        all[key].clone()
    }

    /// EVL-01 / EVL-02 / EVL-03 (Chrome): values with a JSON form keep it;
    /// the others are described.
    #[test]
    fn cdp_remote_objects_become_evaluations() {
        let by_value = chrome("object_by_value")["value"].clone();
        let rows = [
            (
                from_cdp(&chrome("string")),
                json!({"value": "hi", "type": "string"}),
            ),
            (
                from_measured("object", None, by_value.clone()),
                json!({"value": by_value, "type": "object"}),
            ),
            (
                from_cdp(&chrome("node")),
                json!({"value": null, "type": "object", "subtype": "node", "description": "div#t.a.b"}),
            ),
            (
                from_cdp(&chrome("function")),
                json!({"value": null, "type": "function", "description": "function f(a){return a}"}),
            ),
            (
                from_cdp(&chrome("window")),
                json!({"value": null, "type": "object", "description": "Window"}),
            ),
            (
                from_cdp(&chrome("nan")),
                json!({"value": null, "type": "number", "description": "NaN"}),
            ),
            (
                from_cdp(&chrome("bigint")),
                json!({"value": null, "type": "bigint", "description": "10n"}),
            ),
            (
                from_cdp(&chrome("symbol")),
                json!({"value": null, "type": "symbol", "description": "Symbol(s)"}),
            ),
            (
                from_cdp(&chrome("undefined")),
                json!({"value": null, "type": "undefined"}),
            ),
            (
                from_cdp(&chrome("null")),
                json!({"value": null, "type": "object", "subtype": "null"}),
            ),
        ];
        for (evaluation, expected) in rows {
            assert_eq!(evaluation.to_json(), expected);
        }
    }

    /// EVL-03 (Chrome): an array or an array-like is asked of the page,
    /// which describes a list of nodes; one not read is described.
    #[test]
    fn cdp_array_likes_are_asked_of_the_page() {
        let node_list = json!({"type": "object", "subtype": "array", "className": "NodeList", "description": "NodeList(6)", "objectId": "o"});
        assert_eq!(cdp_reading(&node_list), Reading::Json);
        assert_eq!(
            from_cdp(&node_list).to_json(),
            json!({"value": null, "type": "object", "subtype": "array", "description": "NodeList(6)"})
        );
        assert_eq!(cdp_reading(&chrome("array")), Reading::Json);
        assert_eq!(cdp_reading(&chrome("node")), Reading::Described);
    }

    /// EVL-04 (Chrome): a thrown error or value is reported with what was
    /// thrown and its 1-based position.
    #[test]
    fn cdp_exceptions_name_what_was_thrown() {
        let error: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/cdp/runtime-evaluate-exception.json"
        ))
        .unwrap();
        assert_eq!(
            cdp_exception(&error["result"]["exceptionDetails"], 0),
            "ReferenceError: x_not_defined is not defined (line 1, column 1)"
        );
        let string: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/cdp/runtime-evaluate-throw-string.json"
        ))
        .unwrap();
        assert_eq!(
            cdp_exception(&string["result"]["exceptionDetails"], 0),
            "boom (line 1, column 7)"
        );
    }

    /// #229 (Chrome): an error thrown in a function another evaluation (or
    /// `new Function`) defined is placed at the call in the code, as one a
    /// page script's function threw: its frame has no URL either, but
    /// another script; a function the code defines keeps its own place.
    #[test]
    fn errors_of_functions_from_other_code_are_placed_at_the_call() {
        // Given what Chrome 158 answered after an evaluation defined evalBoom
        let chrome: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/cdp/runtime-evaluate-foreign-function.json"
        ))
        .unwrap();
        let error = |code: &str| {
            let thrown = cdp_exception(&chrome[code]["exceptionDetails"], 0);
            let form = crate::util::js::async_form(code);
            error_text(&thrown, code, form.awaits.then_some(&form))
        };
        let undefined = "TypeError: Cannot read properties of undefined (reading 'c')";
        let null =
            |key: &str| format!("TypeError: Cannot read properties of null (reading '{key}')");
        // Then an error of another script's function is placed at the call
        let at =
            |text: &str, line: u32, column: u32| format!("{text} (line {line}, column {column})");
        assert_eq!(error("0;\n\nevalBoom()"), at(undefined, 3, 1));
        assert_eq!(error("await 0;\n\nevalBoom()"), at(undefined, 3, 1));
        let built = "0;\n\nnew Function('return null.q')()";
        assert_eq!(error(built), at(&null("q"), 3, 30));
        assert_eq!(error("0;\n\npageBoom()"), at(&null("z"), 3, 1));
        assert_eq!(error("await 0;\n\npageBoom()"), at(&null("z"), 3, 1));
        // And one in a function of the code is placed in it
        assert_eq!(error("0;\n\npageBoom(() => null.w)"), at(&null("w"), 3, 21));
        let own = "const f = () => {\n  return null.k;\n};\nf()";
        assert_eq!(error(own), at(&null("k"), 2, 15));
        let own = "await 0;\nconst f = () => null.k;\nf()";
        assert_eq!(error(own), at(&null("k"), 2, 22));
    }

    /// #221 (Chrome): an exception of code that ran wrapped (top-level
    /// `await`) is placed in the agent's code: at the innermost frame of
    /// the evaluated code (the details of a rejection are 1-based, and a
    /// page script's line is not in the code), past the wrapper's
    /// additions; a position in the wrapper is left out.
    #[test]
    fn exceptions_of_wrapped_code_are_placed_in_the_code() {
        // Given what Chrome 158 answered for wrapped code
        let chrome: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/cdp/runtime-evaluate-top-level-await.json"
        ))
        .unwrap();
        let form = crate::util::js::async_form;
        let error = |code: &str| {
            let thrown = cdp_exception(&chrome[code]["exceptionDetails"], 0);
            error_text(&thrown, code, Some(&form(code)))
        };
        // Then the position is the one in the code
        assert_eq!(
            error("await 0;\n  nope_c;\n1"),
            "ReferenceError: nope_c is not defined (line 2, column 3)"
        );
        assert_eq!(
            error("await 0; nope_a"),
            "ReferenceError: nope_a is not defined (line 1, column 10)"
        );
        // And an error a page script threw is placed at the call
        assert_eq!(
            error("await 0; libThrow()"),
            "Error: in lib (line 1, column 10)"
        );
        // And a position in the wrapper is left out
        let code = "await 0; x";
        assert_eq!(
            error_text("Error: e (line 1, column 3)", code, Some(&form(code))),
            "Error: e"
        );
        assert_eq!(
            error_text("Error: e (line 1, column 3)", code, None),
            "Error: e (line 1, column 3)"
        );
    }
}
