//! Waits for the page on the server's clock, on every browser.
//!
//! A tool may have to wait for something of the page: what its focus
//! handlers queued, two drawn frames, a resize, its animations, the position
//! it reads. A snippet waits for it with the page's own timers, frames and
//! events (`util::js::UNTIL`), and some pages run none of its callbacks: on
//! Chrome one whose scripts are off, on both browsers one with a clock of its
//! own in place of its timers (a test's fake one). The call then failed after
//! its 10 s command timeout, with nothing done (#418). So the server keeps
//! the time too, and tells the page as it passes.

use crate::handler::cdp_domains::cdp_target::CdpTarget;
use crate::util::js::TICK;
use rust_mcp_sdk::schema::CallToolError;
use serde_json::{Value, json};
use std::future::Future;
use std::time::Duration;
use tokio::time::Instant;

/// How often the page is told that time passes ([`TICK`]), as
/// `util::js::UNTIL` counts it.
const TICK_TIME: Duration = Duration::from_millis(100);

/// How often [`holds_before`] asks the page again.
pub(crate) const POLL: Duration = Duration::from_millis(20);

/// What `snippet` gives, a run of one that waits for the page
/// (`util::js::UNTIL`), while `run` evaluates a [`TICK`] there every
/// [`TICK_TIME`]: the next one only once the last is answered, so that a
/// page a script keeps busy is not told of time it had no part in.
pub(crate) async fn ticking<T, F: Future<Output = ()>>(
    snippet: impl Future<Output = T>,
    run: impl Fn(&'static str) -> F,
) -> T {
    let mut snippet = std::pin::pin!(snippet);
    loop {
        let tick = async {
            tokio::time::sleep(TICK_TIME).await;
            run(TICK).await;
        };
        tokio::select! {
            biased;
            settled = snippet.as_mut() => return settled,
            () = tick => {}
        }
    }
}

/// The value of `snippet`, one that waits for the page ([`ticking`]), in the
/// page of the Chrome `target`.
pub(crate) async fn value(target: &CdpTarget, snippet: &str) -> Result<Value, CallToolError> {
    let params = json!({"expression": snippet, "awaitPromise": true, "returnByValue": true});
    let waiting = crate::handler::send_or(target, "Runtime.evaluate", params, "CDP Error");
    let reply = ticking(waiting, |tick| run(target, tick)).await?;
    crate::handler::snippet_outcome(reply.result.unwrap_or_default())
}

/// Evaluates `expression` in the page of the Chrome `target`, whatever it
/// gives ([`ticking`]).
pub(crate) async fn run(target: &CdpTarget, expression: &str) {
    let _ = crate::handler::snippet_value(target, expression).await;
}

/// Whether `read`, asked again every [`POLL`], gives `true` before
/// `deadline`; it does not once it gives nothing (the page did not answer).
pub(crate) async fn holds_before<F: Future<Output = Option<Value>>>(
    deadline: Instant,
    read: impl Fn() -> F,
) -> bool {
    let holding = async {
        while let Some(value) = read().await {
            if value == json!(true) {
                return true;
            }
            tokio::time::sleep(POLL).await;
        }
        false
    };
    let held = tokio::time::timeout_at(deadline, holding).await;
    held.unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// #418: while a snippet waits for the page, the page is told as time
    /// passes: not when the wait settles at once, and of no time a script
    /// kept it busy. A page that never settles the wait ends it by the
    /// ticks, and one that answers no tick (a dialog blocks it) holds
    /// nothing back.
    #[tokio::test(start_paused = true)]
    async fn a_page_is_told_as_time_passes_while_a_snippet_waits() {
        const NEVER: u64 = 1_000_000;
        // (when the page settles the wait, the ticks that end it, until when
        // it answers none, then the ticks sent and when the snippet ends)
        let cases = [
            (30, 2, 0, 0, 30),
            (250, 6, 0, 2, 250),
            (NEVER, 3, 0, 3, 300),
            (NEVER, 2, 5_000, 2, 5_100),
            (150, 6, NEVER, 1, 150),
        ];
        for (settles, ticks, busy, sent, ends) in cases {
            // Given such a page, and a snippet that waits for it
            let start = Instant::now();
            let at = |ms| tokio::time::sleep_until(start + Duration::from_millis(ms));
            let (told, over) = (AtomicUsize::new(0), tokio::sync::Notify::new());
            let snippet = async {
                tokio::select! { () = at(settles) => {}, () = over.notified() => {} }
                "done"
            };
            // When it runs with the server's ticks
            let run = async |tick| {
                assert_eq!(tick, TICK);
                let count = told.fetch_add(1, Ordering::SeqCst) + 1;
                at(busy).await;
                (count == ticks).then(|| over.notify_one());
            };
            // Then it ends by the page's clock or by theirs
            assert_eq!(ticking(snippet, run).await, "done");
            assert_eq!(told.load(Ordering::SeqCst), sent, "{settles} {busy}");
            assert_eq!(start.elapsed(), Duration::from_millis(ends));
        }
    }

    /// What the page tells is asked for until it holds, the deadline passes,
    /// or the page does not answer.
    #[tokio::test(start_paused = true)]
    async fn what_a_page_tells_is_asked_again_until_it_holds() {
        let cases = [
            (vec![Some(false), Some(false), Some(true)], true, 40),
            (vec![Some(false), None, Some(true)], false, 20),
            (vec![Some(false); 100], false, 1_000),
        ];
        for (answers, held, ms) in cases {
            // Given what the page answers each time
            let (start, asked) = (Instant::now(), std::sync::Mutex::new(answers.into_iter()));
            let read = async || asked.lock().unwrap().next().flatten().map(Value::Bool);
            // When it is waited for, Then it is told as soon as it is known
            let deadline = start + Duration::from_secs(1);
            assert_eq!(holds_before(deadline, read).await, held);
            assert_eq!(start.elapsed(), Duration::from_millis(ms));
        }
    }
}
