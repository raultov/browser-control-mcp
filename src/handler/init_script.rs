//! The `init_script` of `navigate` and `reload` (#382): JavaScript that runs
//! in each new document of a tab before the page's own scripts, until
//! another replaces it. Here is what both browsers share: a tab's state, the
//! replies' notes and the errors. Chrome runs the script itself
//! (`cdp_domains::page::init_script`), Firefox a function around it
//! (`backend::bidi::init_script`).

use serde_json::Value;
use std::collections::HashMap;

/// The URL the script names itself with (its sourceURL): what it logs and
/// throws is listed at this URL, so it is not taken for the page's.
pub(crate) const URL: &str = "browser-control-mcp://init_script";

/// `script` naming itself [`URL`].
pub(crate) fn named(script: &str) -> String {
    format!("{script}\n//# sourceURL={URL}")
}

/// What the reply of a load says while the tab has an init script, so that
/// a later load is not a surprise.
const SET: &str = "init_script is set: it runs before the scripts of each page this tab loads, until another replaces it ('' removes it)";

/// What it says once a call took it back.
const REMOVED: &str = "no init_script is set any more";

/// What it adds as the script is set, on Firefox, when the server cannot
/// read the names it declares (see [`InitScript::names_unread`]).
const NAMES_UNREAD: &str = "the page does not see what it declares with let, const or class at its top level, as it is over 64 KiB or the server cannot parse it: assign to window what the page needs";

/// The init script of a tab.
#[derive(Debug, Default)]
pub(crate) struct InitScript {
    /// The script, if one is set.
    pub(crate) source: Option<String>,
    /// The browser's id of the script by where it was added, to take it
    /// back: on Chrome the targets that run it (the tab's, and its frames'
    /// of another origin), on Firefox the tab's context.
    pub(crate) ids: HashMap<String, String>,
    /// On Firefox, whether the names an `eval` of the script keeps to itself
    /// could not be read, to give them to the page.
    pub(crate) names_unread: bool,
}

impl InitScript {
    /// The note of the reply of a load that was given `asked` as its
    /// `init_script`, if any is due.
    pub(crate) fn note(&self, asked: Option<&str>) -> Option<String> {
        match (&self.source, asked) {
            (Some(_), Some(_)) if self.names_unread => Some(format!("{SET}; {NAMES_UNREAD}")),
            (Some(_), _) => Some(SET.to_string()),
            (None, Some(_)) => Some(REMOVED.to_string()),
            (None, None) => None,
        }
    }
}

/// The script an `init_script` argument asks for; none for an empty one,
/// which takes back the tab's.
pub(crate) fn asked(argument: &str) -> Option<&str> {
    (!argument.trim().is_empty()).then_some(argument)
}

/// How an error of setting the script starts.
pub(crate) const NOT_SET: &str = "'init_script' could not be set, and nothing was loaded";

/// How an error of taking it back starts: the tab still has it.
pub(crate) const NOT_REMOVED: &str = "'init_script' could not be removed, and nothing was loaded";

/// The error of a script that is not JavaScript, from the browser's `error`
/// and its position (from 1), when it says one: refused when it is given,
/// as the browsers report it later as an error of the page's.
pub(crate) fn does_not_compile(error: &str, line: Option<u64>, column: Option<u64>) -> String {
    let at = match (line, column) {
        (Some(line), Some(column)) => format!(" (line {line}, column {column})"),
        (Some(line), None) => format!(" (line {line})"),
        _ => String::new(),
    };
    format!("{NOT_SET}: {error}{at}")
}

/// [`does_not_compile`] of a CDP `exceptionDetails`, which counts from 0.
pub(crate) fn from_exception(details: &Value) -> String {
    let said = details.pointer("/exception/description");
    let said = said.or_else(|| details.get("text")).and_then(Value::as_str);
    let from_one = |key: &str| details[key].as_u64().map(|n| n + 1);
    does_not_compile(
        said.unwrap_or("it does not compile"),
        from_one("lineNumber"),
        from_one("columnNumber"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// #382: each load's reply says while a script is set, and once a call
    /// took it back; nothing otherwise. An empty argument takes it back.
    #[test]
    fn the_replies_say_whether_a_script_is_set() {
        let mut script = InitScript::default();
        assert_eq!(script.note(None), None);
        assert_eq!(script.note(Some("")).as_deref(), Some(REMOVED));
        script.source = Some("window.x = 1".into());
        for given in [None, Some("window.x = 1")] {
            assert_eq!(script.note(given).as_deref(), Some(SET));
        }
        assert_eq!((asked(""), asked(" \n")), (None, None));
        assert_eq!(asked("f()"), Some("f()"));
    }

    /// #382: a script that does not compile is refused with the browser's
    /// error, its line and column counted from 1.
    #[test]
    fn a_script_that_does_not_compile_says_where() {
        let details = json!({"text": "Uncaught", "lineNumber": 0, "columnNumber": 8,
            "exception": {"description": "SyntaxError: Unexpected token '='"}});
        assert_eq!(
            from_exception(&details),
            "'init_script' could not be set, and nothing was loaded: SyntaxError: Unexpected token '=' (line 1, column 9)"
        );
        assert_eq!(
            does_not_compile("E", Some(3), None),
            format!("{NOT_SET}: E (line 3)")
        );
        assert_eq!(
            from_exception(&json!({"text": "T"})),
            format!("{NOT_SET}: T")
        );
    }
}
