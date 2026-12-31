//! JavaScript dialogs (`alert`, `confirm`, `prompt`, `beforeunload`), the
//! same on both browsers. An open dialog blocks its page: a command that
//! runs page code (evaluate, input, navigation) waits until it is closed.
//! The tools say so at once, quoting the dialog, instead of waiting for a
//! timeout, and `handle_dialog` closes it.

use serde_json::{Value, json};
use std::future::Future;
use tokio::sync::Mutex;
use tokio_stream::{Stream, StreamExt};

/// Longest part of a dialog's message quoted in an error.
const QUOTED_CHARS: usize = 200;

/// The error of `handle_dialog` when no dialog is open.
pub(crate) const NO_DIALOG: &str = "No JavaScript dialog is open on this tab.";

/// The CDP error code under which a command interrupted by a dialog or a
/// debugger pause is reported, or not sent as the tab is on its way to another
/// page (outside the codes Chrome uses), so its message is shown as is.
pub(crate) const INTERRUPTED_ERROR_CODE: i64 = -32_098;

/// Whether a CDP command failed because the page opened a dialog or paused
/// in the debugger, or its tab is on its way to another.
pub(crate) fn interrupted(error: &cdp_browser_lite::CdpError) -> bool {
    matches!(error, cdp_browser_lite::CdpError::ProtocolError { code, .. } if *code == INTERRUPTED_ERROR_CODE)
}

/// The text answering `dialog`: `prompt_text`, else a `prompt`'s default
/// when accepted, as a user pressing OK sends it (ISSUE-80: it was `""`).
pub(crate) fn prompt_answer(
    accept: bool,
    prompt_text: Option<&str>,
    dialog: Option<&OpenDialog>,
) -> Option<String> {
    if let Some(text) = prompt_text {
        return Some(text.to_string());
    }
    let prompt = dialog.filter(|d| accept && d.kind == "prompt")?;
    prompt
        .default_prompt
        .clone()
        .filter(|text| !text.is_empty())
}

/// How long accepting a `beforeunload` waits for the navigation it
/// allowed: both browsers answer the dialog command before it commits, and
/// a navigation started meanwhile meets the dialog again (Chrome) or
/// cancels it (Firefox: "Beforeunload prompt was rejected"), ISSUE-76.
const LEAVE_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// How long accepting a `beforeunload` waits for that navigation:
/// [`LEAVE_WAIT`], and with `local` (the server runs with `--local`) as long
/// as `navigate` waits for a page, since where it ends is checked then: a
/// redirect to a remote address that a slow server answered after
/// [`LEAVE_WAIT`] was followed unchecked (#360).
pub(crate) fn leave_wait(local: bool) -> std::time::Duration {
    match local {
        true => crate::handler::navigation::LOAD_TIMEOUT,
        false => LEAVE_WAIT,
    }
}

/// Whether answering `dialog` with `accept` lets the page navigate away.
pub(crate) fn leaving(accept: bool, dialog: Option<&OpenDialog>) -> bool {
    accept && dialog.is_some_and(|d| d.kind == "beforeunload")
}

/// The URL of the first event of `events` that `committed` reads one from
/// (the tab's navigation committing), within `wait` ([`leave_wait`]);
/// shared by both browsers, each reading its own events.
pub(crate) async fn left_to<I>(
    mut events: impl Stream<Item = I> + Unpin,
    committed: impl Fn(I) -> Option<String>,
    wait: std::time::Duration,
) -> Option<String> {
    let first = async {
        while let Some(event) = events.next().await {
            if let Some(url) = committed(event) {
                return Some(url);
            }
        }
        None
    };
    tokio::time::timeout(wait, first).await.ok().flatten()
}

/// `handle_dialog`'s reply once an accepted `beforeunload` let the page
/// go, naming the URL its navigation committed to (`None`: it did not
/// within `wait`), and the dialog the new page opened (`next`).
pub(crate) fn handled_leaving(
    (dialog, next): (Option<&OpenDialog>, Option<&OpenDialog>),
    reached: Option<&str>,
    wait: std::time::Duration,
) -> rust_mcp_sdk::schema::CallToolResult {
    let note = match reached {
        Some(url) => format!("The tab navigated to {url}."),
        None => format!(
            "The tab did not commit a navigation within {} s: check it with list_tabs before navigating again.",
            wait.as_secs()
        ),
    };
    let mut reply = handled(true, (dialog, next));
    let first = reply.content.iter_mut().find_map(|block| match block {
        rust_mcp_sdk::schema::ContentBlock::TextContent(text) => Some(text),
        _ => None,
    });
    if let Some(text) = first {
        text.text.push('\n');
        text.text.push_str(&note);
    }
    reply
}

/// An open JavaScript dialog.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct OpenDialog {
    /// `alert`, `confirm`, `prompt` or `beforeunload`.
    pub(crate) kind: String,
    /// The text the page shows.
    pub(crate) message: String,
    /// A `prompt`'s default answer.
    pub(crate) default_prompt: Option<String>,
}

/// The dialog of one tab, kept from the browser's events.
#[derive(Debug, Default)]
pub(crate) struct DialogState {
    /// The dialog open now, if any.
    pub(crate) open: Option<OpenDialog>,
    /// How many dialogs the browser announced closed, so `handle_dialog`
    /// tells the dialog it closed from the next one ([`Asked`]).
    pub(crate) closings: u64,
    /// File choosers the page opened so far, so an action can tell the
    /// ones it opened (ISSUE-81).
    pub(crate) file_choosers: u64,
    /// Whether the last file chooser takes several files.
    pub(crate) chooser_multiple: bool,
    /// Whether the page crashed (Chrome's `Inspector.targetCrashed`) and no
    /// page of the tab committed since (ISSUE-102).
    pub(crate) crashed: bool,
    /// Where the tab goes, while it is on its way to another page (Chrome:
    /// Firefox answers for the page shown meanwhile).
    pub(crate) leaves: Option<crate::handler::cdp_domains::page::leaving::Leaving>,
    /// Since when the tab shows a page that is still being parsed (Chrome).
    pub(crate) parsing: Option<tokio::time::Instant>,
}

impl DialogState {
    /// Keeps what the browser announced: a dialog opened, or (`None`) the
    /// open one closed.
    pub(crate) fn announced(&mut self, opened: Option<OpenDialog>) {
        self.closings += u64::from(opened.is_none());
        self.open = opened;
    }
}

/// How long `handle_dialog`, a command a dialog stopped, and one that waits
/// for its answer look for the dialog in the tab's state: the browser sent its
/// event before anything the agent saw of it, but the task that keeps the
/// state may not have read it.
const OPENING_WAIT: std::time::Duration = std::time::Duration::from_millis(200);

/// The dialog `handle_dialog` answers, as the tab's state held it before
/// the answer was sent.
#[derive(Debug)]
pub(crate) struct Asked {
    /// `None` when no dialog is known to be open.
    pub(crate) dialog: Option<OpenDialog>,
    closings: u64,
}

impl Asked {
    /// Reads it from `state`, waiting [`OPENING_WAIT`] for one at most.
    pub(crate) async fn read(state: &Mutex<DialogState>) -> Self {
        let deadline = tokio::time::Instant::now() + OPENING_WAIT;
        loop {
            {
                let state = state.lock().await;
                if state.open.is_some() || tokio::time::Instant::now() >= deadline {
                    return Self {
                        dialog: state.open.clone(),
                        closings: state.closings,
                    };
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    /// Forgets the dialog in `state` once the browser answered: closed or
    /// not, it is stale. Not when the browser announced it closed already:
    /// the dialog open then is the next one, which the page's handler
    /// opened at once (#363: it was forgotten, and the next call closed it
    /// saying `"dialog": null`).
    pub(crate) async fn forget(&self, state: &Mutex<DialogState>) {
        let mut state = state.lock().await;
        if state.closings == self.closings {
            state.open = None;
        }
    }
}

/// How long `handle_dialog` looks for the page's next dialog, before it
/// asks the page whether it is free (`settle::Page::answers`) and again
/// after the answer: Firefox 162 announces one opened at once 16 to 20 ms
/// after the last closed, and a frame of another origin has a process of its
/// own, which the page's answer says nothing of.
const NEXT_WAIT: std::time::Duration = std::time::Duration::from_millis(50);

/// The most `handle_dialog` waits for the handler the dialog held to end,
/// or to open its next dialog.
const HANDLER_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

/// The dialog open once the one `handle_dialog` closed is forgotten in
/// `state` ([`Asked::forget`]): the next one of a handler that opens
/// several (#370: the reply read as if the page were free). `free` is done
/// once that handler ended (`settle::Page::answers`), or goes no further.
pub(crate) async fn opened_next(
    state: &Mutex<DialogState>,
    free: impl Future<Output = ()>,
) -> Option<OpenDialog> {
    let opened = async {
        loop {
            if let Some(dialog) = state.lock().await.open.clone() {
                return dialog;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    };
    let ended = async {
        tokio::time::sleep(NEXT_WAIT).await;
        let _ = tokio::time::timeout(HANDLER_WAIT, free).await;
        tokio::time::sleep(NEXT_WAIT).await;
    };
    tokio::select! {
        biased;
        dialog = opened => Some(dialog),
        () = ended => None,
    }
}

impl OpenDialog {
    /// From Chrome's `Page.javascriptDialogOpening`.
    pub(crate) fn from_chrome(params: &Value) -> Self {
        Self::from_params(params, "defaultPrompt")
    }

    /// From Firefox's `browsingContext.userPromptOpened`.
    pub(crate) fn from_firefox(params: &Value) -> Self {
        Self::from_params(params, "defaultValue")
    }

    fn from_params(params: &Value, default_key: &str) -> Self {
        let text = |key: &str| params.get(key).and_then(Value::as_str).map(str::to_string);
        Self {
            kind: text("type").unwrap_or_else(|| "alert".into()),
            message: text("message").unwrap_or_default(),
            default_prompt: text(default_key),
        }
    }

    /// The message, quoted and cut to a readable length.
    fn quoted(&self) -> String {
        let mut text: String = self.message.chars().take(QUOTED_CHARS).collect();
        if self.message.chars().count() > QUOTED_CHARS {
            text.push_str("...");
        }
        serde_json::Value::String(text).to_string()
    }

    /// The error of a call made while this dialog is open.
    pub(crate) fn blocking(&self) -> String {
        format!(
            "A JavaScript {} dialog is open on this tab ({}) and blocks the page. Call 'handle_dialog' with accept true or false to close it first.",
            self.kind,
            self.quoted()
        )
    }

    /// The error of a command the page interrupted by opening this dialog.
    pub(crate) fn opened_during(&self, method: &str) -> String {
        format!(
            "The page opened a JavaScript {} dialog ({}) while running {method}, and the dialog blocks the page: the call did not finish, though its effect (a click, a navigation) may have happened. Call 'handle_dialog' with accept true or false to close it.",
            self.kind,
            self.quoted()
        )
    }

    /// The sentence a reply adds after an action that opened this dialog
    /// (the action happened).
    pub(crate) fn opened_note(&self) -> String {
        format!(
            "The page opened a JavaScript {} dialog ({}), which blocks it: call handle_dialog with accept true or false to close it.",
            self.kind,
            self.quoted()
        )
    }

    /// `{type, message, default_prompt?}` for replies.
    pub(crate) fn to_json(&self) -> Value {
        let mut out = json!({"type": self.kind, "message": self.message});
        if let Some(default) = &self.default_prompt {
            out["default_prompt"] = json!(default);
        }
        out
    }
}

/// Runs `command` unless `events` announces what blocks the page first
/// (`blocks` reads it from an event: a dialog, a debugger pause): then that
/// is returned and the command is abandoned, as the page will not answer it
/// until the dialog is closed or the pause resumed.
pub(crate) async fn unless_blocked<T, I, B>(
    command: impl Future<Output = T>,
    mut events: impl Stream<Item = I> + Unpin,
    blocks: impl Fn(&I) -> Option<B>,
) -> Result<T, B> {
    tokio::pin!(command);
    loop {
        // The command is awaited outside `select!`: its output would be held
        // across that await, and a tool's error is not `Send`.
        let event = tokio::select! {
            biased;
            out = &mut command => return Ok(out),
            event = events.next() => event,
        };
        let Some(event) = event else {
            return Ok(command.await);
        };
        if let Some(blocker) = blocks(&event) {
            return Err(blocker);
        }
    }
}

/// The reply of `handle_dialog`: the `dialog` it closed, and the `next`
/// one, open now ([`opened_next`]).
pub(crate) fn handled(
    accepted: bool,
    (dialog, next): (Option<&OpenDialog>, Option<&OpenDialog>),
) -> rust_mcp_sdk::schema::CallToolResult {
    let mut first = if accepted {
        "Dialog accepted.".to_string()
    } else {
        "Dialog dismissed.".to_string()
    };
    let mut body = json!({
        "accepted": accepted,
        "dialog": dialog.map(OpenDialog::to_json),
    });
    if let Some(next) = next {
        first = format!("{first} {}", next.opened_note());
        body["next_dialog"] = next.to_json();
    }
    let body = serde_json::to_string_pretty(&body).unwrap_or_default();
    rust_mcp_sdk::schema::CallToolResult::text_content(vec![format!("{first}\n{body}").into()])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alert(event: &&str) -> Option<OpenDialog> {
        (*event == "dialog")
            .then(|| OpenDialog::from_chrome(&json!({"type": "alert", "message": "hi"})))
    }

    /// AUD-EV-05: a dialog announced before the command answers wins.
    #[tokio::test]
    async fn dialog_interrupts_a_blocked_command() {
        let blocked = std::future::pending::<u32>();
        let events = tokio_stream::iter(["other", "dialog"]);
        let dialog = unless_blocked(blocked, events, alert).await.unwrap_err();
        assert_eq!(dialog.kind, "alert");
        assert!(
            dialog
                .opened_during("Runtime.evaluate")
                .contains("(\"hi\") while running Runtime.evaluate"),
            "{}",
            dialog.opened_during("Runtime.evaluate")
        );
    }

    /// AUD-EV-05: a command that answers first keeps its result, also when
    /// the event stream ends.
    #[tokio::test]
    async fn answered_command_keeps_its_result() {
        let events = tokio_stream::iter(["dialog"]);
        assert_eq!(unless_blocked(async { 7 }, events, alert).await, Ok(7));
        let ended = tokio_stream::iter(Vec::<&str>::new());
        let slow = async {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            8
        };
        assert_eq!(unless_blocked(slow, ended, alert).await, Ok(8));
    }

    fn named(message: &str) -> Option<OpenDialog> {
        let params = json!({"type": "alert", "message": message});
        Some(OpenDialog::from_chrome(&params))
    }

    /// #363: a dialog the page opens as the one before it closes stays
    /// known, whether its events are read before the answer or after, and
    /// though both say the same; the one closed is forgotten.
    #[tokio::test]
    async fn the_next_dialog_of_a_chain_is_kept() {
        let state = Mutex::new(DialogState::default());
        // Given an open dialog, read by handle_dialog
        state.lock().await.announced(named("same"));
        let asked = Asked::read(&state).await;
        assert_eq!(asked.dialog, named("same"));
        // When the events of its closing and of the next come first
        state.lock().await.announced(None);
        state.lock().await.announced(named("same"));
        asked.forget(&state).await;
        // Then the next one is known
        let asked = Asked::read(&state).await;
        assert_eq!(asked.dialog, named("same"));
        // And when they come after the answer, the closed one is forgotten
        asked.forget(&state).await;
        assert_eq!(state.lock().await.open, None);
        state.lock().await.announced(None);
        state.lock().await.announced(named("third"));
        assert_eq!(Asked::read(&state).await.dialog, named("third"));
    }

    /// #370: the reply names the dialog the page opened as the one before
    /// closed, and nothing when it opened none.
    #[test]
    fn the_reply_names_the_next_dialog() {
        let (one, two) = (named("one"), named("two"));
        let text = |next: Option<&OpenDialog>| {
            let reply = serde_json::to_value(handled(true, (one.as_ref(), next))).unwrap();
            reply["content"][0]["text"].as_str().unwrap().to_string()
        };
        let body = |text: &str| -> Value {
            serde_json::from_str(&text[text.find('{').unwrap()..]).unwrap()
        };
        let with = text(two.as_ref());
        assert!(
            with.starts_with("Dialog accepted. The page opened a JavaScript alert dialog (\"two\"), which blocks it"),
            "{with}"
        );
        assert_eq!(body(&with)["dialog"]["message"], "one");
        assert_eq!(body(&with)["next_dialog"]["message"], "two");
        let without = text(None);
        assert!(without.starts_with("Dialog accepted.\n"), "{without}");
        assert!(body(&without).get("next_dialog").is_none(), "{without}");
    }

    /// #370: the next dialog is waited for while the handler runs (the page
    /// answers no script), and not once the page is free; a page that never
    /// answers does not hold the reply.
    #[tokio::test(start_paused = true)]
    async fn the_next_dialog_is_waited_for_while_the_handler_runs() {
        let state = Mutex::new(DialogState::default());
        let start = tokio::time::Instant::now();
        // Given a page free at once: no dialog, after the shortest look
        assert_eq!(opened_next(&state, async {}).await, None);
        assert!(start.elapsed() < NEXT_WAIT * 3, "{:?}", start.elapsed());
        // And one busy for good: given up
        assert_eq!(opened_next(&state, std::future::pending()).await, None);
        // When its handler opens the next one after 300 ms, announced once
        // the page answered
        let opening = async {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            state.lock().await.announced(named("two"));
        };
        let answered = tokio::time::sleep(std::time::Duration::from_millis(270));
        let (next, ()) = tokio::join!(opened_next(&state, answered), opening);
        // Then it is named
        assert_eq!(next, named("two"));
    }

    /// #363: a dialog whose event is not read yet is waited for a moment;
    /// without one the wait ends.
    #[tokio::test]
    async fn a_dialog_about_to_be_read_is_waited_for() {
        let state = Mutex::new(DialogState::default());
        let reading = async {
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            state.lock().await.announced(named("late"));
        };
        let (asked, ()) = tokio::join!(Asked::read(&state), reading);
        assert_eq!(asked.dialog, named("late"));
        let none = Mutex::new(DialogState::default());
        assert_eq!(Asked::read(&none).await.dialog, None);
    }

    /// Long messages are cut; a prompt's default answer is kept.
    #[test]
    fn dialog_text_is_bounded() {
        let long = "x".repeat(500);
        let dialog = OpenDialog::from_firefox(
            &json!({"type": "prompt", "message": long, "defaultValue": "d"}),
        );
        assert!(dialog.blocking().len() < 400);
        assert_eq!(
            dialog.to_json(),
            json!({"type": "prompt", "message": "x".repeat(500), "default_prompt": "d"})
        );
    }
}
