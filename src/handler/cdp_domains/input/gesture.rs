//! The inputs of one action on Chrome (a press and its release), sent in
//! their order to a page that a dialog, or a pause in the debugger, may block
//! between two of them (#463).
//!
//! Chrome answers the input for a blocked page at once, as if it were done,
//! and drops it. A page that paused as the button went down (a breakpoint in
//! a `mousedown` handler) so never got the release, nor the click it makes,
//! which the reply told as made, and had the button held from then on. What
//! is left of an action the page got a part of is owed to it, and goes as it
//! runs again, as Firefox does by itself.

use crate::handler::DebuggerState;
use crate::handler::cdp_domains::cdp_target::CdpTarget;
use crate::handler::interruption::Interruption;
use rust_mcp_sdk::schema::CallToolError;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::Arc;
use tokio::sync::Mutex;

/// An input that a page is owed, as it was blocked when its turn came.
pub(crate) struct Owed {
    /// Where it goes, without the debugger state of its tab, which holds it.
    target: CdpTarget,
    method: &'static str,
    params: Value,
}

/// What a tab's page is owed, in the order it goes.
#[derive(Default)]
pub(crate) struct Debts {
    owed: VecDeque<Owed>,
    /// Held while they are sent, one after the other.
    paying: Arc<Mutex<()>>,
}

impl Debts {
    /// Forgets them: the page they were for is gone.
    pub(crate) fn clear(&mut self) {
        self.owed.clear();
    }
}

/// Ends the HTML5 drag that the mouse is in.
const CANCEL_DRAG: &str = "Input.cancelDragging";

/// Lets the page of a tab that something may pause run what the call led to so far
/// (the scroll of its element into view, its focus, the last input): a pause in that
/// so comes before the next input, and not as the page gets it. 33 ms or so, on a tab
/// that is being debugged alone.
pub(crate) async fn run_on(target: &CdpTarget) {
    if target.may_pause().await {
        ran_on(target).await;
    }
}

/// Waits until the page of `target` ran what waits for its next frame.
async fn ran_on(target: &CdpTarget) {
    let running = crate::util::js::ran_on();
    // On the heap: every input tool holds one, some of them several.
    let _ = Box::pin(crate::handler::page_wait::value(target, &running)).await;
}

/// Ends the drag that something stopped as it blocked the page: Chrome goes on with an
/// HTML5 one, and took the next click for its drop. The page, which was told that the
/// click was made, got none.
pub(crate) async fn give_up_drag(target: &CdpTarget) {
    finish(target, CANCEL_DRAG, [json!({})]).await;
}

/// Sends `events`, the inputs of an action, with `method`, each once the page ran
/// what the last led to ([`run_on`]). What blocked the page before it got them all,
/// if anything: [`Interruption::Missed`] when it got none, and it gets the rest as it
/// runs again otherwise ([`finish`]). Of an action that failed, only the release of
/// what was pressed.
pub(crate) async fn sent(
    target: &CdpTarget,
    method: &'static str,
    events: Vec<Value>,
) -> Result<Option<Interruption>, CallToolError> {
    go_on(target, method, (events, Pace::Each)).await
}

/// Sends `events`, the press and the release of one key of a text after others, as
/// [`sent`] does, at once.
pub(crate) async fn typed(
    target: &CdpTarget,
    method: &'static str,
    events: Vec<Value>,
) -> Result<Option<Interruption>, CallToolError> {
    go_on(target, method, (events, Pace::AtOnce)).await
}

/// Sends `releases`, which end an action the page got, as [`sent`] does.
pub(crate) async fn ended(
    target: &CdpTarget,
    method: &'static str,
    releases: Vec<Value>,
) -> Result<Option<Interruption>, CallToolError> {
    go_on(target, method, (releases, Pace::End)).await
}

/// How [`go_on`] sends its inputs.
#[derive(Clone, Copy, PartialEq)]
enum Pace {
    /// Each once the page ran what the last led to.
    Each,
    /// One right after the other.
    AtOnce,
    /// So too, after others that the page got.
    End,
}

async fn go_on(
    target: &CdpTarget,
    method: &'static str,
    (events, pace): (Vec<Value>, Pace),
) -> Result<Option<Interruption>, CallToolError> {
    let mut left = VecDeque::from(events);
    let mut got = pace == Pace::End;
    while let Some(event) = left.pop_front() {
        if pace == Pace::Each {
            run_on(target).await;
        }
        let sending = target.send_interruptible(method, event.clone());
        let stopped = match sending.await {
            Ok(Ok(_)) => {
                got = true;
                continue;
            }
            // The action closed its own tab (`window.close()` in a handler): it
            // happened, and its release may never be answered (ISSUE-90).
            Err(Interruption::Closed) => return Ok(None),
            Err(Interruption::Missed(by)) if got => {
                left.push_front(event);
                *by
            }
            Err(missed @ Interruption::Missed(_)) => return Ok(Some(missed)),
            Err(blocked) => blocked,
            Ok(Err(e)) => {
                let failure = crate::handler::cdp_failure("CDP Error", &e);
                finish(target, method, releases(left)).await;
                return Err(CallToolError::from_message(failure));
            }
        };
        finish(target, method, left).await;
        return Ok(Some(stopped));
    }
    Ok(None)
}

/// The releases that `left` starts with: those of what was pressed.
fn releases(left: VecDeque<Value>) -> VecDeque<Value> {
    let is_release =
        |event: &Value| matches!(event["type"].as_str(), Some("mouseReleased" | "keyUp"));
    left.into_iter().take_while(is_release).collect()
}

/// `stopped`, what [`sent`] says blocked the page, or the error saying that
/// `nothing` was done (`Nothing was clicked`) when the page missed all of it.
pub(crate) fn unless_missed(
    stopped: Option<Interruption>,
    nothing: &str,
) -> Result<Option<Interruption>, CallToolError> {
    match stopped {
        Some(missed @ Interruption::Missed(_)) => {
            let done = format!("{nothing}: the page blocked before it got the input");
            Err(CallToolError::from_message(missed.after(&done)))
        }
        stopped => Ok(stopped),
    }
}

/// Sends `rest`, what is left of an action the page got a part of, with
/// `method`, without waiting for it: once the page runs again, when something
/// blocks it.
pub(crate) async fn finish(
    target: &CdpTarget,
    method: &'static str,
    rest: impl IntoIterator<Item = Value>,
) {
    let rest = rest.into_iter().map(|params| Owed {
        target: target.clone().apart(),
        method,
        params,
    });
    let state = target.debugger().unwrap_or_default();
    state.lock().await.owes.owed.extend(rest);
    pay(state);
}

/// Sends what the page of a tab is owed, by its debugger `state`, unless something
/// blocks it: what is left then goes once it runs again, as this is called as the page
/// resumes and as its dialog closes.
pub(crate) fn pay(state: Arc<Mutex<DebuggerState>>) {
    tokio::spawn(async move {
        let paying = Arc::clone(&state.lock().await.owes.paying);
        let _turn = paying.lock().await;
        loop {
            let Some(owed) = state.lock().await.owes.owed.pop_front() else {
                return;
            };
            let target = owed.target.clone().with_debugger(Arc::clone(&state));
            if owed.method == CANCEL_DRAG {
                // There is none to end until its `dragstart` handler, which something
                // blocked, returns.
                ran_on(&target).await;
            }
            let sending = target.send_interruptible(owed.method, owed.params.clone());
            if matches!(sending.await, Err(Interruption::Missed(_))) {
                return state.lock().await.owes.owed.push_front(owed);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::cdp_domains::input::click_element::{ClickOptions, press_and_release};
    use crate::handler::cdp_domains::input::fill_input::FillOps;
    use crate::handler::cdp_domains::own_world;
    use crate::handler::cdp_domains::tests::{call, mock_handler, spawn_recording_mock};
    use crate::handler::dialogs::{DialogState, OpenDialog};
    use cdp_browser_lite::test_support::mock_devtools::MockDevTools;
    use std::time::Duration;

    const MOUSE: &str = "Input.dispatchMouseEvent";

    /// What blocks a page, as its tab's state tells it, and the event that ends it.
    #[derive(Clone, Copy, Debug)]
    enum By {
        Pause,
        Alert,
    }

    impl By {
        fn block(self, debugger: &Mutex<DebuggerState>, dialog: &Mutex<DialogState>) {
            match self {
                Self::Pause => {
                    debugger.try_lock().unwrap().paused_call_frame_id = Some("f1".into());
                }
                Self::Alert => {
                    let alert = json!({"type": "alert", "message": "7"});
                    dialog.try_lock().unwrap().open = Some(OpenDialog::from_chrome(&alert));
                }
            }
        }

        fn end(self, mock: &MockDevTools) {
            match self {
                Self::Pause => mock.emit("Debugger.resumed", json!({}), None),
                Self::Alert => {
                    mock.emit("Page.javascriptDialogClosed", json!({"result": true}), None)
                }
            }
        }

        fn blocked(self, stopped: Option<&Interruption>) -> bool {
            matches!(
                (self, stopped),
                (Self::Pause, Some(Interruption::Paused(_)))
                    | (Self::Alert, Some(Interruption::Dialog(_)))
            )
        }
    }

    /// A Chrome page that is blocked `by` something as it gets its first event of type
    /// `kind`, which Chrome so drops and answers, and a handler of its tab.
    async fn blocked_at(
        kind: &'static str,
        by: By,
    ) -> (&'static MockDevTools, crate::handler::McpHandler) {
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        session.target(None).await.unwrap();
        let states = (
            session.debugger_state(None).unwrap(),
            session.dialog_state(None).unwrap(),
        );
        let met = std::sync::atomic::AtomicBool::new(false);
        let meets = move |params: &Value| {
            let first = || !met.swap(true, std::sync::atomic::Ordering::SeqCst);
            if params["type"] == kind && first() {
                by.block(&states.0, &states.1);
            }
            json!({})
        };
        let meets = Arc::new(meets);
        for method in [MOUSE, "Input.dispatchKeyEvent"] {
            let meets = Arc::clone(&meets);
            mock.respond_with(method, move |params| meets(params));
        }
        mock.clear_commands();
        (mock, handler)
    }

    /// The types of the `Input` events the mock got, and the method of what has none.
    fn inputs(mock: &MockDevTools) -> Vec<String> {
        let sent = mock.commands().into_iter();
        let sent = sent.filter(|command| command.method.starts_with("Input."));
        let name = |kind: Option<&str>, method: &str| kind.unwrap_or(method).to_string();
        sent.map(|command| name(command.params["type"].as_str(), &command.method))
            .collect()
    }

    /// [`inputs`], once there are `count`, or 2 s later, and nothing follows them at
    /// once.
    async fn inputs_then(mock: &MockDevTools, count: usize) -> Vec<String> {
        for _ in 0..200 {
            if inputs(mock).len() >= count {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        inputs(mock)
    }

    /// #463: a page that something blocks between the press and the release (a
    /// breakpoint, or an alert, in its `mousedown` handler) gets the release as it runs
    /// again, and no sooner: Chrome drops it, and the click was told as made. One that
    /// was blocked before the press gets nothing of it, then or later.
    #[tokio::test]
    async fn a_page_gets_the_rest_of_an_action_as_it_runs_again() {
        for by in [By::Pause, By::Alert] {
            // Given a page that is blocked as the release comes
            let (mock, handler) = blocked_at("mouseReleased", by).await;
            let session = handler.session(None).await.unwrap();
            let target = session.target(None).await.unwrap();
            // When it is clicked twice in a row
            let twice = ClickOptions {
                count: 2,
                ..ClickOptions::default()
            };
            let clicked = press_and_release(&target, (1.0, 2.0), &twice).await;
            // Then the click is stopped there, and nothing more is sent
            let stopped = clicked.unwrap();
            assert!(by.blocked(stopped.as_ref()), "{by:?}: {stopped:?}");
            let sent = ["mousePressed", "mouseReleased"];
            assert_eq!(inputs_then(mock, 2).await, sent, "{by:?}");
            // And as the page runs again the rest goes, from the release that it missed
            by.end(mock);
            let all = [sent, ["mouseReleased", "mousePressed"]].concat();
            let all = [&all[..], &["mouseReleased"]].concat();
            assert_eq!(inputs_then(mock, 5).await, all, "{by:?}");

            // Given one that is blocked as the press comes
            let (mock, handler) = blocked_at("mousePressed", by).await;
            let session = handler.session(None).await.unwrap();
            let target = session.target(None).await.unwrap();
            // When it is clicked
            let clicked = press_and_release(&target, (1.0, 2.0), &ClickOptions::default()).await;
            // Then it got none of the click, nor does it as it runs again
            let missed = clicked.unwrap();
            let Some(Interruption::Missed(what)) = &missed else {
                panic!("{by:?}: {missed:?}");
            };
            assert!(by.blocked(Some(what)), "{by:?}: {missed:?}");
            by.end(mock);
            assert_eq!(inputs_then(mock, 1).await, ["mousePressed"]);
            let error = unless_missed(missed, "Nothing was clicked").unwrap_err();
            let error = error.to_string();
            let says = "Nothing was clicked: the page blocked before it got the input. The page ";
            assert!(error.starts_with(says), "{error}");
        }
    }

    /// #463: a key held for a click that the page missed is released as it runs again,
    /// as Chrome would drop it before.
    #[tokio::test]
    async fn a_held_key_is_released_as_the_page_runs_again() {
        // Given a page that pauses as the button goes down
        let (mock, handler) = blocked_at("mousePressed", By::Pause).await;
        // When it is clicked with Control held
        let args = json!({"x": 5, "y": 5, "modifiers": ["Control"]});
        mock.respond_with("Runtime.evaluate", |_| {
            let size = json!({"width": 100, "height": 100});
            json!({"result": {"result": {"type": "object", "value": size}}})
        });
        let click = crate::handler::cdp_domains::input::click_element::ClickElementTool::handle(
            call("click_element", args),
            &handler,
        );
        let error = click.await.unwrap_err().to_string();
        // Then it fails, and Control goes up once the page runs again
        assert!(error.starts_with("Nothing was clicked"), "{error}");
        let sent = ["mouseMoved", "rawKeyDown", "mousePressed"];
        assert_eq!(inputs_then(mock, 3).await, sent);
        By::Pause.end(mock);
        assert_eq!(inputs_then(mock, 4).await.last().unwrap(), "keyUp");
        let key = mock.commands_named("Input.dispatchKeyEvent");
        assert_eq!(key.last().unwrap().params["key"], "Control");
    }

    /// A drag that something stops before its drop is given up: Chrome goes on with an
    /// HTML5 one, whose drop the next click was. Once the page ran on, as there is none
    /// to end before its `dragstart` handler returns.
    #[tokio::test]
    async fn a_stopped_drag_is_given_up_as_the_page_runs_again() {
        for by in [By::Pause, By::Alert] {
            // Given a page that is blocked as the button goes down
            let (mock, handler) = blocked_at("mousePressed", by).await;
            let session = handler.session(None).await.unwrap();
            let target = session.target(None).await.unwrap();
            // When its drag is given up
            press_and_release(&target, (1.0, 2.0), &ClickOptions::default())
                .await
                .unwrap();
            give_up_drag(&target).await;
            assert_eq!(inputs_then(mock, 1).await, ["mousePressed"]);
            mock.clear_commands();
            // Then it is as it runs again, after what waits for its next frame ran
            by.end(mock);
            assert_eq!(inputs_then(mock, 1).await, [CANCEL_DRAG]);
            let commands = mock.commands();
            let at = |method: &str| commands.iter().position(|c| c.method == method);
            let ran = commands.iter().position(|c| {
                c.method == "Runtime.evaluate"
                    && own_world::snippet_of(&c.params).contains("requestAnimationFrame")
            });
            assert!(ran.is_some() && ran < at(CANCEL_DRAG), "{commands:?}");
        }
    }

    /// The tab's page runs what each input led to before the next one comes only where
    /// something may pause it, and before the first key alone of a text, which each of
    /// its keys would make 30 ms longer.
    #[tokio::test]
    async fn a_page_runs_on_between_inputs_where_it_may_pause() {
        let waits = |mock: &MockDevTools| mock.commands_named("Runtime.evaluate").len();
        for (breaks, click, text) in [(false, 0, 0), (true, 2, 2)] {
            // Given a page, with a breakpoint or without one
            let mock = spawn_recording_mock().await;
            let handler = mock_handler(mock.http_port);
            let session = handler.session(None).await.unwrap();
            let target = session.target(None).await.unwrap();
            if breaks {
                let state = session.debugger_state(None).unwrap();
                state.lock().await.breakpoints.add(Default::default());
            }
            mock.clear_commands();
            // When it is clicked, and typed into
            press_and_release(&target, (1.0, 2.0), &ClickOptions::default())
                .await
                .unwrap();
            assert_eq!(waits(mock), click, "{breaks}");
            mock.clear_commands();
            target.type_text("abc", false).await.unwrap();
            // Then it is waited for where it may pause
            assert_eq!(waits(mock), text, "{breaks}");
            assert_eq!(inputs(mock), ["keyDown", "keyUp"].repeat(3));
        }
    }
}
