//! What Chrome tells of what blocks a page, in its order, for the inputs of a call
//! (#463).
//!
//! Chrome drops an input for a page that a dialog, or a pause in the debugger, blocks,
//! and answers it as if it were done. While the page cannot say what it got (a dialog is
//! open), or does not count it (a move of the mouse), the order is the best word of it:
//! what blocks the page is told before the answer to an input that is dropped, and after
//! the answer to one whose handler left the dialog, or the pause, for later. It is not
//! exact of those on their way as the page blocks: a few in a hundred are told the other
//! way about on a loaded machine (measured on Chrome 158, see `docs/BEHAVIOUR.md`, "A
//! page that cannot answer"). So what goes to the page afterwards is not decided by it
//! (`input::gesture`).
//!
//! The answer and the events reach a call by two ways, which it reads when it gets to
//! run: on a loaded machine it found there, with the answer, what came after it, and took
//! a press that the page got for one that it missed, so that nobody let the button go.
//! How many events had come is noted as the answer comes, then.

use super::debugger::pause_location;
use crate::handler::dialogs::OpenDialog;
use crate::handler::interruption::Interruption;
use cdp_browser_lite::WsResponse;
use std::future::{Future, poll_fn};
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Wake, Waker};
use tokio::sync::broadcast::{Receiver, error::TryRecvError};

/// What the connection of a call tells, from the first input of the call on.
#[derive(Default)]
pub(super) struct Told(Mutex<Option<Heard>>);

/// What [`Told`] keeps of it.
struct Heard {
    /// The events that were not read yet, of every session.
    events: Receiver<WsResponse>,
    /// How many of them had come when the input was answered, once it is.
    at_its_answer: Option<usize>,
    dialog: Option<Interruption>,
    pause: Option<Interruption>,
}

/// The sessions whose events tell what blocks a page (`None`: the connection's own).
#[derive(Clone, Copy)]
pub(super) struct Sessions<'a> {
    /// That of its dialogs.
    pub(super) dialogs: Option<&'a str>,
    /// That of its pauses: the frame's own, in one of another origin.
    pub(super) pauses: Option<&'a str>,
}

impl Told {
    /// Listens to the events that `subscribe` gives, unless it does already.
    pub(super) fn listen(&self, subscribe: impl FnOnce() -> Receiver<WsResponse>) {
        self.heard().get_or_insert_with(|| Heard {
            events: subscribe(),
            at_its_answer: None,
            dialog: None,
            pause: None,
        });
    }

    /// What `sending`, an input, gives, noting how much had come as it is answered.
    pub(super) async fn noting<T>(self: &Arc<Self>, sending: impl Future<Output = T>) -> T {
        // Else the runtime may hold back what was answered, and wake the call itself.
        let mut sending = pin!(tokio::task::unconstrained(sending));
        poll_fn(|context| {
            let noting = Noting {
                told: Arc::clone(self),
                call: context.waker().clone(),
            };
            let waker = Waker::from(Arc::new(noting));
            sending.as_mut().poll(&mut Context::from_waker(&waker))
        })
        .await
    }

    /// What blocked the page when the input was answered, which it so missed.
    pub(super) fn at_the_answer(&self, of: Sessions<'_>) -> Option<Interruption> {
        let mut heard = self.heard();
        let heard = heard.as_mut()?;
        let came = heard.at_its_answer.take();
        heard.read(came.unwrap_or_else(|| heard.events.len()), of)
    }

    /// What blocks the page by all that came so far.
    pub(super) fn so_far(&self, of: Sessions<'_>) -> Option<Interruption> {
        let mut heard = self.heard();
        let heard = heard.as_mut()?;
        heard.at_its_answer = None;
        heard.read(heard.events.len(), of)
    }

    fn heard(&self) -> MutexGuard<'_, Option<Heard>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Heard {
    /// Reads the next `count` events: what blocks the page after them.
    fn read(&mut self, mut count: usize, of: Sessions<'_>) -> Option<Interruption> {
        while count > 0 {
            count -= match self.events.try_recv() {
                Ok(event) => {
                    self.take(&event, of);
                    1
                }
                // The state of the tab has what those told.
                Err(TryRecvError::Lagged(lost)) => {
                    usize::try_from(lost).map_or(count, |lost| lost.min(count))
                }
                Err(TryRecvError::Empty | TryRecvError::Closed) => count,
            };
        }
        self.dialog.clone().or_else(|| self.pause.clone())
    }

    /// Keeps what `event` tells, if anything, of a page whose events come from `of`.
    fn take(&mut self, event: &WsResponse, of: Sessions<'_>) {
        let params = event.params.as_ref();
        let (kept, now, from) = match event.method.as_deref() {
            Some("Page.javascriptDialogOpening") => {
                let opened = params.map(|it| Interruption::Dialog(OpenDialog::from_chrome(it)));
                (&mut self.dialog, opened, of.dialogs)
            }
            Some("Page.javascriptDialogClosed") => (&mut self.dialog, None, of.dialogs),
            Some("Debugger.paused") => {
                let paused = Interruption::Paused(params.and_then(pause_location));
                (&mut self.pause, Some(paused), of.pauses)
            }
            // A pause goes with its document, and Chrome does not say that it ended.
            Some("Debugger.resumed" | "Runtime.executionContextsCleared") => {
                (&mut self.pause, None, of.pauses)
            }
            _ => return,
        };
        if event.session_id.as_deref() == from {
            *kept = now;
        }
    }
}

/// Wakes a `call` that waits for the answer to an input, noting how much had come: the
/// task that reads the connection wakes it as it reads the answer, before what follows.
struct Noting {
    told: Arc<Told>,
    call: Waker,
}

impl Wake for Noting {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        if let Some(heard) = &mut *self.told.heard() {
            heard.at_its_answer = Some(heard.events.len());
        }
        self.call.wake_by_ref();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::cdp_domains::tests::make_event;
    use serde_json::{Value, json};
    use tokio::sync::{broadcast, oneshot};

    /// The page's session tells of its dialogs, and a frame's of its pauses.
    const OF: Sessions<'_> = Sessions {
        dialogs: Some("tab"),
        pauses: Some("frame"),
    };

    fn event(method: &str, params: Value, session: &str) -> WsResponse {
        WsResponse {
            session_id: Some(session.to_string()),
            ..make_event(method, params)
        }
    }

    /// An alert, and a pause, each with what ends it and what it stops an input with.
    fn blocks() -> [(WsResponse, WsResponse, Interruption); 2] {
        let alert = json!({"type": "alert", "message": "7"});
        let opened = Interruption::Dialog(OpenDialog::from_chrome(&alert));
        [
            (
                event("Page.javascriptDialogOpening", alert, "tab"),
                event("Page.javascriptDialogClosed", json!({}), "tab"),
                opened,
            ),
            (
                event("Debugger.paused", json!({"callFrames": []}), "frame"),
                event("Debugger.resumed", json!({}), "frame"),
                Interruption::Paused(None),
            ),
        ]
    }

    /// What blocked the page when an input was answered, and what does then, for a call
    /// that gets to run only once `before`, the answer and `after` came.
    async fn read_late(
        told: &Arc<Told>,
        events: &broadcast::Sender<WsResponse>,
        (before, after): (&[&WsResponse], &[&WsResponse]),
    ) -> (Option<Interruption>, Option<Interruption>) {
        let tell = |all: &[&WsResponse]| {
            for event in all {
                events.send((*event).clone()).unwrap();
            }
        };
        let (answer, answered) = oneshot::channel();
        let mut sending = pin!(told.noting(answered));
        let mut idle = Context::from_waker(Waker::noop());
        assert!(sending.as_mut().poll(&mut idle).is_pending());
        tell(before);
        answer.send(7).unwrap();
        tell(after);
        assert_eq!(sending.await, Ok(7));
        (told.at_the_answer(OF), told.so_far(OF))
    }

    /// #463: a call that gets to run late reads at once the answer to its input and what
    /// came after it, which did not keep the page from getting it.
    #[tokio::test]
    async fn what_came_after_the_answer_dropped_nothing() {
        for (blocked, ended, by) in blocks() {
            let (events, _) = broadcast::channel(16);
            let told = Arc::new(Told::default());
            told.listen(|| events.subscribe());
            // Given a page that is blocked after the answer, Then it got the input
            let read = read_late(&told, &events, (&[], &[&blocked])).await;
            assert_eq!(read, (None, Some(by.clone())));
            // And the next one of the call, sent to a blocked page, was dropped
            let read = read_late(&told, &events, (&[], &[])).await;
            assert_eq!(read, (Some(by.clone()), Some(by.clone())));
            // And one sent once it runs again was not
            events.send(ended.clone()).unwrap();
            assert_eq!(told.so_far(OF), None);
            let read = read_late(&told, &events, (&[], &[])).await;
            assert_eq!(read, (None, None));
            // And one answered once it was blocked was dropped
            let read = read_late(&told, &events, (&[&blocked], &[&ended])).await;
            assert_eq!(read, (Some(by), None));
        }
    }

    /// Only the page's own dialogs and pauses block it, and a pause goes with its
    /// document; of more events than a connection keeps, the last ones are read.
    #[test]
    fn what_blocks_the_page_is_told_from_the_rest() {
        let (events, _) = broadcast::channel(4);
        let told = Told::default();
        told.listen(|| events.subscribe());
        for (blocked, _, _) in blocks() {
            let session = Some("another".to_string());
            let elsewhere = WsResponse {
                session_id: session,
                ..blocked
            };
            events.send(elsewhere).unwrap();
        }
        assert_eq!(told.so_far(OF), None);
        let [_, (paused, _, by)] = blocks();
        events.send(paused.clone()).unwrap();
        assert_eq!(told.so_far(OF), Some(by.clone()));
        let another = event("Runtime.executionContextsCleared", json!({}), "frame");
        events.send(another.clone()).unwrap();
        assert_eq!(told.so_far(OF), None);
        for _ in 0..9 {
            events.send(another.clone()).unwrap();
        }
        events.send(paused).unwrap();
        assert_eq!(told.so_far(OF), Some(by));
    }
}
