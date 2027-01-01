//! When the threads of a Firefox tab pause and run again, as they announce it, but
//! for the pauses that are the server's own (#460).
//!
//! With `pause_on_exceptions` a page pauses at what its code throws, also when it
//! throws it to the server: to an outline that asks a custom element for its
//! state, or to what reads a value. Firefox has no way to leave that out, as Chrome
//! does (`own_world::named`, `handler::page_read`): the server resumes the thread
//! at once, and no tool is told that it paused.

use super::debugger::{PAUSE_POLL, not_paused_refusal};
use crate::handler::evaluation;
use crate::util::outline;
use bidi_browser_lite::bidi_lite::rdp::client::RdpClient;
use bidi_browser_lite::bidi_lite::rdp::debugger::{TargetThread, ThreadState, parse_thread_states};
use bidi_browser_lite::bidi_lite::rdp::protocol::RdpPacket;
use bidi_browser_lite::bidi_lite::rdp::resources::FrameInfo;
use bidi_browser_lite::{Debugger, EventFilter};
use std::collections::VecDeque;
use std::sync::Arc;
use tokio::sync::Mutex;
use tokio_stream::StreamExt;

/// A state of a thread, and the actor of its target: the page, or one of its
/// frames or workers.
type Announced = (Option<String>, ThreadState);

/// The states of the threads of a tab, in the order they are announced.
pub(super) struct States {
    debugger: Debugger,
    /// Held by the tool that steps, while it does.
    pub(super) stepping: Arc<Mutex<()>>,
    /// Each comes from its target.
    packets: EventFilter<RdpPacket>,
    /// Those announced while one before them was looked at.
    ahead: VecDeque<Announced>,
}

impl States {
    /// Those of the tab of `debugger` from now on.
    pub(super) fn of(debugger: &Debugger) -> Self {
        Self {
            debugger: debugger.clone(),
            stepping: Arc::default(),
            packets: debugger.on_any_thread_state(),
            ahead: VecDeque::new(),
        }
    }

    /// The next one a tool is told of; `None` when no more will come.
    pub(super) async fn next(&mut self) -> Option<Announced> {
        loop {
            while self.ahead.is_empty() {
                self.hear().await?;
            }
            let (target, state) = self.ahead.pop_front()?;
            if !self.passes_over(target.as_deref(), &state).await {
                return Some((target, state));
            }
        }
    }

    /// Waits for a packet and keeps its states; `None` when no more will come.
    async fn hear(&mut self) -> Option<()> {
        if let Ok(packet) = self.packets.next().await? {
            let states = parse_thread_states(&packet).into_iter();
            let of = |state| (packet.from.clone(), state);
            self.ahead.extend(states.map(of));
        }
        Some(())
    }

    /// Whether no tool is told of `state`, of the thread of `target`: a pause on an
    /// exception thrown to a read of the server's ([`thrown_to_a_read`]), whose
    /// thread this resumes, or one that has ended ([`Self::ended`]).
    ///
    /// Firefox announces a pause 20 ms after it, when the agent may have resumed
    /// the thread or left the page, and it answers nothing asked of the frame then:
    /// the 10 s waited for that held back all that the tab's threads announced.
    ///
    /// A tool is told of a thread that could not be resumed, and of all that is
    /// thrown while the agent steps: it may be stepping in code that a read runs,
    /// and resuming the thread would lose its place.
    async fn passes_over(&mut self, target: Option<&str>, state: &ThreadState) -> bool {
        let ThreadState::Paused {
            why,
            frame: Some(top),
        } = state
        else {
            return false;
        };
        let Some(target) = target.filter(|_| why["type"] == "exception") else {
            return false;
        };
        if self.stepping.try_lock().is_err() {
            return false;
        }
        let debugger = self.debugger.clone();
        let Some(thread) = debugger.thread_of(target) else {
            return true;
        };
        let goes_on = async {
            let to_a_read = why["exception"] == super::page::OTHER_DOCUMENT
                || thrown_to_a_read(debugger.client(), &thread, top).await;
            to_a_read && resumes(&thread).await
        };
        tokio::select! {
            biased;
            () = self.ended(target) => true,
            goes_on = goes_on => goes_on,
        }
    }

    /// Waits until the pause looked at, of the thread of `target`, has ended: the
    /// thread is announced to run again, or the target is gone with its document.
    async fn ended(&mut self, target: &str) {
        let runs = |(of, state): &Announced| {
            of.as_deref() == Some(target) && matches!(state, ThreadState::Resumed)
        };
        while !self.ahead.iter().any(runs) && self.debugger.thread_of(target).is_some() {
            let heard = tokio::time::timeout(PAUSE_POLL, self.hear()).await;
            if heard == Ok(None) {
                return;
            }
        }
    }
}

/// Resumes `thread`: whether it runs again.
async fn resumes(thread: &TargetThread) -> bool {
    let outcome = thread.resume().await;
    outcome.is_ok() || outcome.is_err_and(|error| not_paused_refusal(&error))
}

/// What a paused frame answers with the functions that run, its own first, one
/// `name@where` a line (128 at most). The debugger's own list lacks those of the
/// server's snippets, which run apart from the page's scripts (`js::WORLD`), and,
/// in an `<iframe>`, those of the page that holds it. It names no global, as a page
/// may have its own.
const STACK: &str = "(() => { try { null.x } catch (e) { return e.stack } })()";

/// Whether what the frame `top` of the paused `thread` threw goes to code of the
/// server's that reads something of the page ([`reads`]): the page's code that it
/// runs threw it (a getter, a `toJSON`, what those call), or itself.
async fn thrown_to_a_read(rdp: &RdpClient, thread: &TargetThread, top: &FrameInfo) -> bool {
    let Ok(told) = thread.evaluate_on_frame(&top.actor, STACK).await else {
        return false;
    };
    let stack = rdp.text_of(&told.result).await;
    stack.ok().flatten().is_some_and(|stack| reads(&stack))
}

/// Whether one of the functions that run, of `stack` ([`STACK`]), is one the
/// server reads with: a value ([`evaluation::READER`]), or for an outline what an
/// element's page gives it ([`outline::ASKER`]).
fn reads(stack: &str) -> bool {
    let names = stack.lines().filter_map(|line| line.split('@').next());
    // Those that follow only scheduled them: `setTimeout handler*name`
    let mut running = names.take_while(|name| !name.contains('*'));
    running.any(|name| [evaluation::READER, outline::ASKER].contains(&name))
}

#[cfg(test)]
mod tests {
    use super::super::debugger::{pause_on_exceptions, until_paused};
    use super::super::page::OTHER_DOCUMENT;
    use super::super::test_support::{self as ts, WAIT};
    use super::*;
    use bidi_browser_lite::test_support::MockRdp;
    use serde_json::{Value, json};

    /// The frame the page is paused in.
    const FRAME: &str = "server1.conn1.watcher39.process7//frame20";

    /// The stack a paused frame told in Firefox (`tests/fixtures/SOURCES.md`).
    fn stack(case: &str) -> String {
        let stacks: Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/rdp/stacks-thrown.json"
        ))
        .unwrap();
        stacks[case].as_str().unwrap().to_string()
    }

    /// A tab, and the states of its threads.
    async fn tab() -> (MockRdp, States) {
        let rdp = MockRdp::start().await.unwrap();
        let address = format!("127.0.0.1:{}", rdp.port());
        let client = RdpClient::connect(&address, WAIT).await.unwrap();
        let debugger = Debugger::attach_selected(&client).await.unwrap();
        (rdp, States::of(&debugger))
    }

    /// Its paused frame answers `told` when asked for its stack.
    fn tells(rdp: &MockRdp, told: Value) {
        rdp.respond_to_evaluations(move |request| {
            match request["text"] == STACK && request["frameActor"] == FRAME {
                true => told.clone(),
                false => json!({}),
            }
        });
    }

    /// The page's pause at `thrown`, as Firefox announces it.
    fn thrown(thrown: &str) -> Value {
        let why = json!({"type": "exception", "exception": thrown});
        let source = "server1.conn1.watcher39.process7//source18";
        let frame = json!({"actor": FRAME, "where": {"actor": source, "line": 1, "column": 90}});
        json!({"state": "paused", "why": why, "frame": frame})
    }

    /// Why the thread whose state is told next paused, or that it `runs`.
    async fn told(states: &mut States) -> Value {
        let next = tokio::time::timeout(WAIT * 2, states.next()).await;
        match next.expect("nothing is told").unwrap().1 {
            ThreadState::Paused { why, .. } => why,
            ThreadState::Resumed => json!("runs"),
        }
    }

    /// How many requests of `kind` were sent.
    fn sent(rdp: &MockRdp, kind: &str) -> usize {
        let requests = rdp.requests().into_iter();
        requests.filter(|r| r.request_type == kind).count()
    }

    /// #460: what a read of the server's makes the page throw (an outline that
    /// asks a custom element, a value's own code, those of an `<iframe>` too) and
    /// the guard of code that reached another document paused the page, which no
    /// tool could tell from a pause of its own. The thread is resumed, once for
    /// each, also when the same frame throws again, and no pause is told.
    #[tokio::test]
    async fn a_read_goes_on_past_what_the_page_throws_to_it() {
        // Its scripts may have long addresses: the stack comes as a `longString`
        let long = stack("outline").replace("/page:", &format!("/{}:", "x".repeat(2_000)));
        for (stack, what, asked) in [
            (stack("outline"), "mine", 1),
            (stack("iframe"), "mine", 1),
            (stack("value"), "mine", 1),
            (long, "mine", 1),
            (stack("timer"), OTHER_DOCUMENT, 0),
        ] {
            let (rdp, mut states) = tab().await;
            tells(&rdp, json!({"result": stack}));
            for times in 1..=2 {
                // When the page throws to a read, which may be announced twice
                let announced = vec![thrown(what), thrown(what)];
                rdp.emit_resources("thread-state", announced);
                // Then all that is told is that it runs
                assert_eq!(told(&mut states).await, "runs", "{stack}");
                assert_eq!(sent(&rdp, "resume"), times, "{stack}");
                assert_eq!(sent(&rdp, "evaluateJSAsync"), times * asked, "{stack}");
            }
            let resumed = rdp.wait_for_request("resume", WAIT).await.unwrap();
            assert_eq!(resumed.to, states.debugger.thread_actor(), "{stack}");
            assert_eq!(resumed.params["resumeLimit"], Value::Null, "{stack}");
        }
    }

    /// #460: what the page's code throws to itself or to the browser is told as
    /// before, and nobody resumes it: a timer's, an element's own method `get`,
    /// which looks like a getter, what a getter an outline asked left to run, and
    /// a getter the page's code asks. So is what a page that does not tell its
    /// stack throws, and a pause of another kind, which is not looked at. That
    /// another thread of the tab runs meanwhile is told after it.
    #[tokio::test]
    async fn what_the_page_throws_to_itself_is_told() {
        let (rdp, mut states) = tab().await;
        let frame = rdp.add_frame("http://localhost:8765/inner.html");
        let cases = ["timer", "own get", "later", "called"];
        let cases = cases.map(|case| json!({"result": stack(case)}));
        let untold = json!({"exception": {"type": "object"}});
        for told_stack in cases.into_iter().chain([untold]) {
            tells(&rdp, told_stack.clone());
            rdp.emit_resources("thread-state", vec![thrown("mine")]);
            rdp.emit_target_resources(&frame, "thread-state", vec![json!({"state": "resumed"})]);
            assert_eq!(told(&mut states).await["exception"], "mine", "{told_stack}");
            assert_eq!(told(&mut states).await, "runs", "{told_stack}");
        }
        assert_eq!(sent(&rdp, "evaluateJSAsync"), 5);
        rdp.pause("breakpoint", None);
        assert_eq!(told(&mut states).await["type"], "breakpoint");
        assert_eq!(
            (sent(&rdp, "evaluateJSAsync"), sent(&rdp, "resume")),
            (5, 0)
        );
    }

    /// #460: a pause that has ended when its frame is asked about (the agent resumed
    /// the thread, or left the page, before it was announced) is not told, and what
    /// comes after it is at once: Firefox answers nothing then, and everything
    /// waited 10 s.
    #[tokio::test]
    async fn a_pause_that_has_ended_holds_nothing_back() {
        let (rdp, mut states) = tab().await;
        // Firefox takes the question, and answers another
        tells(&rdp, json!({"resultID": "none"}));
        // When the thread is announced to run with its pause, nobody asks
        let runs = json!({"state": "resumed"});
        rdp.emit_resources("thread-state", vec![thrown("mine"), runs.clone()]);
        assert_eq!(told(&mut states).await, "runs");
        assert_eq!(sent(&rdp, "evaluateJSAsync"), 0);
        // When it is as its frame is asked, or the page is another by then
        for leaves in [false, true] {
            rdp.clear_requests();
            rdp.emit_resources("thread-state", vec![thrown("mine")]);
            let ends = async {
                rdp.wait_for_request("evaluateJSAsync", WAIT).await.unwrap();
                match leaves {
                    true => rdp.navigate(),
                    false => rdp.emit_resources("thread-state", vec![runs.clone()]),
                }
                rdp.pause("breakpoint", None);
            };
            let ((), first) = tokio::join!(ends, told(&mut states));
            // Then what is told is what came after
            let next = match leaves {
                true => first,
                false => {
                    assert_eq!(first, "runs");
                    told(&mut states).await
                }
            };
            assert_eq!(next["type"], "breakpoint", "{leaves}");
            assert_eq!(sent(&rdp, "resume"), 0);
        }
    }

    /// #460: what the page throws to a read is told while the agent steps, which may
    /// be in code that the read runs: resumed, the thread ran on, and the agent lost
    /// its place. Not once the step has ended.
    #[tokio::test]
    async fn what_a_read_is_thrown_is_told_while_the_agent_steps() {
        let (rdp, mut states) = tab().await;
        tells(&rdp, json!({"result": stack("outline")}));
        let stepping = states.stepping.clone().lock_owned().await;
        rdp.emit_resources("thread-state", vec![thrown("mine")]);
        assert_eq!(told(&mut states).await["exception"], "mine");
        assert_eq!(
            (sent(&rdp, "evaluateJSAsync"), sent(&rdp, "resume")),
            (0, 0)
        );
        drop(stepping);
        rdp.emit_resources("thread-state", vec![thrown("mine")]);
        assert_eq!(told(&mut states).await, "runs");
    }

    /// #460: a thread that Firefox does not resume is known to be paused still, but
    /// for one that was not. That a tool is then told of the pause has no test: the
    /// mock announces that the thread runs also when it refuses to resume it.
    #[tokio::test]
    async fn a_thread_that_is_not_resumed_is_known() {
        let (rdp, states) = tab().await;
        let thread = states.debugger.thread();
        for (error, goes_on) in [("unknownError", false), ("wrongState", true)] {
            let refusal = json!({"from": thread.thread_actor(), "error": error, "message": "no"});
            rdp.emit_before_reply("resume", refusal);
            assert_eq!(resumes(&thread).await, goes_on, "{error}");
        }
    }

    /// #460: a tab whose page throws to a read is resumed by whoever follows its
    /// threads, with no tool asking, and the page's next pause is the tab's.
    #[tokio::test]
    async fn a_tab_goes_on_past_what_a_read_is_thrown() {
        // Given a tab that pauses on exceptions
        let mock = ts::firefox_with_debugger().await;
        let rdp = mock.rdp().unwrap();
        let handler = ts::handler(&mock);
        let all = ts::call("pause_on_exceptions", json!({"state": "all"}));
        pause_on_exceptions(all, &handler).await.unwrap();
        let session = handler.firefox(None).await.unwrap();
        tells(rdp, json!({"result": stack("outline")}));
        // When its page throws to an outline
        rdp.emit_resources("thread-state", vec![thrown("mine")]);
        // Then its thread is resumed, and the next pause is the tab's
        assert!(rdp.wait_for_request("resume", WAIT).await.is_some());
        rdp.pause("breakpoint", None);
        let next = tokio::time::timeout(WAIT, until_paused(&session, "tab-1")).await;
        assert!(next.is_ok());
        ts::stop(&handler).await;
    }
}
