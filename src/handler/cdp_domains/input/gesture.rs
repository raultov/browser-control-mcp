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

/// The command of every key.
const KEYS: &str = "Input.dispatchKeyEvent";

/// Ends the HTML5 drag that the mouse is in.
const CANCEL_DRAG: &str = "Input.cancelDragging";

/// What a tab's page is owed, in the order it goes.
#[derive(Default)]
pub(crate) struct Debts {
    owed: VecDeque<Debt>,
    /// The number of the last one.
    last: u64,
    /// Held while they are paid, one after the other.
    paying: Arc<Mutex<()>>,
}

/// What is left of an action, and the number that tells it from others.
#[derive(Clone)]
struct Debt {
    number: u64,
    left: Gesture,
}

impl Debts {
    /// Forgets those of the frame attached as session `frame`, or all of them (`None`, the
    /// page): the document they were for is gone, and another is in its place.
    pub(crate) fn forget(&mut self, frame: Option<&str>) {
        let owed = &mut self.owed;
        owed.retain(|debt| frame.is_some() && debt.left.target.scripts_in() != frame);
    }

    fn add(&mut self, left: Gesture) {
        self.last += 1;
        let number = self.last;
        self.owed.push_back(Debt { number, left });
    }

    /// Keeps what is `left` of the debt of that `number` once it was paid, if anything; one
    /// that was forgotten meanwhile stays so.
    fn paid(&mut self, number: u64, left: Option<Gesture>) {
        let Some(at) = self.owed.iter().position(|debt| debt.number == number) else {
            return;
        };
        match left {
            Some(left) => self.owed[at].left = left,
            None => {
                self.owed.remove(at);
            }
        }
    }
}

/// The inputs of an action, or of a part of it, that go to a page by one command.
#[derive(Clone)]
pub(crate) struct Gesture {
    /// Where they go: without the debugger state of its tab, which holds it, once they
    /// are owed.
    target: CdpTarget,
    method: &'static str,
    events: Vec<Value>,
    /// Whether they end what the page got before, and so go also when it got none of them.
    ends: bool,
    /// What the page had got when the call began to send them, if it says so.
    before: Option<Arc<Count>>,
    /// How many of the call's it got since then and before these, as the keys of a text.
    earlier: usize,
    /// How many of them it got, by what is known.
    got: usize,
}

/// What a page says that it got ([`inputs_got`]).
#[derive(serde::Deserialize)]
struct Count {
    events: Events,
    /// Whether the input goes to no window that the page cannot read.
    all: bool,
    /// Which windows it has.
    windows: String,
}

/// How many of each event a page got.
#[derive(serde::Deserialize)]
struct Events {
    pointerdown: u64,
    pointerup: u64,
    drop: u64,
    dragend: u64,
    keydown: u64,
    keyup: u64,
}

impl Count {
    /// How many inputs it got since `before`, when they went to the same windows: a page
    /// that they led to, which may be shown by now, got none of them.
    fn since(&self, before: &Self) -> Option<usize> {
        let (now, then) = (&self.events, &before.events);
        // The release that drops what an HTML5 drag holds gives one of these, or both, and
        // no `pointerup`.
        let dropped = now.drop.checked_sub(then.drop)?;
        let dropped = dropped.max(now.dragend.checked_sub(then.dragend)?);
        let got = dropped
            + now.pointerdown.checked_sub(then.pointerdown)?
            + now.pointerup.checked_sub(then.pointerup)?
            + now.keydown.checked_sub(then.keydown)?
            + now.keyup.checked_sub(then.keyup)?;
        let got = got.try_into().ok()?;
        (self.windows == before.windows).then_some(got)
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

/// How many times in a row a page may say that it got less than Chrome did of what it is
/// owed before it is let be: what blocks it each time as that is sent ends the payment
/// until it runs again, so it does not get here.
const TRIES: usize = 3;

impl Gesture {
    fn of(target: &CdpTarget, method: &'static str, events: Vec<Value>) -> Self {
        Self {
            target: target.clone(),
            method,
            events,
            ends: false,
            before: None,
            earlier: 0,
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
            self.before = self.count().await.ok().flatten().map(Arc::new);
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

    /// What the page got so far of the mouse, or of the keyboard; `None` when it does not
    /// tell, as one that the tab is leaving for another: only that one would answer, once its
    /// server does. Fails while a dialog blocks it.
    async fn count(&self) -> Blockable<Option<Count>> {
        if let Some(open) = self.target.open_dialog().await {
            return Err(Interruption::Dialog(open));
        }
        let snippet = inputs_got(self.method != MOUSE);
        let counting = crate::handler::snippet_unless_blocked(&self.target, &snippet);
        match of_the_page_shown(&self.target, counting).await {
            Some(Ok(Ok(value))) => Ok(serde_json::from_value(value).ok()),
            Some(Ok(Err(blocked))) => Err(blocked),
            Some(Err(_)) | None => Ok(None),
        }
    }

    /// How many of them the page got: as it counts them, or by what Chrome said where it
    /// cannot (they went to a frame of another origin), or another page is shown by now.
    /// Fails while a dialog blocks it.
    async fn reached(&self) -> Blockable<usize> {
        let Some(before) = &self.before else {
            return Ok(self.got);
        };
        let Some(now) = self.count().await? else {
            return Ok(self.got);
        };
        // One that did not get all that came before these got none of them.
        let counted = now.since(before).map(|n| n.saturating_sub(self.earlier));
        let counted = counted.filter(|n| *n <= self.events.len() && (now.all || *n > self.got));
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

    /// Sends what the page is owed of them, one by one, as it says after each whether it got
    /// it: Chrome does not for sure, of one that is on its way as something blocks the page
    /// again (the next step of the debugger, a second dialog). Whether it is owed some
    /// still, as that does.
    async fn pays(&mut self) -> bool {
        let following = Place {
            first: false,
            last: false,
        };
        let mut tries = 0;
        loop {
            let got = match self.reached().await {
                // It says so once its dialog closes.
                Err(_) => return true,
                // It missed the action: none of it goes.
                Ok(0) if !self.ends => return false,
                Ok(got) => got,
            };
            tries = if got < self.got { tries + 1 } else { 0 };
            self.got = got;
            if got >= self.events.len() || tries == TRIES {
                return false;
            }
            match self.send(got + 1, following).await {
                Err(_) => return false,
                Ok(Some(_)) if self.got == got => return true,
                Ok(_) => {}
            }
        }
    }

    /// Leaves them for when the page runs again.
    async fn owe(mut self) {
        let state = self.target.debugger().unwrap_or_default();
        self.target = self.target.apart();
        state.lock().await.owes.add(self);
        pay(&state);
    }
}

/// Whether `event` lets go of a button or a key.
fn is_release(event: &Value) -> bool {
    matches!(event["type"].as_str(), Some("mouseReleased" | "keyUp"))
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
    let running = Box::pin(crate::handler::page_wait::value(target, &running));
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
    text: impl Iterator<Item = (&'static str, Vec<Value>)> + Clone,
) -> Result<Option<Interruption>, CallToolError> {
    let mut keys = text.clone().peekable();
    let (mut asked, mut before, mut earlier, mut first) = (false, None, 0, true);
    let mut stopped = None;
    while let Some((method, events)) = keys.next() {
        let all = events.len();
        let mut gesture = Gesture::of(target, method, events);
        let counted = gesture.is_counted();
        if counted {
            if !asked {
                before = gesture.clone().begun().await.before;
                asked = true;
            }
            gesture.before = before.clone();
            gesture.earlier = earlier;
            earlier += all;
        }
        let last = keys.peek().is_none();
        match gesture.go(all, Place { first, last }).await? {
            None => first = false,
            // The page got what was typed before, or some of it.
            Some(Interruption::Missed(by)) if !first => {
                stopped = Some(*by);
                break;
            }
            blocked => return Ok(blocked),
        }
        if last && !counted {
            run_on(target).await;
            let paused = target.paused_here().await;
            stopped = paused.map(|Paused(at)| Interruption::Paused(at));
        }
    }
    if let (Some(_), Some(before)) = (&stopped, before) {
        let_up(target, text, before).await;
    }
    Ok(stopped)
}

/// Has the key of a `text` go up that something blocked the page at, when that is known
/// only as a later character is sent ([`typed`]): Chrome answered those between as done.
/// `before` is what the page had got before the text.
async fn let_up(
    target: &CdpTarget,
    text: impl Iterator<Item = (&'static str, Vec<Value>)>,
    before: Arc<Count>,
) {
    let asking = Gesture::of(target, KEYS, Vec::new());
    let now = asking.count().await.ok().flatten();
    let got = now.and_then(|now| now.since(&before));
    if let Some(mut down) = got.and_then(|got| key_down(target, text, got)) {
        down.before = Some(before);
        down.owe().await;
    }
}

/// The key of a `text` that a page which `got` so many of its inputs has down, if any.
fn key_down(
    target: &CdpTarget,
    text: impl Iterator<Item = (&'static str, Vec<Value>)>,
    mut got: usize,
) -> Option<Gesture> {
    let mut earlier = 0;
    for (method, events) in text {
        let all = events.len();
        let key = Gesture::of(target, method, events);
        if !key.is_counted() {
            continue;
        }
        if got < all {
            return (got > 0).then_some(Gesture {
                earlier,
                got,
                ..key
            });
        }
        got -= all;
        earlier += all;
    }
    None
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
    let first = state.lock().await.owes.owed.front().cloned();
    let Some(Debt { number, mut left }) = first else {
        return false;
    };
    left.target = left.target.apart().with_debugger(Arc::clone(state));
    if left.method == CANCEL_DRAG {
        // There is none to end until its `dragstart` handler, which something blocked,
        // returns.
        ran_on(&left.target).await;
    }
    if left.ends && left.got == 0 && left.before.is_none() {
        left = left.counted().await;
    }
    let owed = left.pays().await;
    left.target = left.target.apart();
    let mut state = state.lock().await;
    state.owes.paid(number, owed.then_some(left));
    !owed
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
        OWN_WORLD, call, make_event, mock_handler, on_own_runtime, register_tab_on,
        spawn_recording_mock,
    };
    use crate::handler::dialogs::{DialogState, OpenDialog};
    use cdp_browser_lite::BrowserClient;
    use cdp_browser_lite::test_support::mock_devtools::{MockDevTools, MockWsBehavior};
    use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
    use std::time::Duration;

    /// What blocks a page, as its tab's state tells it, and the event that ends it.
    #[derive(Clone, Copy, Debug, PartialEq)]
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
        let asked = own_world::snippet_of(params);
        asked == inputs_got(false) || asked == inputs_got(true)
    }

    /// The answer of a page that got `inputs`, `all` of them in the `windows` it can read.
    fn counts(inputs: u64, all: bool, windows: &str) -> Value {
        let events = json!({"pointerdown": inputs, "pointerup": 0, "drop": 0, "dragend": 0, "keydown": 0, "keyup": 0});
        let count = json!({"events": events, "all": all, "windows": windows});
        json!({"result": {"result": {"type": "object", "value": count}}})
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
        /// The type of the input, or [`ANY`].
        at: &'static str,
        /// How many of them come before it.
        after: usize,
        /// Whether the page got it all the same, as of some that were on their way.
        got: bool,
        when: Told,
        /// Whether the page sees what gets its inputs.
        seen: bool,
    }

    /// When the tab is told of what blocks its page.
    #[derive(Clone, Copy, Debug)]
    enum Told {
        Now,
        /// Once the page is asked something.
        Late,
        /// Not at all: the page runs on at once, as from a step to the next.
        Never,
    }

    /// An input of any type.
    const ANY: &str = "any";

    impl Met {
        /// One that is told at once, by a page that counts its inputs.
        fn told(by: By, at: &'static str, got: bool) -> Self {
            Self {
                by,
                at,
                after: 0,
                got,
                when: Told::Now,
                seen: true,
            }
        }
    }

    /// A page that counts its inputs, and is blocked as each of `mets` says, one after
    /// the other.
    struct Counting {
        mets: std::sync::Mutex<VecDeque<Met>>,
        seen: bool,
        debugger: Arc<Mutex<DebuggerState>>,
        dialog: Arc<Mutex<DialogState>>,
        count: AtomicU64,
        /// The types of those it got.
        got: std::sync::Mutex<Vec<String>>,
        /// What blocks it that is not told yet.
        untold: std::sync::Mutex<Option<By>>,
    }

    impl Counting {
        fn blocked(&self) -> bool {
            let paused = self.debugger.try_lock().unwrap();
            let paused = paused.paused_call_frame_id.is_some();
            let untold = self.untold.lock().unwrap().is_some();
            paused || untold || self.dialog.try_lock().unwrap().open.is_some()
        }

        /// What blocks it at the input `params`, if something does.
        fn meets(&self, params: &Value) -> Option<Met> {
            self.mets.lock().unwrap().pop_front_if(|met| {
                let there = (met.at == ANY || params["type"] == met.at) && !self.blocked();
                let more = met.after;
                met.after -= usize::from(there && more > 0);
                there && more == 0
            })
        }

        /// It gets an input.
        fn gets(&self, params: &Value) -> Value {
            let blocks = self.meets(params);
            let dropped = self.blocked() || blocks.is_some_and(|met| !met.got);
            if !dropped {
                // It counts no text that no key types.
                let kind = params["type"].as_str();
                self.count.fetch_add(u64::from(kind.is_some()), SeqCst);
                let kind = kind.unwrap_or(INSERTED).to_string();
                self.got.lock().unwrap().push(kind);
            }
            match blocks.map(|met| (met.when, met.by)) {
                Some((Told::Now, by)) => by.block(&self.debugger, &self.dialog),
                Some((Told::Late, by)) => *self.untold.lock().unwrap() = Some(by),
                Some((Told::Never, _)) | None => {}
            }
            json!({})
        }

        /// It is asked something.
        fn says(&self, params: &Value) -> Value {
            if let Some(by) = self.untold.lock().unwrap().take() {
                by.block(&self.debugger, &self.dialog);
            }
            if !asks_the_count(params) {
                return json!({});
            }
            let inputs = if self.seen {
                self.count.load(SeqCst)
            } else {
                40
            };
            counts(inputs, self.seen, "1")
        }
    }

    /// A Chrome tab with a breakpoint whose page is blocked as `mets` say, and its handler.
    async fn counting(
        mets: &[Met],
    ) -> (&'static MockDevTools, crate::handler::McpHandler, CdpTarget) {
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let target = session.target(None).await.unwrap();
        counts_on(mock, &session, mets).await;
        (mock, handler, target)
    }

    /// Has the page of `mock`, in a tab of `session`, be blocked as `mets` say.
    async fn counts_on(
        mock: &MockDevTools,
        session: &crate::handler::BrowserSession,
        mets: &[Met],
    ) -> Arc<Counting> {
        let page = Arc::new(Counting {
            mets: std::sync::Mutex::new(mets.iter().copied().collect()),
            seen: mets.iter().all(|met| met.seen),
            debugger: session.debugger_state(None).unwrap(),
            dialog: session.dialog_state(None).unwrap(),
            count: AtomicU64::new(40),
            got: std::sync::Mutex::default(),
            untold: std::sync::Mutex::new(None),
        });
        let breakpoints = &mut page.debugger.lock().await.breakpoints;
        breakpoints.add(Default::default());
        for method in [MOUSE, "Input.dispatchKeyEvent", INSERTED] {
            let page = Arc::clone(&page);
            mock.respond_with(method, move |params| page.gets(params));
        }
        let says = Arc::clone(&page);
        mock.respond_with("Runtime.evaluate", move |params| says.says(params));
        mock.clear_commands();
        Arc::clone(&page)
    }

    const PRESS: &str = "mousePressed";
    const RELEASE: &str = "mouseReleased";
    /// The command of a character that no key types.
    const INSERTED: &str = "Input.insertText";

    /// What blocks a page as it is clicked, and the [`Met`] of it: (at, whether the page
    /// got that, when it is told, seen); then whether it is told as missed, and what goes as
    /// the page runs again.
    type HowMuch = (
        By,
        (&'static str, bool, Told, bool),
        bool,
        &'static [&'static str],
    );
    const HOW_MUCH: [HowMuch; 13] = [
        (By::Pause, (PRESS, true, Told::Now, true), false, &[RELEASE]),
        (By::Pause, (PRESS, false, Told::Now, true), true, &[]),
        (By::Pause, (RELEASE, true, Told::Now, true), false, &[]),
        (
            By::Pause,
            (RELEASE, false, Told::Now, true),
            false,
            &[RELEASE],
        ),
        // Told once all of it was answered
        (By::Pause, (PRESS, false, Told::Late, true), true, &[]),
        (
            By::Pause,
            (PRESS, true, Told::Late, true),
            false,
            &[RELEASE],
        ),
        (
            By::Pause,
            (RELEASE, false, Told::Late, true),
            false,
            &[RELEASE],
        ),
        // In a frame that the page does not see: as Chrome says
        (By::Pause, (PRESS, false, Told::Now, false), true, &[]),
        (
            By::Pause,
            (RELEASE, false, Told::Now, false),
            false,
            &[RELEASE],
        ),
        // So is the reply with a dialog, and not what goes
        (By::Alert, (PRESS, true, Told::Now, true), true, &[RELEASE]),
        (By::Alert, (PRESS, false, Told::Now, true), true, &[]),
        (By::Alert, (RELEASE, true, Told::Now, true), false, &[]),
        (
            By::Alert,
            (RELEASE, false, Told::Now, true),
            false,
            &[RELEASE],
        ),
    ];

    /// #463: of the inputs that are on their way as something blocks a page, Chrome says
    /// at times that it got one that it dropped, or the other way about. The page tells how
    /// many it got: at once when it is paused, and as its dialog closes, which the reply
    /// does not wait for. So the button does not stay down, nor goes up twice.
    #[tokio::test]
    async fn the_page_says_how_much_of_an_action_it_got() {
        for (by, (at, got, when, seen), missed, then) in HOW_MUCH {
            // Given a page that something blocks as it is clicked
            let met = Met {
                when,
                seen,
                ..Met::told(by, at, got)
            };
            let (mock, _handler, target) = counting(&[met]).await;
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
            let (mock, _handler, target) = counting(&[met]).await;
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
            let (mock, _handler, target) = counting(&[met]).await;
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

    /// What a page is owed goes until it gets it, once, when something blocks it again just
    /// as that is sent: the next step of the debugger, a second dialog of its handler.
    #[tokio::test]
    async fn what_a_page_is_owed_goes_until_it_gets_it() {
        for (by, got, when) in [
            (By::Pause, false, Told::Now),
            (By::Pause, false, Told::Late),
            (By::Pause, true, Told::Now),
            (By::Alert, false, Told::Now),
            (By::Alert, true, Told::Now),
        ] {
            // Given a page that is owed a release
            let again = Met {
                when,
                ..Met::told(by, RELEASE, got)
            };
            let (mock, _handler, target) = counting(&[Met::told(by, PRESS, true), again]).await;
            let once = ClickOptions::default();
            press_and_release(&target, (1.0, 2.0), &once).await.unwrap();
            // When something blocks it again as that is sent
            by.end(mock);
            assert_eq!(inputs_then(mock, 2).await, [PRESS, RELEASE], "{again:?}");
            // Then it goes again as it runs on, if the page did not get it
            by.end(mock);
            let all = if got { 2 } else { 3 };
            let all = [PRESS, RELEASE, RELEASE][..all].to_vec();
            assert_eq!(inputs_then(mock, 3).await, all, "{again:?}");
            let owed = target.debugger().unwrap();
            assert!(owed.lock().await.owes.owed.is_empty(), "{again:?}");
        }
    }

    /// What blocks a page as it gets one of the first inputs of an action, and again as it
    /// gets the rest: every way for it.
    fn every_met() -> Vec<Vec<Met>> {
        let (pause, alert) = (By::Pause, By::Alert);
        // (by, whether the page got the input, when it is told)
        let ways = [
            (pause, true, Told::Now),
            (pause, false, Told::Now),
            (pause, true, Told::Late),
            (pause, false, Told::Late),
            (alert, true, Told::Now),
            (alert, false, Told::Now),
        ];
        let met = |(by, got, when), after| Met {
            after,
            when,
            ..Met::told(by, ANY, got)
        };
        let firsts = ways.iter().flat_map(|&way| (0..4).map(move |at| (way, at)));
        firsts
            .flat_map(|(way, at)| {
                let first = met(way, at);
                let again = ways.into_iter().filter(move |again| again.0 == way.0);
                let again = again.chain([(way.0, false, Told::Never)]);
                let twice = again.map(move |again| vec![first, met(again, 0)]);
                std::iter::once(vec![first]).chain(twice)
            })
            .collect()
    }

    /// Ends what blocks `page` each time, until it is owed nothing and runs.
    async fn run_to_the_end(mock: &MockDevTools, page: &Counting) {
        let over = async {
            loop {
                let paused = page.debugger.lock().await.paused_call_frame_id.is_some();
                let open = page.dialog.lock().await.open.is_some();
                match (paused, open) {
                    (true, _) => By::Pause.end(mock),
                    (_, true) => By::Alert.end(mock),
                    _ if page.debugger.lock().await.owes.owed.is_empty() => break,
                    _ => {}
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        let over = tokio::time::timeout(Duration::from_secs(5), over).await;
        over.expect("blocked, or owed something, for ever");
    }

    /// What the page is done, the inputs of it, and those of each part that it may get
    /// alone: a key held for a click that it misses, the first characters of a text.
    type Whole = (
        &'static str,
        &'static [&'static str],
        &'static [&'static [&'static str]],
    );
    const TYPED: [&str; 2] = ["keyDown", "keyUp"];
    const WHOLES: [Whole; 4] = [
        ("clicked twice", &[PRESS, RELEASE, PRESS, RELEASE], &[]),
        (
            "clicked, a key held",
            &["rawKeyDown", PRESS, RELEASE, "keyUp"],
            &[&["rawKeyDown", "keyUp"]],
        ),
        ("typed a\t into", &["keyDown", "keyUp", INSERTED], &[&TYPED]),
        (
            "typed a\tbc into",
            &[
                "keyDown", "keyUp", INSERTED, "keyDown", "keyUp", "keyDown", "keyUp",
            ],
            &[
                &TYPED,
                &["keyDown", "keyUp", INSERTED],
                &["keyDown", "keyUp", INSERTED, "keyDown", "keyUp"],
            ],
        ),
    ];

    /// Does to the page of `target` what `action` names ([`WHOLES`]).
    async fn act(target: &CdpTarget, action: &str) -> Option<Interruption> {
        let clicks = |count| ClickOptions {
            count,
            ..ClickOptions::default()
        };
        let text = action.strip_prefix("typed ");
        if let Some(text) = text.and_then(|typed| typed.strip_suffix(" into")) {
            return target.type_text(text, false).await.unwrap();
        }
        let (point, twice) = ((1.0, 2.0), action == "clicked twice");
        if twice {
            return press_and_release(target, point, &clicks(2)).await.unwrap();
        }
        let once = clicks(1);
        let held = [super::super::keys::Modifier::Shift];
        let clicking = press_and_release(target, point, &once);
        let clicked = super::super::keys::holding(target, &held, clicking).await;
        clicked.unwrap()
    }

    /// What a page that something blocks as each of `all` says gets of the actions of
    /// [`WHOLES`], which is so for [`a_page_gets_the_whole_of_an_action_or_none`].
    async fn gets_wholes(all: Vec<Vec<Met>>) {
        let mock = spawn_recording_mock().await;
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let target = session.target(None).await.unwrap();
        for (mets, (action, whole, parts)) in all.iter().flat_map(|it| WHOLES.map(|of| (it, of))) {
            // Given a page that something blocks as it gets an action
            let page = counts_on(mock, &session, mets).await;
            // When it is clicked, or typed into
            let stopped = act(&target, action).await;
            let at_once = page.got.lock().unwrap().clone();
            run_to_the_end(mock, &page).await;
            // Then it got all of it, or nothing, or what it may get alone
            let got = page.got.lock().unwrap().clone();
            let case = format!("{action}, {mets:?}: {stopped:?}, {got:?}");
            let part = got.is_empty() || parts.iter().any(|part| got == *part);
            assert!(got == whole || part, "{case}");
            // And it is told so: of a text that stopped, that it may hold a part
            let typed = action.starts_with("typed");
            let told = match &stopped {
                None => at_once == whole,
                Some(Interruption::Missed(_)) if typed => got.is_empty(),
                Some(Interruption::Missed(_)) => got != whole,
                Some(_) => typed || got == whole,
            };
            let asked = mets.iter().all(|met| met.by == By::Pause);
            assert!(told || stopped.is_some() && !asked, "{case}");
        }
    }

    /// #463: a page gets the whole of an action, in its order and once, or none of it,
    /// whatever blocks it at any of its inputs, and again as it gets the rest: of a text,
    /// its first characters. So a button, or a key, never stays down. And when it is a
    /// pause, which the page is asked at once, the reply says which.
    #[tokio::test]
    async fn a_page_gets_the_whole_of_an_action_or_none() {
        let mets = every_met();
        let some = mets.chunks(mets.len().div_ceil(24));
        let all = futures_util::future::join_all(some.map(|some| gets_wholes(some.to_vec())));
        // They share one task, and tokio has a task that did much in its turn wait for the
        // next one, with the lock that it just took: the mock found that of the tab taken.
        tokio::task::coop::unconstrained(all).await;
    }

    /// A page that says each time that it got less than Chrome answered is let be after
    /// some tries, and one for which Chrome refuses what it is owed after one; they are
    /// owed nothing more.
    #[tokio::test]
    async fn a_page_that_never_gets_what_it_is_owed_is_let_be() {
        for (answer, tries) in [
            (json!({}), TRIES),
            (
                json!({"error": {"code": -32000, "message": "interrupted"}}),
                1,
            ),
        ] {
            // Given a page that is owed a release, and counts none
            let (mock, _handler, target) = counting(&[Met::told(By::Pause, PRESS, true)]).await;
            let once = ClickOptions::default();
            press_and_release(&target, (1.0, 2.0), &once).await.unwrap();
            mock.respond_with(MOUSE, move |_| answer.clone());
            mock.clear_commands();
            // When it runs again, Then it is sent that so many times
            By::Pause.end(mock);
            assert_eq!(inputs_then(mock, tries + 1).await, vec![RELEASE; tries]);
            let state = target.debugger().unwrap();
            assert!(state.lock().await.owes.owed.is_empty());
        }
    }

    /// A page that counts more than it was sent, as a person clicks there too, says nothing
    /// of an action: Chrome's answers stand.
    #[tokio::test]
    async fn a_count_past_what_was_sent_says_nothing() {
        let (mock, _handler, target) = counting(&[]).await;
        let events = vec![json!({"type": PRESS}), json!({"type": RELEASE})];
        let gesture = Gesture::of(&target, MOUSE, events).counted().await;
        for (more, got) in [(0, 0), (1, 1), (2, 2), (3, 1)] {
            let counted = move |_: &Value| counts(40 + more, true, "1");
            mock.respond_with("Runtime.evaluate", counted);
            let gesture = Gesture {
                got: 1,
                ..gesture.clone()
            };
            assert_eq!(gesture.reached().await, Ok(got), "{more}");
        }
    }

    /// What a page counts of an input is one, whatever it gets of it: of the release that
    /// drops what an HTML5 drag holds no `pointerup`, and a `drop` only where it is taken.
    #[test]
    fn an_input_counts_once_whatever_tells_of_it() {
        let count = |more: &[(&str, u64)], windows: &str| -> Count {
            let mut events = json!({"pointerdown": 5, "pointerup": 5, "drop": 5, "dragend": 5, "keydown": 5, "keyup": 5});
            for (kind, more) in more {
                events[kind] = json!(5 + more);
            }
            let count = json!({"events": events, "all": true, "windows": windows});
            serde_json::from_value(count).unwrap()
        };
        let before = count(&[], "1");
        for (more, inputs) in [
            (&[("pointerdown", 1), ("pointerup", 1)][..], 2),
            (&[("keydown", 2), ("keyup", 1)], 3),
            (&[("drop", 1)], 1),
            (&[("drop", 1), ("dragend", 1)], 1),
            (&[("dragend", 1)], 1),
            (&[], 0),
        ] {
            assert_eq!(count(more, "1").since(&before), Some(inputs), "{more:?}");
            // And what another page counts says nothing of it
            assert_eq!(count(more, "2").since(&before), None, "{more:?}");
        }
        assert_eq!(before.since(&count(&[("keyup", 1)], "1")), None);
    }

    /// What a document is owed is forgotten with it also as it is being paid: the button
    /// would go up in the next one.
    #[tokio::test]
    async fn a_debt_forgotten_as_it_is_paid_stays_so() {
        // Given a page that is owed a release, and goes as it is sent that, for another
        // that something blocks
        let (mock, _handler, target) = counting(&[Met::told(By::Pause, PRESS, true)]).await;
        let once = ClickOptions::default();
        press_and_release(&target, (1.0, 2.0), &once).await.unwrap();
        let state = target.debugger().unwrap();
        let goes = Arc::clone(&state);
        mock.respond_with(MOUSE, move |_| {
            let mut tab = goes.try_lock().unwrap();
            tab.owes.forget(None);
            tab.paused_call_frame_id = Some("f2".into());
            json!({})
        });
        By::Pause.end(mock);
        assert_eq!(inputs_then(mock, 2).await, [PRESS, RELEASE]);
        // When that one runs on, Then nothing goes to it
        By::Pause.end(mock);
        assert_eq!(inputs_then(mock, 3).await, [PRESS, RELEASE]);
        assert!(state.lock().await.owes.owed.is_empty());
    }

    /// What a page is owed goes before the next action begins: its inputs would count as
    /// those of that one, and the button go down twice.
    #[tokio::test]
    async fn an_action_begins_once_what_is_owed_went() {
        // Given a paused page that is owed a release
        let met = Met::told(By::Pause, "mousePressed", true);
        let (mock, _handler, target) = counting(&[met]).await;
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
            let (mock, handler, target) = counting(&[met]).await;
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
                counts(0, true, &shown.load(SeqCst).to_string())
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
        let (mock, handler, target) = counting(&[met]).await;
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

    /// Nor is a tab waited for that starts on its way just as it is asked: Chrome holds the
    /// question for the page to come.
    #[tokio::test]
    async fn a_page_that_leaves_as_it_is_asked_is_not_waited_for() {
        const HELD: Duration = Duration::from_secs(4);
        // Given a tab with a breakpoint that leaves its page as that is asked what it got
        // of a click
        let mock = on_own_runtime(|| MockDevTools::start(MockWsBehavior::StayOpen));
        let world = |_: &_| json!({ "executionContextId": OWN_WORLD });
        mock.respond_with("Page.createIsolatedWorld", world);
        let handler = mock_handler(mock.http_port);
        let session = handler.session(None).await.unwrap();
        let target = session.target(None).await.unwrap();
        let state = session.debugger_state(None).unwrap();
        state.lock().await.breakpoints.add(Default::default());
        let dialog = session.dialog_state(None).unwrap();
        mock.respond_with("Runtime.evaluate", move |params| {
            if asks_the_count(params) && !mock.commands_named(MOUSE).is_empty() {
                let to = Leaving::left("http://slow.test/", Duration::ZERO);
                let mut page = std::iter::repeat_with(|| dialog.try_lock()).flatten();
                page.next().unwrap().leaves = Some(to);
                std::thread::sleep(HELD);
            }
            counts(0, true, "1")
        });
        // When it is clicked
        let since = std::time::Instant::now();
        let clicked = press_and_release(&target, (1.0, 2.0), &ClickOptions::default()).await;
        // Then the click is made, without that answer
        assert!(clicked.unwrap().is_none());
        assert!(since.elapsed() < HELD, "{:?}", since.elapsed());
    }
}
