//! The result of `evaluate_js` (and `evaluate_on_call_frame`), the same on
//! both browsers: `{value, type, subtype?, description?, truncated?}`.
//!
//! `type` is JavaScript's `typeof`; `subtype` refines objects with Chrome's
//! names (`array`, `null`, `node`, `date`, `regexp`, `map`, `set`, `error`,
//! `promise`...). `value` is the JSON form of the result: an object's is
//! what `JSON.stringify` gives in the page ([`READ`]), asked whatever its
//! kind (#246; `tests/differential/value_matrix.py` holds the kinds, with
//! `JSON.stringify` in the page as the oracle), and handed on as the text
//! the page gave: one string crosses the connection, and the reply holds
//! it as it is, so no parser's depth limit applies (a value nested 125
//! levels deep passed none of the protocol clients', #270). A value
//! without a JSON form (a function, a node, a Map, a Set, an Error, a
//! cycle...) has `value: null`, and `description` says what it was; the
//! agent's code turns it into data (`[...map]`). A thrown exception is a
//! tool error with what the browser reports of it. A result over
//! [`EVAL_MAX_CHARS`] is cut (strings) or described (objects) and marked
//! `truncated: true`.

use crate::handler::debugging::{PauseLocation, Paused};
use rust_mcp_sdk::schema::CallToolResult;
use serde_json::Value;
use serde_json::value::RawValue;
use std::time::Duration;
use tokio::time::Instant;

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

/// How long `evaluate_js` waits for the code's promise without
/// `timeout_ms`: what one protocol command waits (the clients' command
/// timeout), so the command itself awaits it.
pub(crate) const EVAL_WAIT: Duration = Duration::from_secs(10);

/// The longest `timeout_ms` of `evaluate_js`: as for `wait_for`, past it an
/// MCP client may give up on the call. Work that needs longer is split.
pub(crate) const EVAL_MAX_WAIT_MS: u64 = 30_000;

/// The longest one wait for a promise past [`EVAL_WAIT`]: below the
/// protocol clients' command timeout, so the wait (not the client) ends
/// it, and the next wait asks again.
pub(crate) const WAIT_STEP: Duration = Duration::from_secs(5);

/// How [`unfinished`] starts.
const NO_RESULT: &str = "no result after ";

/// Whether `error` is [`unfinished`]'s.
pub(crate) fn is_unfinished(error: &str) -> bool {
    error.starts_with(NO_RESULT)
}

/// Why an evaluation has no value after `waited`: its promise had not
/// settled, or a script still ran. It said "a promise that never
/// settles" when the promise only took longer (a loop of a few hundred
/// fetches), and the agent read it as a hang; it now says how to wait
/// longer, unless the wait was already the longest.
pub(crate) fn unfinished(waited: Duration) -> String {
    let longest = waited >= Duration::from_millis(EVAL_MAX_WAIT_MS);
    let advice = match longest {
        true => "split the work into shorter calls".to_string(),
        false => {
            format!("give it longer with timeout_ms (up to {EVAL_MAX_WAIT_MS}), or split the work")
        }
    };
    format!(
        "{NO_RESULT}{}: the code had not finished (the promise it returned had not settled, or a script still ran), and what it started may go on in the page. To get its value, {advice}.",
        crate::handler::arguments::duration_text(waited)
    )
}

/// [`unfinished`] on a page that is `paused` in the debugger, where a longer wait
/// does not help: Firefox settles some promises there (a `fetch`), so the code had its
/// time, and none that waits for a timer or a message (#466: nothing said so).
pub(crate) fn unfinished_while_paused(waited: Duration, paused: &Paused) -> String {
    let at = paused.0.as_ref().map(PauseLocation::at).unwrap_or_default();
    format!(
        "{NO_RESULT}{}: the page is paused in the debugger{at}, and its timers and messages, with the code that waits for them, go on only after 'resume'. Call 'resume' first, or read the paused frame with 'evaluate_on_call_frame'.",
        crate::handler::arguments::duration_text(waited)
    )
}

/// Why an evaluation has no value when the page navigated (or its tab
/// closed) while the code ran: Chrome answers "Inspected target navigated
/// or closed", Firefox "no such frame", or "no such handle" for a promise
/// awaited past one command (measured on both with code that navigates,
/// then awaits). The agent got those words as they were.
pub(crate) const NAVIGATED: &str = "the page navigated (or its tab closed) while the code ran, so it has no value; what the code did before still happened, and a navigation it started goes on. Call evaluate_js again once the new page loaded (wait_for); to navigate, navigate and reload wait for the load themselves.";

/// Waits for an evaluation's promise past one command's wait: `once` (one
/// command awaiting it) again and again, each wait at most [`WAIT_STEP`],
/// until one answers, or `limit` from `started` passed (`None`). A wait
/// that ends unanswered leaves nothing behind: the protocol clients free
/// a command dropped before its reply.
pub(crate) async fn until_settled<T, F: Future<Output = T>>(
    started: Instant,
    limit: Duration,
    mut once: impl FnMut() -> F,
) -> Option<T> {
    loop {
        let left = limit.saturating_sub(started.elapsed());
        if left.is_zero() {
            return None;
        }
        if let Ok(answer) = tokio::time::timeout(left.min(WAIT_STEP), once()).await {
            return Some(answer);
        }
    }
}

/// The name of [`READ`], which tells its frame in a stack from the page's.
pub(crate) const READER: &str = "browserControlMcpReadsAValue";

/// The page function that reads an object result (`this`), called with
/// [`EVAL_MAX_CHARS`] and the object's Chrome `subtype`. It answers the
/// JSON text of one of ([`from_read`]):
/// - `{json}`, its JSON form (`JSON.stringify`, so `toJSON` counts and
///   functions drop out, the same on every browser), with `class` for an
///   object that is not a plain one (`navigator` is `{}`, and `Navigator`
///   says why);
/// - `{chars}`, that form's length, when over the limit (a large object
///   never crosses the connection);
/// - `{label}` for one without a JSON form: a Map, a Set, a typed array or
///   an Error (by subtype: their form is `{}` whatever they hold, so they
///   are described as Chrome names them, `Map(2)`, `TypeError: bad`), a
///   window, a list of nodes (a `{}` per node), an object whose `toJSON`
///   gives nothing, an invalid `Date`, and one `JSON.stringify` throws on (a
///   cycle, a BigInt inside, a getter that throws), with the browser's words;
/// - with `subtype`, for a list of nodes, which Firefox names for two kinds
///   alone (a form's `elements` had none).
///
/// The answer is one string on both protocols, however deep the value
/// (#270), and a lone surrogate (`\ud800`, half of a pair) in it is U+FFFD
/// (#262: Chrome refused to hand over an object holding one). Every read
/// of the value is guarded.
///
/// It runs among the page's scripts, which may have names of their own (#459:
/// with a `class Map`, a Map lost its size): it names none but those it
/// declares (`util::js::builtins`), and the size of a Map, a Set or a typed
/// array, or the length of a list of nodes, is what the last of its prototypes
/// with that accessor gives, as a subclass may have its own (#264). A list of
/// nodes is the browser's: one of the page's may have the same tag.
/// It is named ([`READER`]), and an ordinary value is read without throwing
/// (#460: a list of nodes was told by what threw for any other value, which
/// paused the page with `pause_on_exceptions: "all"`).
pub(crate) const READ: &str = concat!(
    "function browserControlMcpReadsAValue(limit, subtype) { ",
    crate::util::js::builtins!(),
    " const wellFormed = json => json.replace(/\\\\(?:\\\\|u(d[89a-f][0-9a-f]{2}))/g, (m, half) => half ? '\\\\ufffd' : m); \
     const answer = read => wellFormed(JSON.stringify(read)); \
     const named = () => { try { return (this.constructor && this.constructor.name) || Object.prototype.toString.call(this).slice(8, -1); } catch (e) { return 'Object'; } }; \
     const own = key => { let get; \
         for (let proto = Object.getPrototypeOf(this), next; proto && (next = Object.getPrototypeOf(proto)); proto = next) \
             get = (Object.getOwnPropertyDescriptor(proto, key) || {}).get || get; \
         return get; }; \
     const label = () => { try { \
         if (subtype === 'map') return 'Map(' + own('size').call(this) + ')'; \
         if (subtype === 'set') return 'Set(' + own('size').call(this) + ')'; \
         if (subtype === 'typedarray') return named() + '(' + own('length').call(this) + ')'; \
         if (subtype === 'error') { const name = this.name, message = this.message; return (name || 'Error') + (message ? ': ' + message : ''); } \
         if (subtype === 'proxy') return 'Proxy'; \
         if (Array.isArray(this)) return 'Array(' + this.length + ')'; } catch (e) {} \
       return named(); }; \
     const tag = (() => { try { return Object.prototype.toString.call(this); } catch (e) { return ''; } })(); \
     const nodes = (() => { try { const length = / ((Radio)?NodeList|HTML(FormControls|Options)?Collection)]$/.test(tag) && own('length'); \
         return length && (() => {}).toString.call(length).includes('[native code]') ? length.call(this) : -1; } catch (e) { return -1; } })(); \
     if (tag === '[object Window]') return answer({ label: 'Window' }); \
     if (['map', 'set', 'typedarray', 'error'].includes(subtype)) return answer({ label: label() }); \
     if (nodes >= 0) return answer({ label: named() + '(' + nodes + ')', subtype: 'array' }); \
     let json; try { json = JSON.stringify(this); } catch (e) { let why; try { why = String(e); } catch (x) { why = 'unreadable'; } \
       return answer({ label: label() + ' (JSON.stringify threw: ' + why + ')' }); } \
     if (json === undefined) return answer({ label: named() }); \
     if (json === 'null' && tag === '[object Date]') return answer({ label: String(this) }); \
     if (json.length > limit) return answer({ chars: json.length }); \
     const proto = Object.getPrototypeOf(this), plain = proto === Object.prototype || proto === null || Array.isArray(this); \
     return answer(plain ? { json: wellFormed(json) } : { json: wellFormed(json), class: named() }); }"
);

/// How `evaluate_js` reads an object result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reading {
    /// Asked of the page ([`READ`]).
    Page,
    /// The browser's description: `value` is `null`.
    Described,
}

/// How an object of `subtype` (Chrome's names; `None` for a plain object
/// or a class instance) is read, on both browsers. Only the kinds the
/// browser describes well and whose JSON form is `{}` whatever they hold
/// are left to it: a kind not named here is asked of the page, as a
/// `Date` (its `toJSON`), a `Proxy` (its target's form) and an array-like
/// are; [`READ`] tells the lists of nodes among them.
pub(crate) fn reading(subtype: Option<&str>) -> Reading {
    match subtype {
        Some(
            "null" | "node" | "regexp" | "promise" | "weakmap" | "weakset" | "iterator"
            | "generator" | "arraybuffer" | "dataview" | "webassemblymemory" | "wasmvalue",
        ) => Reading::Described,
        _ => Reading::Page,
    }
}

/// What [`READ`] answers.
#[derive(Debug, Default, serde::Deserialize)]
struct Read {
    json: Option<String>,
    class: Option<String>,
    label: Option<String>,
    subtype: Option<String>,
    chars: Option<u64>,
}

/// The shared result of an object of `kind`/`subtype` from what [`READ`]
/// answered (`text`), `None` when that is not one of its answers.
pub(crate) fn from_read(kind: &str, subtype: Option<&str>, text: &str) -> Option<Evaluation> {
    let read: Read = serde_json::from_str(text).ok()?;
    if let Some(chars) = read.chars {
        return Some(Evaluation::too_large(kind, subtype, chars));
    }
    if let Some(json) = read.json {
        let evaluation = Evaluation::text(kind, subtype, json)?;
        return Some(Evaluation {
            description: read.class,
            ..evaluation
        });
    }
    let (label, subtype) = (read.label?, read.subtype.as_deref().or(subtype));
    Some(Evaluation::described(kind, subtype, &label))
}

/// An evaluation result in the shared shape.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Evaluation {
    /// The JSON form as compact text, `null` when the value has none. An
    /// object's is the page's own text, kept as it is ([`READ`]).
    pub(crate) json: String,
    /// `typeof` the value.
    pub(crate) kind: String,
    /// What kind of object, for objects.
    pub(crate) subtype: Option<String>,
    /// What the value was, when `value` cannot show it.
    pub(crate) description: Option<String>,
    /// `value` was cut or dropped for size (see [`EVAL_MAX_CHARS`]).
    pub(crate) truncated: bool,
}

/// The reply object, its keys in the order they were always printed.
#[derive(serde::Serialize)]
struct Body<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    subtype: Option<&'a str>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    truncated: bool,
    #[serde(rename = "type")]
    kind: &'a str,
    value: &'a RawValue,
}

impl Evaluation {
    /// A value with a JSON form the protocol gave (a primitive, a grip's).
    pub(crate) fn json(kind: &str, subtype: Option<&str>, value: Value) -> Self {
        Self {
            json: value.to_string(),
            kind: kind.to_string(),
            subtype: subtype.map(str::to_string),
            description: None,
            truncated: false,
        }
    }

    /// A value whose JSON form is the page's text `json`, `None` when that
    /// is not JSON. The text is checked, not parsed into a tree: its
    /// depth is the page's (#270).
    pub(crate) fn text(kind: &str, subtype: Option<&str>, json: String) -> Option<Self> {
        serde_json::from_str::<&RawValue>(&json).ok()?;
        Some(Self {
            json,
            ..Self::json(kind, subtype, Value::Null)
        })
    }

    /// A value without a JSON form, shown by `description`.
    pub(crate) fn described(kind: &str, subtype: Option<&str>, description: &str) -> Self {
        Self {
            description: Some(description.to_string()),
            ..Self::json(kind, subtype, Value::Null)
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

    /// The value as text: a string's own, anything else's JSON form (what
    /// an exception threw).
    pub(crate) fn as_text(&self) -> String {
        serde_json::from_str::<String>(&self.json).unwrap_or_else(|_| self.json.clone())
    }

    /// The result within [`EVAL_MAX_CHARS`]: a long string keeps its start,
    /// a larger JSON form is dropped for a description.
    pub(crate) fn bounded(&self) -> Self {
        if self.json.starts_with('"')
            && let Ok(text) = serde_json::from_str::<String>(&self.json)
        {
            let length = text.chars().count();
            if length <= EVAL_MAX_CHARS {
                return self.clone();
            }
            let start: String = text.chars().take(EVAL_MAX_CHARS).collect();
            return Self {
                json: Value::String(start).to_string(),
                description: Some(format!(
                    "string of {length} characters; value holds the first {EVAL_MAX_CHARS}"
                )),
                truncated: true,
                ..self.clone()
            };
        }
        let chars = self.json.chars().count();
        if chars <= EVAL_MAX_CHARS {
            return self.clone();
        }
        let chars = u64::try_from(chars).unwrap_or(u64::MAX);
        Self::too_large(&self.kind, self.subtype.as_deref(), chars)
    }

    /// The reply object as pretty JSON, `value` as compact as the page gave
    /// it.
    fn body_text(&self) -> String {
        let fallback = serde_json::from_str::<&RawValue>("null");
        let value = serde_json::from_str::<&RawValue>(&self.json).or(fallback);
        let Ok(value) = value else {
            return String::new();
        };
        let body = Body {
            description: self.description.as_deref(),
            subtype: self.subtype.as_deref(),
            truncated: self.truncated,
            kind: &self.kind,
            value,
        };
        serde_json::to_string_pretty(&body).unwrap_or_default()
    }

    /// The reply object, parsed (tests compare it).
    #[cfg(test)]
    pub(crate) fn to_json(&self) -> Value {
        serde_json::from_str(&self.body_text()).unwrap_or_default()
    }

    /// The tool reply: the bounded reply object.
    pub(crate) fn reply(&self) -> CallToolResult {
        CallToolResult::text_content(vec![self.bounded().body_text().into()])
    }
}

/// The error `evaluate_js` answers with for the exception text `message`
/// of `expression`: what the browser reported, and for code too long to
/// look for a top-level `await` in, why and what to do
/// ([`crate::util::top_level_await::over_limit_note`]). No line or column
/// is added: they pointed into the server's wrapper as often as into the
/// agent's code (#221, #229, #251).
pub(crate) fn error_text(message: &str, expression: &str) -> String {
    match crate::util::top_level_await::over_limit_note(expression) {
        Some(note) => format!("{}. {note}", message.trim_end_matches('.')),
        None => message.to_string(),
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
        _ => match (remote.get("value"), text("unserializableValue")) {
            (_, Some(special)) if kind == "number" => special_number(special),
            (Some(value), None) => Evaluation::json(kind, subtype, value.clone()),
            _ => Evaluation::described(kind, subtype, description),
        },
    }
}

/// A number the protocol hands over as text (`NaN`, `Infinity`,
/// `-Infinity`, `-0`), described by it; `-0` also has the JSON form
/// `JSON.stringify` gives it, `0` (#352). Both browsers' readers use it.
pub(crate) fn special_number(text: &str) -> Evaluation {
    let described = Evaluation::described("number", None, text);
    match text {
        "-0" => Evaluation {
            json: "0".to_string(),
            ..described
        },
        _ => described,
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
    use serde_json::json;

    /// AUD-EV-24: a promise awaited past one command's wait is asked for
    /// again after each unanswered wait, each at most WAIT_STEP, until it
    /// answers or the limit passes.
    #[tokio::test(start_paused = true)]
    async fn a_promise_is_awaited_in_steps_until_the_limit() {
        // Given a promise that settles during its fourth wait
        let started = Instant::now();
        let mut waits = 0;
        let settles_at = Duration::from_secs(17);
        let once = || {
            waits += 1;
            let left = settles_at.saturating_sub(started.elapsed());
            async move {
                tokio::time::sleep(left).await;
                "settled"
            }
        };
        // When it is awaited for 30 s
        let answer = until_settled(started, Duration::from_secs(30), once).await;
        // Then it answers once settled, after three waits of WAIT_STEP
        assert_eq!(answer, Some("settled"));
        assert_eq!(waits, 4);
        assert_eq!(started.elapsed(), settles_at);
        // And one that does not settle in time gives up at the limit
        let started = Instant::now();
        let never = || std::future::pending::<()>();
        let limit = Duration::from_millis(12_500);
        assert_eq!(until_settled(started, limit, never).await, None);
        assert_eq!(started.elapsed(), limit);
    }

    /// AUD-EV-24: an evaluation without a value in time says so without
    /// claiming its promise never settles, and how to wait longer (unless
    /// the wait was already the longest).
    #[test]
    fn an_unfinished_evaluation_says_how_to_wait_longer() {
        let short = unfinished(Duration::from_secs(10));
        assert!(short.starts_with("no result after 10 s: "), "{short}");
        assert!(!short.contains("never settles"), "{short}");
        assert!(short.contains("timeout_ms (up to 30000)"), "{short}");
        let longest = unfinished(Duration::from_secs(30));
        assert!(!longest.contains("timeout_ms"), "{longest}");
        assert!(longest.contains("split the work"), "{longest}");
    }

    /// What [`READ`] answers for a JSON form `value`, as its text.
    fn read_json(value: &Value) -> String {
        json!({"json": value.to_string()}).to_string()
    }

    /// ISSUE-43: only objects are read in the page; a symbol or a function
    /// keeps its description (it was read as `{}`).
    #[test]
    fn only_objects_are_read_in_the_page() {
        assert_eq!(cdp_reading(&json!({"type": "object"})), Reading::Page);
        let symbol = json!({"type": "symbol", "description": "Symbol(x)"});
        assert_eq!(cdp_reading(&symbol), Reading::Described);
        let function = json!({"type": "function"});
        assert_eq!(cdp_reading(&function), Reading::Described);
        let described = from_cdp(&symbol).to_json();
        assert_eq!(described["description"], "Symbol(x)");
    }

    /// #246: an object is asked of the page whatever its kind (a `Date`
    /// has a JSON form through `toJSON`, a `Proxy` its target's), but for
    /// the kinds the browser describes; and an object the page says has
    /// none is described.
    #[test]
    fn the_page_says_what_an_objects_json_form_is() {
        // Given the kinds of object Chrome names
        for subtype in [
            None,
            Some("array"),
            Some("date"),
            Some("proxy"),
            Some("map"),
            Some("error"),
        ] {
            // Then they are asked of the page
            assert_eq!(reading(subtype), Reading::Page, "{subtype:?}");
        }
        for subtype in ["node", "regexp", "promise", "weakmap", "arraybuffer"] {
            assert_eq!(reading(Some(subtype)), Reading::Described, "{subtype}");
        }
        // And a kind no list names is asked too
        assert_eq!(reading(Some("a-new-kind")), Reading::Page);
        // When the page answers a Date's form, with its class
        let date = json!({"json": "\"1970-01-01T00:00:00.000Z\"", "class": "Date"}).to_string();
        // Then it is the value
        assert_eq!(
            from_read("object", Some("date"), &date).unwrap().to_json(),
            json!({"value": "1970-01-01T00:00:00.000Z", "type": "object", "subtype": "date", "description": "Date"})
        );
        // When it answers a label (a list of nodes, a `toJSON` that gives nothing)
        let nodes = json!({"label": "NodeList(6)", "subtype": "array"}).to_string();
        // Then the object is described, as an array where the browser names no
        // kind for it too (`form.elements` on Firefox)
        assert_eq!(
            from_read("object", None, &nodes).unwrap().to_json(),
            json!({"value": null, "type": "object", "subtype": "array", "description": "NodeList(6)"})
        );
        assert!(READ.contains("if (json === undefined) return answer({ label: named() });"));
        assert!(READ.contains(
            "if (nodes >= 0) return answer({ label: named() + '(' + nodes + ')', subtype: 'array' });"
        ));
        // And what is no answer of READ's is none
        assert_eq!(from_read("object", None, "{\"other\": 1}"), None);
        assert_eq!(from_read("object", None, "not json"), None);
    }

    /// AUD-EV-02 / AUD-EV-12: READ answers the JSON form, named or too
    /// large, and the class of an object that is not a plain one
    /// (`navigator` and `new URL()` were `{}` without a word).
    #[test]
    fn read_answers_name_the_class() {
        assert!(READ.contains("json = JSON.stringify(this)"));
        assert!(READ.contains("if (json.length > limit) return answer({ chars: json.length });"));
        let navigator = json!({"json": "{}", "class": "Navigator"}).to_string();
        assert_eq!(
            from_read("object", None, &navigator).unwrap().to_json(),
            json!({"value": {}, "type": "object", "description": "Navigator"})
        );
        assert_eq!(
            from_read("object", Some("array"), &read_json(&json!([1])))
                .unwrap()
                .to_json(),
            json!({"value": [1], "type": "object", "subtype": "array"})
        );
        let large = from_read("object", None, "{\"chars\": 9}").unwrap();
        assert!(large.truncated && large.json == "null");
    }

    /// 1.1.0: a Map, a Set, a typed array or an Error is described as
    /// Chrome names it, `value: null` (it was previewed: ISSUE-88, #252,
    /// #258, #264); so is an object `JSON.stringify` throws on (a cycle, a
    /// BigInt inside, a getter that throws), with the browser's words.
    /// Every read is guarded, and the built-in accessors are used.
    #[test]
    fn values_without_a_json_form_are_described() {
        assert!(READ.contains(
            "if (['map', 'set', 'typedarray', 'error'].includes(subtype)) return answer({ label: label() });"
        ));
        for label in [
            "'Map(' + own('size')",
            "'Set(' + own('size')",
            "named() + '(' + own('length')",
        ] {
            assert!(READ.contains(label), "{label}");
        }
        assert!(READ.contains("label() + ' (JSON.stringify threw: ' + why + ')'"));
        assert!(!READ.contains("preview"));
        let map = json!({"label": "Map(2)"}).to_string();
        assert_eq!(
            from_read("object", Some("map"), &map).unwrap().to_json(),
            json!({"value": null, "type": "object", "subtype": "map", "description": "Map(2)"})
        );
        // #262: a lone surrogate in the answer is U+FFFD, which both
        // browsers hand over
        assert!(READ.contains(
            r"json.replace(/\\(?:\\|u(d[89a-f][0-9a-f]{2}))/g, (m, half) => half ? '\\ufffd' : m)"
        ));
        assert!(READ.contains("const answer = read => wellFormed(JSON.stringify(read));"));
    }

    /// #459: with a `class Map` of the page's, a Map was `Map`, without its
    /// size: what reads a value there names no global of theirs. Its frame is
    /// told from the page's by its name (#460).
    #[test]
    fn a_value_is_read_without_the_pages_names() {
        crate::util::js::assert_names_no_global(READ);
        assert!(READ.starts_with(&format!("function {READER}(")), "{READ}");
    }

    /// #270: a value nested deeper than any parser's limit (serde_json's
    /// is 128) is handed on as the page's text: it is checked, never
    /// parsed into a tree, and the reply holds it whole.
    #[test]
    fn deep_values_are_handed_on_as_text() {
        // Given an array nested 10 000 levels deep, as the page gives it
        let depth = 10_000;
        let json = format!("{}7{}", "[".repeat(depth), "]".repeat(depth));
        let read = json!({"json": json}).to_string();
        // When it is read
        let evaluation = from_read("object", Some("array"), &read).unwrap();
        // Then the reply holds it as it is
        let reply = evaluation.reply();
        let text = match &reply.content[0] {
            rust_mcp_sdk::schema::ContentBlock::TextContent(block) => block.text.clone(),
            other => panic!("{other:?}"),
        };
        assert!(
            text.contains(&format!("\"value\": {json}")),
            "{}",
            &text[..80]
        );
        // And text that is not JSON is no value
        assert_eq!(Evaluation::text("object", None, "[[1]".into()), None);
    }

    /// 1.1.0: an exception is what the browser reported, without a line
    /// and column (#221, #229, #251: they pointed into the server's own
    /// wrapper as often as into the code); long code adds why no `await`
    /// was looked for.
    #[test]
    fn errors_are_what_the_browser_reported() {
        let message = "ReferenceError: x is not defined";
        assert_eq!(error_text(message, "x"), message);
        let long = format!(
            "{}x",
            " ".repeat(crate::util::top_level_await::MAX_PARSED_LEN)
        );
        assert!(error_text(message, &long).starts_with("ReferenceError: x is not defined. Note: "));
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
                from_read("object", None, &read_json(&by_value)).unwrap(),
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

    /// #352: `-0` has the JSON form `JSON.stringify` gives it, `0`, and
    /// keeps its description; the numbers without one stay `null`.
    #[test]
    fn negative_zero_has_the_json_form_zero() {
        // Given the numbers Chrome hands over as text
        let number = |text: &str| json!({"type": "number", "unserializableValue": text, "description": text});
        // Then -0 is 0, described as -0
        assert_eq!(
            from_cdp(&number("-0")).to_json(),
            json!({"value": 0, "type": "number", "description": "-0"})
        );
        // And the others have no JSON form
        for text in ["NaN", "Infinity", "-Infinity"] {
            assert_eq!(
                from_cdp(&number(text)).to_json(),
                json!({"value": null, "type": "number", "description": text})
            );
        }
    }

    /// EVL-03 (Chrome): an array or an array-like is asked of the page,
    /// which describes a list of nodes; one not read is described.
    #[test]
    fn cdp_array_likes_are_asked_of_the_page() {
        let node_list = json!({"type": "object", "subtype": "array", "className": "NodeList", "description": "NodeList(6)", "objectId": "o"});
        assert_eq!(cdp_reading(&node_list), Reading::Page);
        assert_eq!(
            from_cdp(&node_list).to_json(),
            json!({"value": null, "type": "object", "subtype": "array", "description": "NodeList(6)"})
        );
        assert_eq!(cdp_reading(&chrome("array")), Reading::Page);
        assert_eq!(cdp_reading(&chrome("node")), Reading::Described);
    }

    /// EVL-04 (Chrome): a thrown error or value is reported with what was
    /// thrown.
    #[test]
    fn cdp_exceptions_name_what_was_thrown() {
        let error: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/cdp/runtime-evaluate-exception.json"
        ))
        .unwrap();
        assert_eq!(
            cdp_thrown(&error["result"]["exceptionDetails"]),
            "ReferenceError: x_not_defined is not defined"
        );
        let string: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/cdp/runtime-evaluate-throw-string.json"
        ))
        .unwrap();
        assert_eq!(cdp_thrown(&string["result"]["exceptionDetails"]), "boom");
    }
}
