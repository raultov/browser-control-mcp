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
//!
//! How much of it the page got is for the page to say: the browser counts the presses
//! and the releases that it dispatches there ([`inputs_got`]). Chrome's answers do not
//! tell it: of the inputs on their way as something blocks the page, those that it got
//! are at times answered as those that it did not (`docs/BEHAVIOUR.md`, "A page that
//! cannot answer"). A paused page is asked at once. One that a dialog blocks answers
//! nothing until it closes: what Chrome said stands for it until then.

use crate::handler::DebuggerState;
use crate::handler::cdp_domains::cdp_target::CdpTarget;
use crate::handler::debugging::Paused;
use crate::handler::interruption::{Blockable, Interruption};
use crate::util::js::inputs_got;
use rust_mcp_sdk::schema::CallToolError;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::{Arc, Weak};
use std::time::Duration;
use tokio::sync::Mutex;

/// The command of every mouse event.
pub(crate) const MOUSE: &str = "Input.dispatchMouseEvent";

/// Ends the HTML5 drag that the mouse is in.
const CANCEL_DRAG: &str = "Input.cancelDragging";

/// What a tab's page is owed, in the order it goes.
#[derive(Default)]
pub(crate) struct Debts {
    owed: VecDeque<Gesture>,
    /// Held while they are sent, one after the other.
    paying: Arc<Mutex<()>>,
}

impl Debts {
    /// Forgets those of the frame attached as session `frame`, or all of them (`None`, the
    /// page): the document they were for is gone, and another is in its place.
    pub(crate) fn forget(&mut self, frame: Option<&str>) {
        let owed = &mut self.owed;
        owed.retain(|owed| frame.is_some() && owed.target.scripts_in() != frame);
    }
}

/// The inputs of an action, or of a part of it, that go to a page by one command.
pub(crate) struct Gesture {
    /// Where they go: without the debugger state of its tab, which holds it, once they
    /// are owed.
    target: CdpTarget,
    method: &'static str,
    events: Vec<Value>,
    /// Whether they end what the page got before, and so go also when it got none of them.
    ends: bool,
    /// What the page had got before them, when it counts them.
    before: Option<Count>,
    /// How many of them it got, by what is known.
    got: usize,
}

/// What a page says that it got ([`inputs_got`]).
#[derive(Clone, serde::Deserialize)]
struct Count {
    /// How many presses and releases.
    inputs: u64,
    /// Whether none of its windows was left out.
    all: bool,
    /// Which windows it has.
    windows: String,
}

impl Count {
    /// How many it got since `before`, when they went to the same windows: a page that
    /// they led to, which may be shown by now, got none of them.
    fn since(&self, before: &Self) -> Option<usize> {
        let more = self.inputs.checked_sub(before.inputs)?;
        let more = more.try_into().ok()?;
        (self.windows == before.windows).then_some(more)
    }
}

/// Where inputs are in what a call sends one right after the other, as the keys of a text.
#[derive(Clone, Copy)]
struct Place {
    first: bool,
    last: bool,
}

/// That of those of an action of their own.
const ALONE: Place = Place {
    first: true,
    last: true,
};

impl Gesture {
    fn of(target: &CdpTarget, method: &'static str, events: Vec<Value>) -> Self {
        Self {
            target: target.clone(),
            method,
            events,
            ends: false,
            before: None,
            got: 0,
        }
    }

    /// Whether the page counts them: not a turn of the wheel, nor a text put in.
    fn is_counted(&self) -> bool {
        let counted = [
            "mousePressed",
            "mouseReleased",
            "keyDown",
            "rawKeyDown",
            "keyUp",
        ];
        let kind = |event: &Value| {
            event["type"]
                .as_str()
                .is_some_and(|it| counted.contains(&it))
        };
        self.events.iter().all(kind)
    }

    /// Asks the page how many it got before them, if it counts them.
    async fn counted(mut self) -> Self {
        if self.is_counted() {
            self.before = count(&self.target).await.ok().flatten();
        }
        self
    }

    /// [`Self::counted`], once what the page is owed of others went: they would count
    /// too. While something keeps that from it, it misses these.
    async fn begun(self) -> Self {
        let paid = match self.target.debugger() {
            Some(state) => Box::pin(paid(Arc::downgrade(&state))).await,
            None => true,
        };
        if paid { self.counted().await } else { self }
    }

    /// How many of them the page got: as it counts them, or by what Chrome said where it
    /// does not see them all (they went to a frame of another origin, maybe), or another
    /// page is shown by now. Fails while a dialog blocks it.
    async fn reached(&self) -> Blockable<usize> {
        let Some(before) = &self.before else {
            return Ok(self.got);
        };
        let Some(now) = count(&self.target).await? else {
            return Ok(self.got);
        };
        let all = now.all;
        let counted = now.since(before);
        let counted = counted.filter(|n| *n <= self.events.len() && (all || *n > self.got));
        Ok(counted.unwrap_or(self.got))
    }

    /// Sends those of the first `upto` that the page did not get; what blocked it before
    /// it got them, if anything.
    async fn send(&mut self, upto: usize, at: Place) -> Result<Option<Interruption>, String> {
        while let Some(event) = self.events[..upto].get(self.got) {
            if at.first && self.before.is_none() {
                run_on(&self.target).await;
            }
            let sending = self.target.send_interruptible(self.method, event.clone());
            let stopped = match sending.await {
                Ok(Ok(_)) => None,
                Ok(Err(e)) => return Err(crate::handler::cdp_failure("CDP Error", &e)),
                Err(Interruption::Missed(by)) => return Ok(Some(*by)),
                Err(blocked) => Some(blocked),
            };
            self.got += 1;
            if stopped.is_some() {
                return Ok(stopped);
            }
        }
        let told = !at.last || self.before.is_none() || !self.target.may_pause().await;
        Ok(if told { None } else { self.dropped(upto).await })
    }

    /// The pause that kept the page from getting one of the first `upto`, which Chrome
    /// answered before it told of the pause, if any.
    async fn dropped(&self, upto: usize) -> Option<Interruption> {
        if self.reached().await.ok()? >= upto {
            return None;
        }
        run_on(&self.target).await;
        let paused = self.target.paused_here().await;
        paused.map(|Paused(at)| Interruption::Paused(at))
    }

    /// Sends the first `upto` of them; what blocked the page before it got them, if
    /// anything: [`Interruption::Missed`] when it got none. It is owed the rest then, all
    /// of what follows the last one that it got, unless it got none. Of an action that
    /// failed, only the release of what was pressed.
    async fn go(mut self, upto: usize, at: Place) -> Result<Option<Interruption>, CallToolError> {
        let stopped = match self.send(upto, at).await {
            // The action closed its own tab (`window.close()` in a handler): it
            // happened, and its release may never be answered (ISSUE-90).
            Ok(None | Some(Interruption::Closed)) => return Ok(None),
            Ok(Some(stopped)) => stopped,
            Err(failure) => {
                let left = self.events.into_iter().skip(self.got + 1);
                let releases = left.take_while(is_release);
                finish(&self.target, self.method, releases).await;
                return Err(CallToolError::from_message(failure));
            }
        };
        if let Ok(got) = self.reached().await {
            self.got = got;
        }
        let missed = self.got == 0 && !self.ends;
        self.owe().await;
        Ok(Some(match missed {
            true => Interruption::Missed(Box::new(stopped)),
            false => stopped,
        }))
    }

    /// Leaves them for when the page runs again.
    async fn owe(mut self) {
        let state = self.target.debugger().unwrap_or_default();
        self.target = self.target.apart();
        state.lock().await.owes.owed.push_back(self);
        pay(&state);
    }
}

/// Whether `event` lets go of a button or a key.
fn is_release(event: &Value) -> bool {
    matches!(event["type"].as_str(), Some("mouseReleased" | "keyUp"))
}

/// What the page of `target` got so far; `None` when it does not tell, as one that the
/// tab is leaving for another: only that one would answer, once its server does. Fails
/// while a dialog blocks it.
async fn count(target: &CdpTarget) -> Blockable<Option<Count>> {
    if let Some(open) = target.open_dialog().await {
        return Err(Interruption::Dialog(open));
    }
    let snippet = inputs_got();
    let counting = crate::handler::snippet_unless_blocked(target, &snippet);
    match of_the_page_shown(target, counting).await {
        Some(Ok(Ok(value))) => Ok(serde_json::from_value(value).ok()),
        Some(Ok(Err(blocked))) => Err(blocked),
        Some(Err(_)) | None => Ok(None),
    }
}

/// What `work` asks the page of `target`, unless the tab is leaving it for another, or
/// does meanwhile.
async fn of_the_page_shown<T>(target: &CdpTarget, work: impl Future<Output = T>) -> Option<T> {
    if target.leaving().await.is_some() {
        return None;
    }
    // On the heap: every input tool holds one, some of them several.
    let asking = Box::pin(target.unless_left(Duration::ZERO, work));
    asking.await.ok()
}

/// Lets the page of a tab that something may pause run what the call led to so far
/// (the scroll of its element into view, its focus, the last input): a pause in that
/// so comes before the next input, and not as the page gets it. 33 ms or so, on a tab
/// that is being debugged alone, for what the page does not count ([`inputs_got`]).
pub(crate) async fn run_on(target: &CdpTarget) {
    if target.may_pause().await {
        ran_on(target).await;
    }
}

/// Waits until the page of `target` ran what waits for its next frame.
async fn ran_on(target: &CdpTarget) {
    let running = crate::util::js::ran_on();
    let running = crate::handler::page_wait::value(target, &running);
    of_the_page_shown(target, running).await;
}

/// Sends `events`, the inputs of an action, with `method`; what blocked the page before
/// it got them all, if anything: [`Interruption::Missed`] when it got none, and it gets
/// the rest as it runs again otherwise.
pub(crate) async fn sent(
    target: &CdpTarget,
    method: &'static str,
    events: Vec<Value>,
) -> Result<Option<Interruption>, CallToolError> {
    let all = events.len();
    let gesture = Gesture::of(target, method, events).begun().await;
    gesture.go(all, ALONE).await
}

/// Sends `press`, as [`sent`] does. Its `release` comes by another call, unless something
/// blocked the page: it then gets that as it runs again, if it got the press.
pub(crate) async fn pressed(
    target: &CdpTarget,
    method: &'static str,
    (press, release): (Value, Value),
) -> Result<Option<Interruption>, CallToolError> {
    let gesture = Gesture::of(target, method, vec![press, release]);
    gesture.begun().await.go(1, ALONE).await
}

/// Sends `releases`, if any, which end an action the page got, as [`sent`] does.
pub(crate) async fn ended(
    target: &CdpTarget,
    method: &'static str,
    releases: Vec<Value>,
) -> Result<Option<Interruption>, CallToolError> {
    if releases.is_empty() {
        return Ok(None);
    }
    let all = releases.len();
    let gesture = Gesture {
        ends: true,
        ..Gesture::of(target, method, releases)
    };
    gesture.begun().await.go(all, ALONE).await
}

/// Types a text, whose characters `keys` are the command and the inputs of: one right
/// after the other, as the page is asked once how many it got before. What blocked it
/// before it got them all, if anything, as [`sent`] says it: the rest of the text is not
/// typed then, only the key that was down goes up.
pub(crate) async fn typed(
    target: &CdpTarget,
    keys: impl Iterator<Item = (&'static str, Vec<Value>)>,
) -> Result<Option<Interruption>, CallToolError> {
    let mut keys = keys.peekable();
    let (mut asked, mut before, mut first) = (false, None, true);
    while let Some((method, events)) = keys.next() {
        let all = events.len();
        let mut gesture = Gesture::of(target, method, events);
        if gesture.is_counted() {
            gesture = match asked {
                true => Gesture { before, ..gesture },
                false => gesture.begun().await,
            };
            asked = true;
            before = gesture.before.clone().map(|before| Count {
                inputs: before.inputs + all as u64,
                ..before
            });
        }
        let last = keys.peek().is_none();
        match gesture.go(all, Place { first, last }).await? {
            None => first = false,
            // The page got what was typed before.
            Some(Interruption::Missed(by)) if !first => return Ok(Some(*by)),
            blocked => return Ok(blocked),
        }
    }
    Ok(None)
}

/// Ends the drag that something stopped as it blocked the page, with the button held at
/// `(x, y)`, once it runs again. Chrome goes on with an HTML5 one, and took the next click
/// for its drop, of which the page got nothing; then the button goes up, which alone would
/// drop it there.
pub(crate) async fn give_up_drag(target: &CdpTarget, (x, y): (f64, f64)) {
    let released =
        json!({"type": "mouseReleased", "x": x, "y": y, "button": "left", "clickCount": 1});
    finish(target, CANCEL_DRAG, [json!({})]).await;
    finish(target, MOUSE, [released]).await;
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

/// Sends `rest`, what is left of an action the page got a part of, if anything, with
/// `method`, without waiting for it: once the page runs again, when something
/// blocks it.
pub(crate) async fn finish(
    target: &CdpTarget,
    method: &'static str,
    rest: impl IntoIterator<Item = Value>,
) {
    let rest = Gesture {
        ends: true,
        ..Gesture::of(target, method, rest.into_iter().collect())
    };
    if !rest.events.is_empty() {
        rest.owe().await;
    }
}

/// Sends what the page of a tab is owed, by its debugger `state`, unless something
/// blocks it: what is left then goes once it runs again, as this is called as the page
/// resumes and as its dialog closes.
pub(crate) fn pay(state: &Arc<Mutex<DebuggerState>>) {
    tokio::spawn(paid(Arc::downgrade(state)));
}

/// [`pay`] by the debugger state of `tab`, held only while one is sent; whether nothing is
/// owed any more.
async fn paid(tab: Weak<Mutex<DebuggerState>>) -> bool {
    let Some(state) = tab.upgrade() else {
        return true;
    };
    let paying = Arc::clone(&state.lock().await.owes.paying);
    drop(state);
    let _turn = paying.lock().await;
    while let Some(state) = tab.upgrade() {
        if !pays_one(&state).await {
            return state.lock().await.owes.owed.is_empty();
        }
    }
    true
}

/// Sends the first of what a tab's page is owed: whether there was one, and is not
/// owed still.
async fn pays_one(state: &Arc<Mutex<DebuggerState>>) -> bool {
    let Some(mut owed) = state.lock().await.owes.owed.pop_front() else {
        return false;
    };
    owed.target = owed.target.apart().with_debugger(Arc::clone(state));
    if owed.method == CANCEL_DRAG {
        // There is none to end until its `dragstart` handler, which something blocked,
        // returns.
        ran_on(&owed.target).await;
    }
    if owed.ends && owed.got == 0 && owed.before.is_none() {
        owed = owed.counted().await;
    }
    let all = owed.events.len();
    let following = Place {
        first: false,
        last: false,
    };
    let blocked = match owed.reached().await {
        Ok(0) if !owed.ends => return true,
        Ok(got) => {
            owed.got = got;
            matches!(owed.send(all, following).await, Ok(Some(_)))
        }
        Err(_) => true,
    };
    let left = blocked && owed.got < all;
    if left {
        owed.target = owed.target.apart();
        state.lock().await.owes.owed.push_front(owed);
    }
    !left
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::handler::cdp_domains::debugger::process_debugger_event_in;
    use crate::handler::cdp_domains::input::click_element::{ClickOptions, press_and_release};
    use crate::handler::cdp_domains::input::fill_input::FillOps;
    use crate::handler::cdp_domains::own_world;
    use crate::handler::cdp_domains::page::leaving::Leaving;
    use crate::handler::cdp_domains::tests::{
        call, make_event, mock_handler, register_tab_on, spawn_recording_mock,
    };
    use crate::handler::dialogs::{DialogState, OpenDialog};
    use cdp_browser_lite::BrowserClient;
    use cdp_browser_lite::test_support::mock_devtools::MockDevTools;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
    use std::time::Duration;

    /// What blocks a page, as its tab's state tells it, and the event that ends it.
    #[derive(Clone, Copy, Debug)]
    pub(crate) enum By {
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

        pub(crate) fn end(self, mock: &MockDevTools) {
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

    /// Whether `params`, of a `Runtime.evaluate`, ask a page how many inputs it got.
    pub(crate) fn asks_the_count(params: &Value) -> bool {
        own_world::snippet_of(params) == inputs_got()
    }

    /// What `mock` was asked to evaluate, but how many inputs it got.
    pub(crate) fn evaluated(mock: &MockDevTools) -> Vec<Value> {
        let asked = mock.commands_named("Runtime.evaluate").into_iter();
        let asked = asked.map(|command| command.params);
        asked.filter(|params| !asks_the_count(params)).collect()
    }

    /// [`blocked_at_the`] first event of type `kind`.
    pub(crate) async fn blocked_at(
        kind: &'static str,
        by: By,
    ) -> (&'static MockDevTools, crate::handler::McpHandler) {
        blocked_at_the(1, kind, by).await
    }

    /// A Chrome page that is blocked `by` something as it gets its event number `nth` of
    /// type `kind`, which Chrome so drops and answers, and a handler of its tab.
    pub(crate) async fn blocked_at_the(
        nth: usize,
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
        let met = std::sync::atomic::AtomicUsize::new(0);
        let meets = move |params: &Value| {
            let meets = || met.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            if params["type"] == kind && meets() == nth {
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
    pub(crate) async fn inputs_then(mock: &MockDevTools, count: usize) -> Vec<String> {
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

    /// #463: the keys held for a click that the page missed are released as it runs again,
    /// as Chrome would drop that before, and those it missed too are not: no click was made.
    #[tokio::test]
    async fn the_keys_held_are_released_as_the_page_runs_again() {
        // (what the page is blocked at, the keys that it gets then)
        for (nth, kind, released) in [
            (1, "mousePressed", vec!["Shift", "Control"]),
            (2, "rawKeyDown", vec!["Control"]),
            (1, "rawKeyDown", vec![]),
        ] {
            // Given a page that pauses as it gets a key, or the button, of a click
            let (mock, handler) = blocked_at_the(nth, kind, By::Pause).await;
            mock.respond_with("Runtime.evaluate", |_| {
                let size = json!({"width": 100, "height": 100});
                json!({"result": {"result": {"type": "object", "value": size}}})
            });
            // When it is clicked with two keys held
            let args = json!({"x": 5, "y": 5, "modifiers": ["Control", "Shift"]});
            let click = crate::handler::cdp_domains::input::click_element::ClickElementTool::handle(
                call("click_element", args),
                &handler,
            );
            let error = click.await.unwrap_err().to_string();
            // Then it fails
            let says = "Nothing was clicked: the page blocked before it got the input. The page ";
            assert!(error.starts_with(says), "{error}");
            // And the keys that the page got go up once it runs again
            mock.clear_commands();
            By::Pause.end(mock);
            let ups = inputs_then(mock, released.len()).await;
            assert_eq!(ups, vec!["keyUp"; released.len()], "{kind}");
            let keys = mock.commands_named("Input.dispatchKeyEvent");
            let keys: Vec<_> = keys.iter().map(|key| key.params["key"].clone()).collect();
            assert_eq!(keys, released, "{kind}");
        }
    }

    /// #463: what a page is owed goes with its document, as what a frame of it is does
    /// with the frame's: the button would go up in the next one.
    #[tokio::test]
    async fn what_a_document_is_owed_goes_with_it() {
        // Given a paused tab, and a frame of another origin of it
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        register_tab_on(&session, mock.http_port).await;
        let page = session.target(None).await.unwrap();
        let state = page.debugger().unwrap();
        let address = format!("127.0.0.1:{}", mock.http_port);
        let browser = BrowserClient::connect(&address, Duration::from_secs(2));
        let attached = browser.await.unwrap().attach("FRAME").await.unwrap();
        let frame = attached.session_id().to_string();
        state.lock().await.register_frame("FRAME", attached);
        state.lock().await.paused_call_frame_id = Some("f1".into());
        let inside = page.frame_in(&frame).await.unwrap();
        let inside = inside.with_debugger(Arc::clone(&state));
        let owed = async || state.lock().await.owes.owed.len();
        let left = make_event("Runtime.executionContextsCleared", json!({}));
        // (whose document goes, and how: what is owed then)
        for (gone, count) in [("frame left", 1), ("frame removed", 1), ("page left", 0)] {
            for target in [&page, &inside] {
                finish(target, MOUSE, [json!({"type": "mouseReleased"})]).await;
            }
            assert_eq!(owed().await, 2);
            // When one of them goes, Then it is owed nothing
            match gone {
                "frame left" => {
                    process_debugger_event_in(&left, &state, Some(&frame)).await;
                }
                "frame removed" => {
                    state.lock().await.forget_frame_target("FRAME");
                }
                _ => {
                    process_debugger_event_in(&left, &state, None).await;
                }
            }
            assert_eq!(owed().await, count, "{gone}");
            state.lock().await.owes.forget(None);
        }
        assert!(inputs(mock).is_empty());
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
            give_up_drag(&target, (1.0, 2.0)).await;
            assert_eq!(inputs_then(mock, 1).await, ["mousePressed"]);
            mock.clear_commands();
            // Then it is as it runs again, after what waits for its next frame ran, and
            // the button goes up
            by.end(mock);
            assert_eq!(inputs_then(mock, 2).await, [CANCEL_DRAG, "mouseReleased"]);
            let commands = mock.commands();
            let at = |method: &str| commands.iter().position(|c| c.method == method);
            let ran = commands.iter().position(|c| {
                c.method == "Runtime.evaluate"
                    && own_world::snippet_of(&c.params).contains("requestAnimationFrame")
            });
            assert!(ran.is_some() && ran < at(CANCEL_DRAG), "{commands:?}");
        }
    }

    /// What a page does as it gets the input at which something blocks it.
    #[derive(Clone, Copy, Debug)]
    struct Met {
        by: By,
        /// The type of the input.
        at: &'static str,
        /// Whether the page got it all the same, as of some that were on their way.
        got: bool,
        /// Whether it is told of only once the page is asked something.
        late: bool,
        /// Whether the page sees what gets its inputs.
        seen: bool,
    }

    impl Met {
        /// One that is told at once, by a page that counts its inputs.
        fn told(by: By, at: &'static str, got: bool) -> Self {
            let (late, seen) = (false, true);
            Self {
                by,
                at,
                got,
                late,
                seen,
            }
        }
    }

    /// A page that counts its inputs, and is blocked once, as `met` says.
    struct Counting {
        met: Met,
        debugger: Arc<Mutex<DebuggerState>>,
        dialog: Arc<Mutex<DialogState>>,
        count: AtomicU64,
        over: AtomicBool,
        untold: AtomicBool,
    }

    impl Counting {
        fn blocked(&self) -> bool {
            let paused = self.debugger.try_lock().unwrap();
            let paused = paused.paused_call_frame_id.is_some();
            paused || self.untold.load(SeqCst) || self.dialog.try_lock().unwrap().open.is_some()
        }

        /// It gets an input.
        fn gets(&self, params: &Value) -> Value {
            let Met { by, at, got, .. } = self.met;
            let blocks = params["type"] == at && !self.over.swap(true, SeqCst);
            let dropped = self.blocked() || (blocks && !got);
            self.count.fetch_add(u64::from(!dropped), SeqCst);
            match blocks && self.met.late {
                true => self.untold.store(true, SeqCst),
                false if blocks => by.block(&self.debugger, &self.dialog),
                false => {}
            }
            json!({})
        }

        /// It is asked something.
        fn says(&self, params: &Value) -> Value {
            if self.untold.swap(false, SeqCst) {
                self.met.by.block(&self.debugger, &self.dialog);
            }
            if !asks_the_count(params) {
                return json!({});
            }
            let Met { seen, .. } = self.met;
            let inputs = if seen { self.count.load(SeqCst) } else { 40 };
            let count = json!({"inputs": inputs, "all": seen, "windows": "1"});
            json!({"result": {"result": {"type": "object", "value": count}}})
        }
    }

    /// A Chrome tab with a breakpoint whose page is blocked as `met` says, and its handler.
    async fn counting(met: Met) -> (&'static MockDevTools, crate::handler::McpHandler, CdpTarget) {
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let target = session.target(None).await.unwrap();
        let page = Arc::new(Counting {
            met,
            debugger: session.debugger_state(None).unwrap(),
            dialog: session.dialog_state(None).unwrap(),
            count: AtomicU64::new(40),
            over: AtomicBool::new(false),
            untold: AtomicBool::new(false),
        });
        let breakpoints = &mut page.debugger.lock().await.breakpoints;
        breakpoints.add(Default::default());
        for method in [MOUSE, "Input.dispatchKeyEvent"] {
            let page = Arc::clone(&page);
            mock.respond_with(method, move |params| page.gets(params));
        }
        let says = Arc::clone(&page);
        mock.respond_with("Runtime.evaluate", move |params| says.says(params));
        mock.clear_commands();
        (mock, handler, target)
    }

    const PRESS: &str = "mousePressed";
    const RELEASE: &str = "mouseReleased";

    /// What blocks a page as it is clicked, and the [`Met`] of it: (at, whether the page
    /// got that, told late, seen); then whether it is told as missed, and what goes as the
    /// page runs again.
    type HowMuch = (
        By,
        (&'static str, bool, bool, bool),
        bool,
        &'static [&'static str],
    );
    const HOW_MUCH: [HowMuch; 13] = [
        (By::Pause, (PRESS, true, false, true), false, &[RELEASE]),
        (By::Pause, (PRESS, false, false, true), true, &[]),
        (By::Pause, (RELEASE, true, false, true), false, &[]),
        (By::Pause, (RELEASE, false, false, true), false, &[RELEASE]),
        // Told once all of it was answered
        (By::Pause, (PRESS, false, true, true), true, &[]),
        (By::Pause, (PRESS, true, true, true), false, &[RELEASE]),
        (By::Pause, (RELEASE, false, true, true), false, &[RELEASE]),
        // In a frame that the page does not see: as Chrome says
        (By::Pause, (PRESS, false, false, false), true, &[]),
        (By::Pause, (RELEASE, false, false, false), false, &[RELEASE]),
        // So is the reply with a dialog, and not what goes
        (By::Alert, (PRESS, true, false, true), true, &[RELEASE]),
        (By::Alert, (PRESS, false, false, true), true, &[]),
        (By::Alert, (RELEASE, true, false, true), false, &[]),
        (By::Alert, (RELEASE, false, false, true), false, &[RELEASE]),
    ];

    /// #463: of the inputs that are on their way as something blocks a page, Chrome says
    /// at times that it got one that it dropped, or the other way about. The page tells how
    /// many it got: at once when it is paused, and as its dialog closes, which the reply
    /// does not wait for. So the button does not stay down, nor goes up twice.
    #[tokio::test]
    async fn the_page_says_how_much_of_an_action_it_got() {
        for (by, (at, got, late, seen), missed, then) in HOW_MUCH {
            // Given a page that something blocks as it is clicked
            let met = Met {
                late,
                seen,
                ..Met::told(by, at, got)
            };
            let (mock, _handler, target) = counting(met).await;
            // When it is, Then it is told as missed, or not
            let stopped = press_and_release(&target, (1.0, 2.0), &ClickOptions::default())
                .await
                .unwrap();
            let stopped = match &stopped {
                Some(Interruption::Missed(by)) if missed => Some(&**by),
                Some(Interruption::Missed(_)) => panic!("{met:?}: missed"),
                stopped => stopped.as_ref().filter(|_| !missed),
            };
            assert!(by.blocked(stopped), "{met:?}: {stopped:?}");
            // And it gets then what it did not
            mock.clear_commands();
            by.end(mock);
            assert_eq!(inputs_then(mock, then.len()).await, then, "{met:?}");
        }
    }

    /// #463: a press whose release comes by another call (a drag's, a key held for a
    /// click) has it at once when something blocked the page, and the page got the press.
    #[tokio::test]
    async fn a_press_alone_is_let_go_if_the_page_got_it() {
        for (by, got) in [
            (By::Alert, true),
            (By::Alert, false),
            (By::Pause, true),
            (By::Pause, false),
        ] {
            let met = Met::told(by, "mousePressed", got);
            let (mock, _handler, target) = counting(met).await;
            let button = ("mousePressed", "mouseReleased");
            let button = (json!({"type": button.0}), json!({"type": button.1}));
            let stopped = pressed(&target, MOUSE, button).await.unwrap();
            assert!(stopped.is_some(), "{met:?}");
            assert_eq!(inputs(mock), ["mousePressed"], "{met:?}");
            mock.clear_commands();
            by.end(mock);
            let then = if got { vec!["mouseReleased"] } else { vec![] };
            assert_eq!(inputs_then(mock, then.len()).await, then, "{met:?}");
        }
    }

    /// The page is asked once how many inputs it got for an action, and for a whole text;
    /// once more after them where something may pause it. It is waited for (two frames) only
    /// before what it does not count, a turn of the wheel, and there.
    #[tokio::test]
    async fn the_page_is_asked_once_for_an_action() {
        let asked = |mock: &MockDevTools| {
            let all = mock.commands_named("Runtime.evaluate").len();
            (all - evaluated(mock).len(), evaluated(mock).len())
        };
        for (breaks, each, waits) in [(false, 1, 0), (true, 2, 1)] {
            // Given a page, with a breakpoint or without one
            let met = Met::told(By::Pause, "", true);
            let (mock, _handler, target) = counting(met).await;
            if !breaks {
                let state = target.debugger().unwrap();
                state.lock().await.breakpoints = Default::default();
            }
            // When it is clicked twice, or typed into, Then it is asked so
            let twice = ClickOptions {
                count: 2,
                ..ClickOptions::default()
            };
            press_and_release(&target, (1.0, 2.0), &twice)
                .await
                .unwrap();
            assert_eq!(asked(mock), (each, 0), "{breaks}");
            mock.clear_commands();
            target.type_text("abc", false).await.unwrap();
            assert_eq!(asked(mock), (each, 0), "{breaks}");
            assert_eq!(inputs(mock), ["keyDown", "keyUp"].repeat(3));
            // And when its wheel is turned, Then it is waited for where it may pause
            mock.clear_commands();
            let wheel = vec![json!({"type": "mouseWheel"})];
            sent(&target, MOUSE, wheel).await.unwrap();
            assert_eq!(asked(mock), (0, waits), "{breaks}");
        }
    }

    /// What a page is owed goes before the next action begins: its inputs would count as
    /// those of that one, and the button go down twice.
    #[tokio::test]
    async fn an_action_begins_once_what_is_owed_went() {
        // Given a paused page that is owed a release
        let met = Met::told(By::Pause, "mousePressed", true);
        let (mock, _handler, target) = counting(met).await;
        let once = ClickOptions::default();
        let click = || press_and_release(&target, (1.0, 2.0), &once);
        assert!(click().await.unwrap().is_some());
        // When another action begins, Then it is not sent, and the page owed nothing of it
        let missed = click().await.unwrap();
        assert!(
            matches!(missed, Some(Interruption::Missed(_))),
            "{missed:?}"
        );
        assert_eq!(inputs(mock), ["mousePressed"]);
        // And one that begins as the page runs again comes after the release
        By::Pause.end(mock);
        while click().await.unwrap().is_some() {
            tokio::task::yield_now().await;
        }
        let all = [
            "mousePressed",
            "mouseReleased",
            "mousePressed",
            "mouseReleased",
        ];
        assert_eq!(inputs_then(mock, 4).await, all);
    }

    async fn dialog_of(handler: &crate::handler::McpHandler) -> Arc<Mutex<DialogState>> {
        let session = handler.session(None).await.unwrap();
        session.dialog_state(None).unwrap()
    }

    /// A page that a click led to, and that pauses, or opens an alert, as it loads, has a
    /// count of its own, which says nothing of the click: it was told as made on nothing.
    /// So has one with another frame.
    #[tokio::test]
    async fn the_next_page_says_nothing_of_the_click_that_led_to_it() {
        for by in [By::Pause, By::Alert] {
            // Given a page whose click leads to another, which something blocks
            let met = Met::told(by, "", true);
            let (mock, handler, target) = counting(met).await;
            let states = (target.debugger().unwrap(), dialog_of(&handler).await);
            let shown = Arc::new(AtomicU64::new(1));
            let next = Arc::clone(&shown);
            let goes = move || {
                next.store(2, SeqCst);
                by.block(&states.0, &states.1);
            };
            mock.respond_with(MOUSE, move |params| {
                let _ = (params["type"] == RELEASE).then(&goes);
                json!({})
            });
            mock.respond_with("Runtime.evaluate", move |_| {
                let windows = shown.load(SeqCst).to_string();
                let count = json!({"inputs": 0, "all": true, "windows": windows});
                json!({"result": {"result": {"type": "object", "value": count}}})
            });
            // When it is clicked, Then the page got the click
            let clicked = press_and_release(&target, (1.0, 2.0), &ClickOptions::default()).await;
            let clicked = clicked.unwrap();
            assert!(
                !matches!(clicked, Some(Interruption::Missed(_))),
                "{by:?}: {clicked:?}"
            );
        }
    }

    /// A tab on its way to a server that does not answer is not asked how many inputs it
    /// got, nor waited for: a click on a link took as long as the server, where the tab
    /// may pause, or with a key held.
    #[tokio::test]
    async fn a_page_that_the_tab_leaves_is_not_waited_for() {
        // Given a tab with a breakpoint whose page goes on to another as it is clicked, and
        // answers nothing from then on
        let met = Met::told(By::Pause, "", true);
        let (mock, handler, target) = counting(met).await;
        let dialog = dialog_of(&handler).await;
        mock.respond_with(MOUSE, move |params| {
            if params["type"] == RELEASE {
                let to = Leaving::left("http://slow.test/", Duration::ZERO);
                dialog.try_lock().unwrap().leaves = Some(to);
            }
            json!({})
        });
        let click = async || {
            let once = ClickOptions::default();
            let clicking = press_and_release(&target, (1.0, 2.0), &once);
            let held = [super::super::keys::Modifier::Shift];
            super::super::keys::holding(&target, &held, clicking).await
        };
        // When it is, with a key held, Then it is asked nothing more
        let clicked = tokio::time::timeout(Duration::from_secs(5), click()).await;
        assert!(clicked.unwrap().unwrap().is_none());
        assert_eq!(inputs(mock), ["rawKeyDown", PRESS, RELEASE, "keyUp"]);
        let commands = mock.commands();
        let after = commands.iter().rposition(|c| c.method == MOUSE).unwrap();
        let after = &commands[after..];
        assert!(
            !after.iter().any(|c| c.method == "Runtime.evaluate"),
            "{after:?}"
        );
    }
}
