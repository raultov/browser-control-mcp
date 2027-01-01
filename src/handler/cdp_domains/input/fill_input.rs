use super::gesture;
use super::keys::{Key, Modifier, Shortcut};
use crate::handler::McpHandler;
use crate::handler::cdp_domains::cdp_target::CdpTarget;
use crate::handler::interruption::{Blockable, Interruption};
use crate::handler::page_wait;
use crate::util::js::FillMode;
use rust_mcp_sdk::{
    macros,
    schema::{CallToolError, CallToolRequestParams, CallToolResult},
};
use serde_json::{Value, json};

#[macros::mcp_tool(
    name = "fill_input",
    description = "Types into a text field, textarea or contenteditable, replacing its content (or after it with append), key by key so the page's handlers run. Also picks <select> options by value or label, and sets date, time, range and colour inputs (YYYY-MM-DD, HH:MM, a number, #rrggbb). For several fields at once use fill_form."
)]
#[derive(Debug, ::serde::Deserialize, ::serde::Serialize, macros::JsonSchema)]
pub struct FillInputTool {
    /// Default: 'default'.
    pub instance_id: Option<String>,
    /// Default: the active tab.
    pub tab_id: Option<String>,
    /// A snapshot ref (e12) or a CSS selector.
    pub selector: String,
    /// Text to type, or a `<select>` option's value or label (`<select multiple>`: one per line, exactly those selected).
    pub text: String,
    /// Type after the current content instead of replacing it. Default: false.
    pub append: Option<bool>,
}

/// What is left after the preparation snippet (`util::js::prepare_fill`).
pub(crate) enum FillStart {
    /// The field is focused, empty or with the caret at the end: click
    /// `click` (the visible container of an editor whose input has no box:
    /// Monaco takes the focus only from its own mouse handling), press
    /// `keys` (an editor of its own selects its content or reaches its end
    /// the way a user does), then type `prefix` (what an appended field
    /// without a caret held, such as a number field, emptied to be
    /// retyped) and the text.
    Type {
        click: Option<(f64, f64)>,
        prefix: String,
        keys: Vec<Shortcut>,
        /// A textarea or contenteditable: a newline is the Enter key.
        multiline: bool,
    },
    /// Nothing to type: a `<select>` option was picked, or a value set
    /// (date, time, range, colour); the reply.
    Done(CallToolResult),
    /// A `<select>` option was picked (`chosen`), or a value set
    /// (`valued`), without the page's events yet: the preparation's value,
    /// for [`crate::util::js::fill_dispatch`] to send them.
    Dispatch(Value),
}

/// Reads the preparation snippet's `{status}`; anything that must not be
/// typed into is an error, so the text never lands in another element.
pub(crate) fn fill_start(value: &Value, selector: &str) -> Result<FillStart, CallToolError> {
    match value["status"].as_str() {
        Some("ready") => Ok(FillStart::Type {
            click: value["click"]["x"]
                .as_f64()
                .zip(value["click"]["y"].as_f64()),
            prefix: value["prefix"].as_str().unwrap_or_default().to_string(),
            keys: shortcuts(value)?,
            multiline: value["multiline"].as_bool().unwrap_or(false),
        }),
        Some("selected") => Ok(FillStart::Done(selected_reply(
            value["count"].as_u64(),
            selector,
        ))),
        Some("set") => Ok(FillStart::Done(set_reply(value, selector))),
        Some("chosen" | "valued") => Ok(FillStart::Dispatch(value.clone())),
        Some("rejected") => Err(CallToolError::from_message(format!(
            "'{selector}' did not take the text: it expects {}; nothing was changed.",
            value["format"].as_str().unwrap_or("another format")
        ))),
        Some("not_editable") => Err(CallToolError::from_message(format!(
            "Element '{selector}' is not editable ({}); nothing was typed.",
            value["reason"].as_str().unwrap_or("unknown reason")
        ))),
        Some("focus_blocked") => Err(CallToolError::from_message(format!(
            "Element '{selector}' cannot take the focus: {}; nothing was typed.",
            super::FOCUS_BLOCKED
        ))),
        Some("no_option") => {
            let options: Vec<&str> = value["options"]
                .as_array()
                .map(|o| o.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            // The text is the agent's, never repeated (#346): a line of a
            // multiple select's is named by its number.
            let which = value["line"].as_u64().map_or_else(
                || "that value or label".to_string(),
                |line| format!("the value or label of line {line} of the text"),
            );
            Err(CallToolError::from_message(format!(
                "No option of '{selector}' has {which}; nothing was changed. Options: {}.",
                options.join(", ")
            )))
        }
        _ => Err(CallToolError::from_message(format!(
            "Element not found for selector: {selector}{}",
            crate::util::js::ref_hint(selector)
        ))),
    }
}

/// The keys the preparation snippet asks for (`keys: [{key, modifiers}]`).
fn shortcuts(value: &Value) -> Result<Vec<Shortcut>, CallToolError> {
    let Some(keys) = value["keys"].as_array() else {
        return Ok(Vec::new());
    };
    keys.iter()
        .map(|entry| {
            let name = entry["key"].as_str().unwrap_or_default();
            let key = super::keys::key(name).map_err(CallToolError::from_message)?;
            let held = serde_json::from_value(entry["modifiers"].clone()).unwrap_or_default();
            Ok((key, held))
        })
        .collect()
}

/// The reply once a `<select>` option was picked, or `count` options of a
/// `<select multiple>`.
pub(crate) fn selected_reply(count: Option<u64>, selector: &str) -> CallToolResult {
    let what = match count {
        None => "the option matching the text".to_string(),
        Some(1) => "1 option, one per line of the text,".to_string(),
        Some(count) => format!("{count} options, one per line of the text,"),
    };
    CallToolResult::text_content(vec![
        format!("Successfully selected {what} in '{selector}'.").into(),
    ])
}

/// The reply once a date, time, range or colour input got its value: a
/// note when the input holds another one (a range snaps to its step and
/// bounds, a colour is lowercased).
fn set_reply(value: &Value, selector: &str) -> CallToolResult {
    let mut text = format!("Successfully set the value of '{selector}'.");
    if value["matches"] == false {
        let held = value["value"].as_str().unwrap_or_default();
        text.push_str(&format!(
            "\nNote: '{selector}' holds {held:?}: the input adjusted the value (a range keeps to its step and bounds)."
        ));
    }
    CallToolResult::text_content(vec![text.into()])
}

/// The reply from the result snippet (`util::js::fill_result`): an error
/// when the field ended empty (it rejected the text), a note when it holds
/// something else. Neither repeats the text, which may be a password.
pub(crate) fn fill_reply(value: &Value, selector: &str) -> Result<CallToolResult, CallToolError> {
    if value["status"].as_str() != Some("done") {
        return Err(CallToolError::from_message(format!(
            "Element '{selector}' disappeared while typing (the page replaced it)."
        )));
    }
    let done = if value["append"].as_bool() == Some(true) {
        format!("Successfully appended text to '{selector}'.")
    } else {
        format!("Successfully filled input '{selector}' with text.")
    };
    if value["matches"].as_bool() == Some(true) {
        return Ok(CallToolResult::text_content(vec![done.into()]));
    }
    if value["unchecked"].as_bool() == Some(true) {
        return Ok(CallToolResult::text_content(vec![
            format!("{done}\nNote: '{selector}' is an editor of its own (such as Monaco): its content could not be read back, so the text was typed but not checked.").into(),
        ]));
    }
    if let Some(others) = value["others"].as_u64().filter(|n| *n > 0) {
        return Ok(CallToolResult::text_content(vec![
            format!("{done}\nNote: the page moved the focus on while typing (a code split over several boxes, for example): '{selector}' took the start of the text and {others} other field(s) the rest.").into(),
        ]));
    }
    if value["lost"].as_bool() == Some(true) {
        return Err(CallToolError::from_message(format!(
            "Element '{selector}' cannot take focus (hidden or inert, or it gives the focus away): it lost the focus while typing, so the text did not fully reach it."
        )));
    }
    let empty = value["empty"].as_bool() == Some(true);
    if value["rejected"].as_bool().unwrap_or(empty) {
        let state = if empty { "is empty" } else { "did not change" };
        return Err(CallToolError::from_message(format!(
            "'{selector}' {state} after typing: the field rejected the text (for example letters in a number field, or a date field that needs its own format). Set the value with 'evaluate_js' instead."
        )));
    }
    Ok(CallToolResult::text_content(vec![
        format!("{done}\nNote: the field holds something other than the text (the page or the field reformatted it, for example a mask or maxlength).").into(),
    ]))
}

/// Whether `c` is inserted as text instead of typed as a key, on every
/// browser: a control character (a tab, a newline in a one-line field),
/// which no key of a keyboard types. As a key, Chrome would press Tab or
/// Enter, moving the focus or submitting the form, and Firefox a key named
/// after the character (#216). The page sees `input` (after `beforeinput`
/// on Chrome only) and no keydown, keypress or keyup. A newline in a
/// textarea or contenteditable (`multiline`) is not one of them: it is the
/// Enter key, as a user types it (ISSUE-81). Chrome inserts with
/// `Input.insertText` ([`typing`]), Firefox from script
/// ([`crate::backend::bidi::page::type_text`]).
pub(crate) fn inserted_as_text(c: char, multiline: bool) -> bool {
    c.is_control() && !(c == '\n' && multiline)
}

/// The CDP command that types `c`, and its events: the key press that types it, so the
/// page sees keydown, keypress, beforeinput, input and keyup and its
/// handlers can cancel the key, as on Firefox (BiDi key actions;
/// `Input.insertText` skipped every key event). In a textarea or
/// contenteditable (`multiline`) a newline is the Enter key, as a user
/// types it (ISSUE-81). A character [`inserted_as_text`] is inserted with
/// `Input.insertText`.
fn typing(c: char, multiline: bool) -> (&'static str, Vec<Value>) {
    let key = c.to_string();
    let method = "Input.dispatchKeyEvent";
    if c == '\n' && multiline {
        let enter = json!({"key": "Enter", "code": "Enter", "windowsVirtualKeyCode": 13});
        let mut down = enter.clone();
        down["type"] = json!("keyDown");
        (down["text"], down["unmodifiedText"]) = (json!("\r"), json!("\r"));
        let mut up = enter;
        up["type"] = json!("keyUp");
        return (method, vec![down, up]);
    }
    if inserted_as_text(c, multiline) {
        return ("Input.insertText", vec![json!({"text": key})]);
    }
    let down = json!({"type": "keyDown", "key": key, "text": key, "unmodifiedText": key});
    (method, vec![down, json!({"type": "keyUp", "key": key})])
}

/// What a fill did: its reply, and what blocked the page once the value
/// was in (a dialog the field's handlers opened), if anything.
pub(crate) struct Filled {
    pub(crate) done: CallToolResult,
    pub(crate) blocked: Option<Interruption>,
}

impl Filled {
    fn done(done: CallToolResult) -> Self {
        Self {
            done,
            blocked: None,
        }
    }

    /// The reply, noting what blocked the page (the fill happened), as a
    /// click's reply does.
    pub(crate) fn reply(self) -> CallToolResult {
        let Some(blocked) = self.blocked else {
            return self.done;
        };
        let text = self
            .done
            .content
            .first()
            .and_then(|c| c.as_text_content().ok());
        let text = text.map(|t| t.text.as_str()).unwrap_or_default();
        CallToolResult::text_content(vec![blocked.appended_to(text).into()])
    }
}

/// What a fill needs from a browser. Each step answers what blocked the
/// page before it answered, if anything (a dialog a handler opened): the
/// page runs nothing more until then, and the step's effect comes then.
pub(crate) trait FillOps {
    /// Runs the preparation snippet ([`crate::util::js::prepare_fill`]).
    async fn prepare(&self, expression: &str) -> Result<Blockable<Value>, CallToolError>;
    /// Runs a `util::js` snippet, by value.
    async fn snippet(&self, expression: &str) -> Result<Blockable<Value>, CallToolError>;
    /// Clicks the viewport point `point` (an editor's box).
    async fn click(&self, point: (f64, f64)) -> Result<Option<Interruption>, CallToolError>;
    /// Presses `key` with `held` down.
    async fn press(
        &self,
        key: &Key,
        held: &[Modifier],
    ) -> Result<Option<Interruption>, CallToolError>;
    /// Types `text` into the focused element; what blocked the page
    /// meanwhile, if anything: how much of the text reached the field is
    /// then not known.
    async fn type_text(
        &self,
        text: &str,
        multiline: bool,
    ) -> Result<Option<Interruption>, CallToolError>;
}

/// Fills the element `selector` names with `text` through `ops`
/// (`fill_input`, and each field of `fill_form`, on every browser). A
/// dialog a handler opens (#307) is noted when the value is in (an option
/// picked, a value set, the text typed), and fails the fill when it came
/// before (as the field was readied) or while the text was typed: a
/// browser drops the keys it sends to a page a dialog blocks (Chrome all
/// of them; Firefox those of a dialog a timer opened, measured on Firefox
/// 162: `ab` of ten characters), and the field cannot be read back.
pub(crate) async fn fill_with(
    ops: &impl FillOps,
    selector: &str,
    text: &str,
    mode: FillMode,
) -> Result<Filled, CallToolError> {
    let prepare = crate::util::js::prepare_fill(selector, text, mode);
    let prepared = ops.prepare(&prepare).await?;
    let prepared = prepared.map_err(|blocked| nothing_typed(&blocked, selector))?;
    // A statement of its own: the tool error type is not `Send`.
    let start = fill_start(&prepared, selector)?;
    // The field was focused and emptied, or an option was picked.
    crate::handler::stay_local::acts().await;
    let (click, prefix, keys, multiline) = match start {
        FillStart::Type {
            click,
            prefix,
            keys,
            multiline,
        } => (click, prefix, keys, multiline),
        FillStart::Done(reply) => return Ok(Filled::done(reply)),
        FillStart::Dispatch(applied) => return dispatched(ops, selector, text, &applied).await,
    };
    readied(ops, selector, click, &keys).await?;
    let typed = format!("{prefix}{text}");
    // Statements of their own: the tool error type is not `Send`.
    let typing = ops.type_text(&typed, multiline).await?;
    if let Some(blocked) = typing {
        return Err(match blocked {
            Interruption::Missed(_) => nothing_typed(&blocked, selector),
            _ => typing_stopped(&blocked, selector),
        });
    }
    let check = crate::util::js::fill_result(selector, text, mode);
    let checked = ops.snippet(&check).await?;
    let blocked = match checked {
        Ok(value) => return fill_reply(&value, selector).map(Filled::done),
        Err(blocked) => blocked,
    };
    let done = match mode {
        FillMode::Append => format!("Successfully appended text to '{selector}'"),
        FillMode::Replace => format!("Successfully filled input '{selector}' with text"),
    };
    Ok(Filled {
        done: CallToolResult::text_content(vec![
            format!("{done} (not read back: the page blocked).").into(),
        ]),
        blocked: Some(blocked),
    })
}

/// The click and the keys that ready an editor of its own for the text
/// (see [`FillStart::Type`]): a dialog they open fails the fill, nothing
/// typed.
async fn readied(
    ops: &impl FillOps,
    selector: &str,
    click: Option<(f64, f64)>,
    keys: &[Shortcut],
) -> Result<(), CallToolError> {
    if let Some(point) = click
        && let Some(blocked) = ops.click(point).await?
    {
        return Err(nothing_typed(&blocked, selector));
    }
    for (key, held) in keys {
        if let Some(blocked) = ops.press(key, held).await? {
            return Err(nothing_typed(&blocked, selector));
        }
    }
    Ok(())
}

/// The events of an option picked or a value set (`applied`, what the
/// preparation answered), and the reply: one a dialog of the page's
/// handlers interrupted is noted, the value being in.
async fn dispatched(
    ops: &impl FillOps,
    selector: &str,
    text: &str,
    applied: &Value,
) -> Result<Filled, CallToolError> {
    let dispatch = crate::util::js::fill_dispatch(selector, text);
    match ops.snippet(&dispatch).await? {
        Ok(value) => match fill_start(&value, selector)? {
            FillStart::Done(reply) => Ok(Filled::done(reply)),
            _ => Err(CallToolError::from_message(format!(
                "Element '{selector}' disappeared before its events were sent (the page replaced it)."
            ))),
        },
        Err(blocked) => Ok(Filled {
            done: match applied["status"].as_str() {
                Some("chosen") => selected_reply(applied["count"].as_u64(), selector),
                _ => CallToolResult::text_content(vec![
                    format!("Successfully set the value of '{selector}'.").into(),
                ]),
            },
            blocked: Some(blocked),
        }),
    }
}

/// The error of a fill the page blocked as the field was readied, before
/// any of the text was typed.
fn nothing_typed(blocked: &Interruption, selector: &str) -> CallToolError {
    CallToolError::from_message(blocked.after(&format!(
        "Nothing was typed into '{selector}': the page blocked as the field was readied for the text (focused, and emptied unless appending)"
    )))
}

/// The error of a fill the page blocked while the text was typed.
fn typing_stopped(blocked: &Interruption, selector: &str) -> CallToolError {
    CallToolError::from_message(blocked.after(&format!(
        "The page blocked while '{selector}' was typed into, so the field may hold only part of the text: read it once the page runs again, and fill it again if so"
    )))
}

impl FillInputTool {
    /// Whether the text replaces the content or follows it.
    pub(crate) fn mode(&self) -> FillMode {
        if self.append == Some(true) {
            FillMode::Append
        } else {
            FillMode::Replace
        }
    }

    pub async fn handle(
        params: CallToolRequestParams,
        handler: &McpHandler,
    ) -> Result<CallToolResult, CallToolError> {
        let ids = |a: &Self| (a.instance_id.clone(), a.tab_id.clone());
        let (args, target) = crate::handler::args_and_target(params, handler, ids, |a: &Self| {
            Some(a.selector.clone())
        })
        .await?;
        let filled = fill_with(&target, &args.selector, &args.text, args.mode());
        filled.await.map(Filled::reply)
    }
}

/// Lets the page run the tasks its focus handlers queued (a timer of 0): a
/// page whose scripts are off has none.
fn yielding() -> String {
    let scripts_off = crate::util::js::SCRIPTS_OFF;
    let wait = format!("if (!({scripts_off})) await until(200, done => setTimeout(done))");
    crate::util::js::waiting(&wait, "true")
}

/// A Chrome tab's fill steps.
impl FillOps for CdpTarget {
    /// Focuses and readies the field; when text is to be typed, then lets
    /// the page run what its focus queued. An editor may put its caret back
    /// with a timer once focused (CodeMirror), and Chrome runs input before
    /// timers: sent at once, the text met the caret moving mid-text
    /// (`ch-typedri` for `rich-typed`, measured on Chrome 158 with a page
    /// just loaded, whose window took the focus with the field: the timer
    /// queued as the field was focused ran 5 ms later, after the first
    /// keys; 1.6.0 and 1.7.0 alike). The page is shown while an input
    /// action runs (#298), so the timer waits for no 1 s wake-up.
    async fn prepare(&self, expression: &str) -> Result<Blockable<Value>, CallToolError> {
        let prepared = super::focusing_snippet(self, expression).await?;
        let typing = prepared
            .as_ref()
            .is_ok_and(|value| value["status"] == "ready");
        if typing {
            let params = json!({"expression": yielding(), "awaitPromise": true});
            let yielded = self.evaluate_own_interruptible(params);
            let yielded = page_wait::ticking(yielded, |tick| page_wait::run(self, tick));
            if let Err(blocked) = crate::handler::unless_blocked(yielded.await)? {
                return Ok(Err(blocked));
            }
        }
        Ok(prepared)
    }

    async fn snippet(&self, expression: &str) -> Result<Blockable<Value>, CallToolError> {
        crate::handler::snippet_unless_blocked(self, expression).await
    }

    async fn click(&self, point: (f64, f64)) -> Result<Option<Interruption>, CallToolError> {
        let once = super::click_element::ClickOptions::default();
        super::click_element::press_and_release(self, point, &once).await
    }

    async fn press(
        &self,
        key: &Key,
        held: &[Modifier],
    ) -> Result<Option<Interruption>, CallToolError> {
        let pressing = super::press_key::press(self, key, held);
        super::keys::holding(self, held, pressing).await
    }

    /// Key by key ([`typing`]), stopping where the page blocked (a key's
    /// handler opened a dialog, or hit a breakpoint): Chrome drops the input
    /// sent while it is.
    async fn type_text(
        &self,
        text: &str,
        multiline: bool,
    ) -> Result<Option<Interruption>, CallToolError> {
        let mut typed = false;
        for c in text.chars() {
            let (method, events) = typing(c, multiline);
            let sent = match typed {
                true => gesture::typed(self, method, events).await?,
                false => gesture::sent(self, method, events).await?,
            };
            match sent {
                None => typed = true,
                // The page got what was typed before.
                Some(Interruption::Missed(by)) if typed => return Ok(Some(*by)),
                blocked => return Ok(blocked),
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::cdp_domains::own_world::snippet_of;
    use rust_mcp_sdk::schema::CallToolRequestParams;
    use serde_json::json;

    /// ISSUE-81 (Chrome): a newline in a textarea or contenteditable is the
    /// Enter key, so the page sees it; in a one-line field it stays text
    /// (Enter would submit the form).
    #[test]
    fn newlines_are_enter_in_multiline_fields() {
        let (_, enter) = typing('\n', true);
        assert_eq!(enter.len(), 2);
        assert_eq!(enter[0]["key"], "Enter");
        assert_eq!(enter[0]["text"], "\r");
        assert_eq!(enter[0]["windowsVirtualKeyCode"], 13);
        assert_eq!(enter[1]["type"], "keyUp");
        assert_eq!(
            typing('\n', false),
            ("Input.insertText", vec![json!({"text": "\n"})])
        );
        assert_eq!(typing('a', true).1[0]["key"], "a");
        let ready = json!({"status": "ready", "prefix": "", "keys": [], "multiline": true});
        assert!(matches!(
            fill_start(&ready, "#t"),
            Ok(FillStart::Type {
                multiline: true,
                ..
            })
        ));
    }

    /// #216: the characters inserted as text are the same on every browser:
    /// control characters, but a newline in a textarea or contenteditable.
    #[test]
    fn control_characters_are_inserted_as_text() {
        assert!(inserted_as_text('\t', true) && inserted_as_text('\t', false));
        assert!(inserted_as_text('\n', false) && !inserted_as_text('\n', true));
        assert!(inserted_as_text('\r', true) && inserted_as_text('\u{1}', false));
        assert!(!inserted_as_text('a', false) && !inserted_as_text(' ', true));
        assert_eq!(
            typing('\t', true),
            ("Input.insertText", vec![json!({"text": "\t"})])
        );
    }

    #[tokio::test]
    async fn test_fill_input_params_deserialization() {
        let params: Result<CallToolRequestParams, _> = serde_json::from_value(json!({
            "name": "fill_input",
            "arguments": {
                "selector": "#username",
                "text": "my_user"
            }
        }));
        assert!(params.is_ok());
    }

    #[tokio::test]
    async fn test_fill_input_tool_deserialization() {
        let tool: Result<FillInputTool, _> = serde_json::from_value(json!({
            "selector": "#username",
            "text": "my_user"
        }));
        assert!(tool.is_ok());
        let tool = tool.unwrap();
        assert_eq!(tool.selector, "#username");
        assert_eq!(tool.text, "my_user");
    }

    /// A Chrome mock whose preparation snippet answers `prepared` and whose
    /// result snippet answers `typed` (both by value).
    async fn page_answering(
        prepared: Value,
        typed: Value,
    ) -> &'static cdp_browser_lite::test_support::mock_devtools::MockDevTools {
        let mock = crate::handler::cdp_domains::tests::spawn_recording_mock().await;
        mock.respond_with("Runtime.evaluate", move |params| {
            let expression = params["expression"].as_str().unwrap_or_default();
            let value = if expression.contains("'ready'") {
                prepared.clone()
            } else {
                typed.clone()
            };
            json!({"result": {"result": {"type": "object", "value": value}}})
        });
        mock
    }

    /// ISSUE-28: a custom editor (Monaco) first gets the keys the
    /// preparation names (Control+A), then the text; the reply says its
    /// content could not be checked.
    #[tokio::test]
    async fn custom_editors_get_their_keys_first() {
        // Given an editor whose content the page does not expose
        let ready = json!({"status": "ready", "prefix": "", "keys": [{"key": "a", "modifiers": ["Control"]}]});
        let mock = page_answering(
            ready,
            json!({"status": "done", "unchecked": true, "append": false}),
        )
        .await;
        let handler = crate::handler::cdp_domains::tests::mock_handler(mock.http_port);
        // When it is filled
        let args = json!({"selector": "e12", "text": "ok"});
        let params = crate::handler::cdp_domains::tests::call("fill_input", args);
        let reply = FillInputTool::handle(params, &handler).await.unwrap();
        // Then Control+A comes before the typed keys, and the reply says unchecked
        let keys: Vec<(String, i64)> = mock
            .commands_named("Input.dispatchKeyEvent")
            .iter()
            .map(|c| {
                (
                    c.params["key"].as_str().unwrap_or_default().to_string(),
                    c.params["modifiers"].as_i64().unwrap_or(0),
                )
            })
            .collect();
        let first_a = keys.iter().position(|(k, _)| k == "a").unwrap();
        let first_o = keys.iter().position(|(k, _)| k == "o").unwrap();
        assert!(first_a < first_o, "{keys:?}");
        assert_eq!(keys[first_a].1, 2, "Control held: {keys:?}");
        let text = &reply.content[0].as_text_content().unwrap().text;
        assert!(text.contains("could not be read back"), "{text}");
        // And the page ran what its focus queued before the first key
        let steps: Vec<String> = mock
            .commands()
            .iter()
            .filter_map(|c| match c.method.as_str() {
                "Runtime.evaluate" if snippet_of(&c.params) == yielding() => {
                    Some(format!("yield awaited {}", c.params["awaitPromise"]))
                }
                "Input.dispatchKeyEvent" => Some("key".to_string()),
                _ => None,
            })
            .collect();
        assert_eq!(
            steps.first().map(String::as_str),
            Some("yield awaited true"),
            "{steps:?}"
        );
    }

    /// ISSUE-38: a value set directly (date, time, range, colour) types
    /// nothing; the reply says so, notes a value the input changed, and an
    /// input that refused it fails naming the format.
    #[tokio::test]
    async fn set_values_are_reported() {
        let set = json!({"status": "set", "matches": true, "value": null});
        let mock = page_answering(set, json!({})).await;
        let handler = crate::handler::cdp_domains::tests::mock_handler(mock.http_port);
        let fill = |text: &str| {
            let args = json!({"selector": "#d", "text": text});
            FillInputTool::handle(
                crate::handler::cdp_domains::tests::call("fill_input", args),
                &handler,
            )
        };
        let reply = fill("2026-10-31").await.unwrap();
        let text = &reply.content[0].as_text_content().unwrap().text;
        assert_eq!(text, "Successfully set the value of '#d'.");
        assert!(mock.commands_named("Input.dispatchKeyEvent").is_empty());
        let snapped = json!({"status": "set", "matches": false, "value": "100"});
        let reply = fill_reply_for(&snapped);
        assert!(reply.contains("Note: '#d' holds \"100\""), "{reply}");
        let rejected = json!({"status": "rejected", "format": "YYYY-MM-DD"});
        let error = fill_start(&rejected, "#d").err().unwrap().to_string();
        assert!(error.contains("expects YYYY-MM-DD"), "{error}");
    }

    /// #170: a field that lost the focus to nothing while typing (it blurs
    /// itself) fails instead of reporting success; one that took the text
    /// anyway, or whose focus moved to another field, does not.
    #[test]
    fn a_field_that_loses_the_focus_fails() {
        // Given a field that blurred itself after the first character
        let lost = json!({"status": "done", "matches": false, "empty": false, "rejected": false, "lost": true});
        // When the fill is checked
        let error = fill_reply(&lost, "#b").unwrap_err().to_string();
        // Then it fails, saying the field cannot take the focus
        assert!(error.contains("'#b' cannot take focus"), "{error}");
        // And a field that holds the text, or gave the focus to another
        // field (a code input moving to its next box), is not an error
        let matched = json!({"status": "done", "matches": true, "lost": true});
        assert!(fill_reply(&matched, "#b").is_ok());
        let moved = json!({"status": "done", "matches": false, "empty": false, "rejected": false, "lost": false});
        let reply = fill_reply(&moved, "#b").unwrap();
        let text = &reply.content[0].as_text_content().unwrap().text;
        assert!(
            text.contains("Note: the field holds something other"),
            "{text}"
        );
    }

    /// #177: a field whose page moved the focus on to other fields that
    /// took the rest of the text (a one-time code row), then blurred the
    /// last one, is filled: the reply says where the text went.
    #[test]
    fn text_typed_on_into_other_fields_is_a_success() {
        // Given a code row: the first box holds '1', three others the rest
        let moved = json!({"status": "done", "matches": false, "empty": false, "rejected": false, "lost": false, "others": 3});
        // When the fill is checked
        let reply = fill_reply(&moved, "#d1").unwrap();
        // Then it succeeds and says the page moved the focus on
        let text = &reply.content[0].as_text_content().unwrap().text;
        assert!(text.contains("Successfully filled input '#d1'"), "{text}");
        assert!(text.contains("moved the focus on while typing"), "{text}");
        assert!(text.contains("3 other field(s)"), "{text}");
        assert!(!text.contains("cannot take focus"), "{text}");
    }

    /// The reply text of a fill whose preparation answered `prepared`.
    fn fill_reply_for(prepared: &Value) -> String {
        let Ok(FillStart::Done(reply)) = fill_start(prepared, "#d") else {
            panic!("not done: {prepared}");
        };
        reply.content[0].as_text_content().unwrap().text.clone()
    }

    /// ISSUE-32: append types after the content, says so, and fails when
    /// the field did not change.
    #[tokio::test]
    async fn append_says_where_the_text_went() {
        // Given a field that took the text
        let done = json!({"status": "done", "matches": true, "empty": false, "rejected": false, "append": true});
        let mock = page_answering(json!({"status": "ready"}), done).await;
        let handler = crate::handler::cdp_domains::tests::mock_handler(mock.http_port);
        // When text is appended
        let args = json!({"selector": "#q", "text": "ab", "append": true});
        let params = crate::handler::cdp_domains::tests::call("fill_input", args);
        let reply = FillInputTool::handle(params, &handler).await.unwrap();
        // Then the preparation kept the content and the reply says appended
        let expressions: Vec<String> = mock
            .commands_named("Runtime.evaluate")
            .iter()
            .map(|c| {
                c.params["expression"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string()
            })
            .collect();
        assert!(
            expressions[0].contains("const append = true;"),
            "{expressions:?}"
        );
        let text = &reply.content[0].as_text_content().unwrap().text;
        assert!(
            text.starts_with("Successfully appended text to '#q'."),
            "{text}"
        );
        // And a field that did not change is an error
        let unchanged = json!({"status": "done", "matches": false, "empty": false, "rejected": true, "append": true});
        let error = fill_reply(&unchanged, "#q").unwrap_err().to_string();
        assert!(error.contains("did not change after typing"), "{error}");
    }

    async fn fill(
        mock: &cdp_browser_lite::test_support::mock_devtools::MockDevTools,
        selector: &str,
    ) -> Result<CallToolResult, CallToolError> {
        let handler = crate::handler::cdp_domains::tests::mock_handler(mock.http_port);
        let args = json!({"selector": selector, "text": "SECRET"});
        let params = crate::handler::cdp_domains::tests::call("fill_input", args);
        FillInputTool::handle(params, &handler).await
    }

    /// AUD-IN-08: an element that cannot take text fails and nothing is typed
    /// (the text used to land in the previously focused field).
    #[tokio::test]
    async fn non_editable_element_fails_without_typing() {
        // Given a page where "#d" is a plain div
        let reason = "not an input, textarea or contenteditable element";
        let mock = page_answering(
            json!({"status": "not_editable", "reason": reason}),
            json!(null),
        )
        .await;
        // When fill_input targets it
        let error = fill(mock, "#d").await.unwrap_err().to_string();
        // Then the error names the element and the reason, and no text was inserted
        assert_eq!(
            error,
            format!("Element '#d' is not editable ({reason}); nothing was typed.")
        );
        assert!(mock.commands_named("Input.dispatchKeyEvent").is_empty());
    }

    /// AUD-IN-09: a <select> gets the option matching the text, without typing.
    #[tokio::test]
    async fn select_picks_the_matching_option() {
        // Given a select with an option labelled like the text
        let mock = page_answering(json!({"status": "selected"}), json!(null)).await;
        // When fill_input targets it
        let reply = fill(mock, "#s").await.unwrap();
        // Then the option was selected in the page and no text was inserted
        let text = crate::handler::cdp_domains::tests::reply_text(&reply);
        assert_eq!(
            text,
            "Successfully selected the option matching the text in '#s'."
        );
        assert!(mock.commands_named("Input.dispatchKeyEvent").is_empty());
        let prepare = &mock.commands_named("Runtime.evaluate")[0].params;
        let expression = prepare["expression"].as_str().unwrap();
        assert!(expression.contains("HTMLSelectElement"), "{expression}");
    }

    /// AUD-IN-09: a <select> without a matching option fails listing them.
    /// #346: without repeating the text it was asked for.
    #[tokio::test]
    async fn select_without_matching_option_fails() {
        // (a page that names the text it was given is not repeated either)
        let options =
            json!({"status": "no_option", "missing": "SECRET", "options": ["Red", "Blue"]});
        let mock = page_answering(options, json!(null)).await;
        let error = fill(mock, "#s").await.unwrap_err().to_string();
        assert_eq!(
            error,
            "No option of '#s' has that value or label; nothing was changed. Options: Red, Blue."
        );
        assert!(!error.contains("SECRET"), "{error}");
    }

    /// ISSUE-47: a `<select multiple>` gets exactly the options named one
    /// per line (the reply counts them); an unknown line fails naming it,
    /// with nothing changed.
    #[tokio::test]
    async fn multiple_select_picks_every_line() {
        // Given a multiple select the page set to the lines of the text
        let mock = page_answering(json!({"status": "selected", "count": 2}), json!(null)).await;
        // When fill_input targets it, Then the reply counts the options
        let reply = fill(mock, "#m").await.unwrap();
        let text = crate::handler::cdp_domains::tests::reply_text(&reply);
        assert_eq!(
            text,
            "Successfully selected 2 options, one per line of the text, in '#m'."
        );
        let prepare = &mock.commands_named("Runtime.evaluate")[0].params;
        let expression = snippet_of(prepare);
        assert!(
            expression.contains("const lines = el.multiple ? text.split(/\\r?\\n/)"),
            "{expression}"
        );
        // And a line no option matches is named by its number (#346: by
        // its text, which the reply never repeats)
        let missing = json!({"status": "no_option", "line": 2, "options": ["Cheese", "Ham"]});
        let mock = page_answering(missing, json!(null)).await;
        let error = fill(mock, "#m").await.unwrap_err().to_string();
        assert_eq!(
            error,
            "No option of '#m' has the value or label of line 2 of the text; nothing was changed. Options: Cheese, Ham."
        );
    }

    /// AUD-IN-10: a field left empty after typing rejected the text: error.
    #[tokio::test]
    async fn field_left_empty_is_an_error() {
        // Given a field that drops what is typed (e.g. letters in type=number)
        let mock = page_answering(
            json!({"status": "ready"}),
            json!({"status": "done", "matches": false, "empty": true}),
        )
        .await;
        // When fill_input types into it
        let error = fill(mock, "#num").await.unwrap_err().to_string();
        // Then the text was inserted, but the call fails saying the field rejected it
        assert_eq!(mock.commands_named("Input.dispatchKeyEvent").len(), 12);
        assert!(error.starts_with("'#num' is empty after typing"), "{error}");
    }

    /// AUD-IN-10: a field holding something else than the text (mask,
    /// maxlength) succeeds with a note that never echoes the text.
    #[tokio::test]
    async fn reformatted_field_succeeds_with_a_note() {
        let mock = page_answering(
            json!({"status": "ready"}),
            json!({"status": "done", "matches": false, "empty": false}),
        )
        .await;
        let reply = fill(mock, "#phone").await.unwrap();
        let text = crate::handler::cdp_domains::tests::reply_text(&reply);
        assert!(
            text.starts_with("Successfully filled input '#phone' with text.\nNote:"),
            "{text}"
        );
        assert!(!text.contains("SECRET"), "{text}");
    }

    /// AUD-IN-12: Chrome types key by key, as Firefox does, so the page's
    /// keydown handlers run and can cancel a key (insertText skipped them:
    /// Chrome wrote `abc` where Firefox wrote `bc`).
    #[tokio::test]
    async fn text_is_typed_key_by_key() {
        let mock = page_answering(
            json!({"status": "ready"}),
            json!({"status": "done", "matches": true, "empty": false}),
        )
        .await;
        let handler = crate::handler::cdp_domains::tests::mock_handler(mock.http_port);
        let args = json!({"selector": "#a", "text": "a😀\n"});
        let params = crate::handler::cdp_domains::tests::call("fill_input", args);
        FillInputTool::handle(params, &handler).await.unwrap();
        let keys: Vec<Value> = mock
            .commands_named("Input.dispatchKeyEvent")
            .into_iter()
            .map(|c| c.params)
            .collect();
        assert_eq!(
            keys,
            [
                json!({"type": "keyDown", "key": "a", "text": "a", "unmodifiedText": "a"}),
                json!({"type": "keyUp", "key": "a"}),
                json!({"type": "keyDown", "key": "😀", "text": "😀", "unmodifiedText": "😀"}),
                json!({"type": "keyUp", "key": "😀"}),
            ]
        );
        // And a control character is inserted as text (a key would move the focus)
        let inserted = mock.commands_named("Input.insertText");
        assert_eq!(inserted.len(), 1);
        assert_eq!(inserted[0].params, json!({"text": "\n"}));
    }

    /// AUD-IN-08: the happy path types the text once, then checks the field
    /// (three evaluations: the preparation, the page's queued tasks let run
    /// before the keys, and the check).
    #[tokio::test]
    async fn editable_field_is_typed_and_checked() {
        let mock = page_answering(
            json!({"status": "ready"}),
            json!({"status": "done", "matches": true, "empty": false}),
        )
        .await;
        let reply = fill(mock, "#a").await.unwrap();
        assert_eq!(
            crate::handler::cdp_domains::tests::reply_text(&reply),
            "Successfully filled input '#a' with text."
        );
        let keys = mock.commands_named("Input.dispatchKeyEvent");
        assert_eq!(keys.len(), 12);
        assert_eq!(keys[0].params["text"], "S");
        assert_eq!(mock.commands_named("Runtime.evaluate").len(), 3);
    }

    /// Where a page blocks a fill (a dialog a handler opens).
    #[derive(Default)]
    struct Blocking {
        /// The preparation answers this (`ready` when null).
        prepared: Value,
        prepare: bool,
        dispatch: bool,
        /// The page blocks while the text is typed.
        typing: bool,
        steps: std::cell::RefCell<Vec<String>>,
    }

    fn confirm() -> Interruption {
        let confirm = json!({"type": "confirm", "message": "sel?"});
        Interruption::Dialog(crate::handler::dialogs::OpenDialog::from_chrome(&confirm))
    }

    impl FillOps for Blocking {
        async fn prepare(&self, _: &str) -> Result<Blockable<Value>, CallToolError> {
            self.steps.borrow_mut().push("prepare".into());
            let prepared = match self.prepared.is_null() {
                true => json!({"status": "ready"}),
                false => self.prepared.clone(),
            };
            Ok(if self.prepare {
                Err(confirm())
            } else {
                Ok(prepared)
            })
        }

        async fn snippet(&self, expression: &str) -> Result<Blockable<Value>, CallToolError> {
            let dispatch = expression.contains("const fire = ");
            self.steps
                .borrow_mut()
                .push(if dispatch { "dispatch" } else { "check" }.into());
            Ok(match (dispatch, self.dispatch) {
                (true, true) => Err(confirm()),
                (true, false) => Ok(json!({"status": "selected"})),
                (false, _) => Ok(json!({"status": "done", "matches": true})),
            })
        }

        async fn click(&self, _: (f64, f64)) -> Result<Option<Interruption>, CallToolError> {
            Ok(None)
        }

        async fn press(
            &self,
            _: &Key,
            _: &[Modifier],
        ) -> Result<Option<Interruption>, CallToolError> {
            Ok(None)
        }

        async fn type_text(&self, _: &str, _: bool) -> Result<Option<Interruption>, CallToolError> {
            self.steps.borrow_mut().push("type".into());
            Ok(self.typing.then(confirm))
        }
    }

    async fn filled(page: &Blocking, selector: &str) -> Result<String, String> {
        let filled = fill_with(page, selector, "b", FillMode::Replace).await;
        let filled = filled.map_err(|e| e.to_string())?;
        Ok(crate::handler::cdp_domains::tests::reply_text(
            &filled.reply(),
        ))
    }

    /// #307: an option picked or a value set whose events open a dialog is
    /// a success noting the dialog (the value is in: the preparation sets
    /// it, the dispatch only sends the page its events); it failed saying
    /// the call did not finish.
    #[tokio::test]
    async fn a_dialog_once_the_value_is_in_is_noted() {
        for (prepared, done) in [
            (
                json!({"status": "chosen"}),
                "Successfully selected the option matching the text in '#s'",
            ),
            (
                json!({"status": "valued"}),
                "Successfully set the value of '#s'",
            ),
        ] {
            // Given a field whose change handler opens a confirm
            let page = Blocking {
                prepared,
                dispatch: true,
                ..Blocking::default()
            };
            // When it is filled
            let text = filled(&page, "#s").await.unwrap();
            // Then the reply says it was, and notes the dialog
            assert!(
                text.starts_with(&format!(
                    "{done}. The page opened a JavaScript confirm dialog (\"sel?\")"
                )),
                "{text}"
            );
            assert!(text.contains("\"dialog\": {"), "{text}");
            assert_eq!(*page.steps.borrow(), ["prepare", "dispatch"]);
        }
    }

    /// #432: a field readied (focused, emptied) or an option picked by script
    /// acts on the page as input does (what `--local` checks of it ends): a
    /// handler of the page may go to another. A field or an option that is not
    /// there does not.
    #[tokio::test]
    async fn a_field_touched_by_script_acts_on_the_page() {
        for (status, acts) in [
            ("ready", true),
            ("chosen", true),
            ("no_option", false),
            ("missing", false),
        ] {
            let page = Blocking {
                prepared: json!({"status": status}),
                ..Blocking::default()
            };
            let acted = crate::handler::stay_local::tests::acted(filled(&page, "#s"));
            assert_eq!(acted.await, acts, "{status}");
        }
    }

    /// #307: a dialog as the field is readied (focused, emptied) fails the
    /// fill: nothing was typed, and nothing is.
    #[tokio::test]
    async fn a_dialog_readying_the_field_types_nothing() {
        let page = Blocking {
            prepare: true,
            ..Blocking::default()
        };
        let error = filled(&page, "#t").await.unwrap_err();
        assert!(
            error.starts_with("Nothing was typed into '#t': the page blocked as the field was readied for the text (focused, and emptied unless appending). The page opened a JavaScript confirm dialog"),
            "{error}"
        );
        assert_eq!(*page.steps.borrow(), ["prepare"]);
    }

    /// #307: a dialog while the text is typed fails the fill, saying the
    /// field may hold only part of the text (a browser drops the keys it
    /// sends to a blocked page); the field is not read back while the page
    /// blocks.
    #[tokio::test]
    async fn a_dialog_while_typing_fails_the_fill() {
        let page = Blocking {
            typing: true,
            ..Blocking::default()
        };
        let error = filled(&page, "#t").await.unwrap_err();
        assert!(
            error.starts_with("The page blocked while '#t' was typed into, so the field may hold only part of the text: read it once the page runs again, and fill it again if so. The page opened a JavaScript confirm dialog"),
            "{error}"
        );
        assert_eq!(*page.steps.borrow(), ["prepare", "type"]);
    }
}
