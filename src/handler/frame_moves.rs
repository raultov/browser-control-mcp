//! The frames a move in the tab's history takes to another page (#427), on
//! every browser.
//!
//! A link followed in an `<iframe>` adds an entry to the tab's history. A move
//! over it takes the frame back and leaves the page as it was, which tells
//! nothing of it: the call waited 30 s for the page. The browser tells which
//! frames go and what becomes of each, in events of its own ([`FrameTold`]).

use crate::backend::BackendError;
use std::collections::BTreeMap;
use std::time::Duration;
use tokio::time::{Instant, sleep_until, timeout};
use tokio_stream::{Stream, StreamExt};

/// The note of a reply when a frame the move took to another page had not
/// loaded it by the time `navigate` waits for one: the tab's page had.
pub(crate) const FRAME_NOT_LOADED_NOTE: &str =
    "a frame of the page, which the move takes to another page, had not loaded after 30 s";

/// Why a history move fails whose entry gives no page: what it was to take
/// there, the tab or a frame, stays where it is.
const NO_PAGE: &str = "the URL gave no page to show (its server answered none, as with a 204, or it is a download the browser saves): nothing moved";

/// What an event tells of the frame of the id `frame`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FrameTold {
    pub(crate) frame: String,
    pub(crate) does: Does,
}

/// What a frame does.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Does {
    /// It starts to go to the page at this URL.
    Goes(String),
    /// It starts to go to this URL within the page it shows.
    Moves(String),
    /// It goes to another by itself: one the move did not take is none of its.
    Leaves,
    /// It shows it, loaded or not.
    Shows,
    /// It loads no more: it has loaded its page, or it got none and stays.
    Stops,
}

/// What a browser tells of its frames, as it comes.
pub(crate) trait FrameEvents: Stream<Item = FrameTold> + Unpin {}

impl<E: Stream<Item = FrameTold> + Unpin> FrameEvents for E {}

/// A frame that went to the page at `url`.
struct Move {
    url: String,
    shown: bool,
    /// Whether it leaves the page it shows, before it has loaded, for another.
    leaves: bool,
    over: bool,
}

/// The frames that went since [`FrameMoves::told_by`], which goes before the
/// command that moves the tab: they are told before its reply.
pub(crate) struct FrameMoves<E> {
    events: E,
    went: BTreeMap<String, Move>,
}

impl<E: FrameEvents> FrameMoves<E> {
    /// Those `events` tell of.
    pub(crate) fn told_by(events: E) -> Self {
        Self {
            events,
            went: BTreeMap::new(),
        }
    }

    /// Runs `command`, the one that moves the tab, noting the frames that go
    /// by its reply.
    pub(crate) async fn during<T>(&mut self, command: impl Future<Output = T>) -> T {
        let mut command = std::pin::pin!(command);
        let reply = loop {
            tokio::select! {
                biased;
                Some(told) = self.events.next() => self.starts(told),
                reply = &mut command => break reply,
            }
        };
        // Told before the reply and not read yet: all of it, not what one
        // turn of the task may read.
        let told = async {
            while let Ok(Some(told)) = timeout(Duration::ZERO, self.events.next()).await {
                self.starts(told);
            }
        };
        tokio::task::unconstrained(told).await;
        reply
    }

    /// Notes what `told` says, a frame that starts to go one of the move's.
    fn starts(&mut self, told: FrameTold) {
        let shown = matches!(told.does, Does::Moves(_));
        match told.does {
            Does::Goes(url) | Does::Moves(url) if !self.went(&told.frame) => {
                let (leaves, over) = (false, false);
                let going = Move {
                    url,
                    shown,
                    leaves,
                    over,
                };
                self.went.insert(told.frame, going);
            }
            _ => self.note(told),
        }
    }

    /// Notes what `told` says of a frame of the move, until it is over.
    fn note(&mut self, told: FrameTold) {
        let going = self.went.get_mut(&told.frame);
        let Some(going) = going.filter(|going| !going.over) else {
            return;
        };
        match told.does {
            Does::Goes(_) | Does::Leaves => going.leaves = true,
            Does::Moves(_) => {}
            Does::Shows => (going.shown, going.leaves) = (true, false),
            Does::Stops => going.over = true,
        }
    }

    /// Whether some frame went.
    pub(crate) fn any(&self) -> bool {
        !self.went.is_empty()
    }

    /// Whether the one of the id `frame` did.
    pub(crate) fn went(&self, frame: &str) -> bool {
        self.went.contains_key(frame)
    }

    /// Leaves out the ones `ours` says are not the tab's.
    pub(crate) fn retain(&mut self, ours: impl Fn(&str) -> bool) {
        self.went.retain(|frame, _| ours(frame));
    }

    /// Waits, until `deadline`, for each frame that went to load its page:
    /// for the browser to tell that it stopped, or, while it shows the page,
    /// for `loads`, which asks that frame. The note for the reply when one
    /// had not; a failure when none got a page: nothing moved.
    pub(crate) async fn settled<F: Future<Output = ()>>(
        &mut self,
        deadline: Instant,
        loads: impl Fn(String) -> F,
    ) -> Result<Option<String>, BackendError> {
        while let Some((frame, going)) = self.went.iter().find(|(_, going)| !going.over) {
            let (frame, answers) = (frame.clone(), going.shown && !going.leaves);
            let asked = async {
                match answers {
                    true => loads(frame.clone()).await,
                    false => std::future::pending().await,
                }
            };
            let told = tokio::select! {
                biased;
                told = self.events.next() => told,
                () = asked => Some(FrameTold { frame, does: Does::Stops }),
                () = sleep_until(deadline) => None,
            };
            match told {
                Some(told) => self.note(told),
                None => return Ok(Some(FRAME_NOT_LOADED_NOTE.to_string())),
            }
        }
        let moved = self.went.values().any(|going| going.shown);
        match self.went.values().next() {
            Some(going) if !moved => Err(BackendError::Navigation {
                reason: NO_PAGE.to_string(),
                url: going.url.clone(),
            }),
            _ => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
    use tokio_stream::wrappers::UnboundedReceiverStream;

    /// The frames that go, and what tells of them.
    fn told() -> (
        UnboundedSender<FrameTold>,
        FrameMoves<UnboundedReceiverStream<FrameTold>>,
    ) {
        let (tell, told) = unbounded_channel();
        let frames = FrameMoves::told_by(UnboundedReceiverStream::new(told));
        (tell, frames)
    }

    /// The event of `frame` that `does` something.
    fn told_of(frame: &str, does: Does) -> FrameTold {
        let frame = frame.to_string();
        FrameTold { frame, does }
    }

    fn goes(frame: &str) -> FrameTold {
        told_of(frame, Does::Goes(format!("http://a/{frame}")))
    }

    /// Tells what `frame` does, each at its ms from now.
    async fn tells(tell: &UnboundedSender<FrameTold>, frame: &str, does: Vec<(u64, Does)>) {
        let start = Instant::now();
        for (at, does) in does {
            sleep_until(start + Duration::from_millis(at)).await;
            tell.send(told_of(frame, does)).unwrap();
        }
    }

    /// A browser that tells all, or a frame that never says it has loaded.
    async fn never(_: String) {
        std::future::pending().await
    }

    /// #427: the frames a move takes are those told by the reply to its
    /// command, all of them, also one that is there by then; and the move is
    /// over once each is, whatever other frames do.
    #[tokio::test(start_paused = true)]
    async fn a_move_is_over_once_the_frames_it_took_are() {
        // Given a move told to take two frames as it is answered, one of
        // which is there already
        let (tell, mut frames) = told();
        let command = async {
            let there = [Does::Shows, Does::Stops].map(|does| told_of("F1", does));
            let noise = vec![told_of("F9", Does::Stops); 500];
            let told = [vec![goes("F1")], there.to_vec(), noise, vec![goes("F2")]];
            for told in told.concat() {
                tell.send(told).unwrap();
            }
            7
        };
        // When the command runs, Then both went, and no other
        assert_eq!(frames.during(command).await, 7);
        assert!(frames.any() && frames.went("F1") && frames.went("F2"));
        assert!(!frames.went("F9"));
        // And the move is over with the second, not with one that goes since
        let start = Instant::now();
        tell.send(goes("F3")).unwrap();
        let later = tells(&tell, "F2", vec![(20, Does::Shows), (900, Does::Stops)]);
        let deadline = start + Duration::from_secs(30);
        let (settled, ()) = tokio::join!(frames.settled(deadline, never), later);
        assert_eq!(settled.unwrap(), None);
        assert_eq!(start.elapsed(), Duration::from_millis(900));
    }

    /// #427: a frame whose server never answers is waited for until the
    /// deadline, and the reply says that it is the frame that had not
    /// loaded. None is waited for when no frame of the tab went.
    #[tokio::test(start_paused = true)]
    async fn a_frame_that_does_not_load_is_noted_at_the_deadline() {
        let (tell, mut frames) = told();
        let start = Instant::now();
        let deadline = start + Duration::from_secs(30);
        // Given no frame that goes, but another tab's
        let command = async { tell.send(goes("other")).unwrap() };
        frames.during(command).await;
        frames.retain(|frame| frame != "other");
        // Then there is nothing to wait for
        assert!(!frames.any());
        assert_eq!(frames.settled(deadline, never).await.unwrap(), None);
        assert_eq!(start.elapsed(), Duration::ZERO);
        // When one goes that never loads, Then the wait ends at the deadline
        frames
            .during(async { tell.send(goes("F1")).unwrap() })
            .await;
        let note = frames.settled(deadline, never).await.unwrap();
        assert_eq!(note.as_deref(), Some(FRAME_NOT_LOADED_NOTE));
        assert_eq!(start.elapsed(), Duration::from_secs(30));
    }

    /// #427: a frame moved within the page it shows is over as it stops: it
    /// shows no other.
    #[tokio::test(start_paused = true)]
    async fn a_frame_moved_within_its_page_shows_it() {
        // Given a move that takes a frame to a fragment of its page
        let (tell, mut frames) = told();
        let fragment = Does::Moves("http://a/F1#there".into());
        tell.send(told_of("F1", fragment)).unwrap();
        frames.during(async {}).await;
        assert!(frames.went("F1"));
        // When it stops, Then the move is over, and did not fail
        let start = Instant::now();
        let deadline = start + Duration::from_secs(30);
        let later = tells(&tell, "F1", vec![(5, Does::Stops)]);
        let (settled, ()) = tokio::join!(frames.settled(deadline, never), later);
        assert_eq!(settled.unwrap(), None);
        assert_eq!(start.elapsed(), Duration::from_millis(5));
    }

    /// #427: a move whose frame gets no page (a 204, a download) moved
    /// nothing, and fails naming its URL; one that took another frame too,
    /// which got its own, moved.
    #[tokio::test(start_paused = true)]
    async fn a_move_whose_frames_get_no_page_fails() {
        for moved in [false, true] {
            let (tell, mut frames) = told();
            tell.send(goes("F1")).unwrap();
            if moved {
                tell.send(goes("F2")).unwrap();
            }
            frames.during(async {}).await;
            // Given a frame that stops with no page shown, and maybe another
            // that gets one
            tell.send(told_of("F1", Does::Stops)).unwrap();
            tells(&tell, "F2", vec![(0, Does::Shows), (0, Does::Stops)]).await;
            // When it is waited for, Then the move failed unless one moved
            let soon = Instant::now() + Duration::from_secs(1);
            let error = frames.settled(soon, never).await.err();
            let expected = format!("Navigation failed: {NO_PAGE} (http://a/F1)");
            let expected = (!moved).then_some(expected);
            assert_eq!(error.map(|error| error.to_string()), expected);
        }
    }

    /// #427 (Firefox): nothing tells that a page which called
    /// `window.stop()` loads no more: the frame is asked, while it shows the
    /// page of the move, not the one it left before it, nor one it leaves for
    /// another as it loads, which says that it is complete.
    #[tokio::test(start_paused = true)]
    async fn a_frame_is_asked_while_it_shows_its_page() {
        let on = || Does::Goes("http://a/other".into());
        for (does, ends) in [
            (vec![(100, Does::Shows)], 150),
            (
                vec![(100, Does::Shows), (120, on()), (700, Does::Shows)],
                750,
            ),
            // Its page has loaded: where it goes then is not of the move.
            (
                vec![(100, Does::Shows), (120, Does::Stops), (130, on())],
                120,
            ),
        ] {
            // Given a frame that does so, whose page says 50 ms after it is
            // shown that it has loaded
            let (tell, mut frames) = told();
            frames
                .during(async { tell.send(goes("F1")).unwrap() })
                .await;
            let start = Instant::now();
            let says = async |frame: String| {
                assert_eq!(frame, "F1");
                tokio::time::sleep(Duration::from_millis(50)).await;
            };
            let settling = async {
                let deadline = start + Duration::from_secs(30);
                (frames.settled(deadline, says).await, start.elapsed())
            };
            // When it is waited for, Then the wait ends with the page it is on
            let ((settled, waited), ()) = tokio::join!(settling, tells(&tell, "F1", does));
            assert_eq!(settled.unwrap(), None);
            assert_eq!(waited, Duration::from_millis(ends));
        }
    }
}
