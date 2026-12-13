//! The order input actions came in, which they run in (#324).
//!
//! Input actions share their instance's mouse and keyboard, so calls sent
//! at once run one after another (#254). The SDK runs each request in a
//! task of its own, and the tasks reach the instance's turn in whatever
//! order the scheduler runs them: ten clicks sent at once landed in a
//! different order on every run. Only the transport sees the requests in
//! the order they came, so it stamps each input action as it reads it
//! ([`Arrivals::stamp`]); the call takes its stamp back before anything
//! reads its arguments ([`Arrivals::claim`]) and waits until every action
//! stamped before it on the same instance has ended ([`Arrival::wait`]).

use rust_mcp_sdk::schema::{CallToolRequestParams, ClientJsonrpcRequest, ClientMessage};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// The argument the stamp travels in, from the transport to the call. No
/// tool has an argument of this name, and the call removes it first.
const STAMP_KEY: &str = "browser-control-mcp:arrival";

/// How long a stamped action may take to reach its call before the
/// actions after it stop waiting for it. The SDK hands every `tools/call`
/// it reads to the handler at once, so a stamp is claimed within
/// milliseconds; the bound only keeps an instance's input from waiting
/// for ever on a request that never reached the handler.
#[cfg(not(test))]
const UNCLAIMED_BOUND: Duration = Duration::from_secs(5);
#[cfg(test)]
const UNCLAIMED_BOUND: Duration = Duration::from_millis(200);

/// The input actions stamped and not yet ended, by instance, in the order
/// they came; and the waits for them to end.
#[derive(Default)]
pub(crate) struct Arrivals {
    state: Mutex<State>,
    changed: tokio::sync::Notify,
}

#[derive(Default)]
struct State {
    /// The next stamp.
    next: u64,
    /// By instance id, the actions stamped and not ended: when each was
    /// stamped, until its call claims it (`None` then).
    pending: HashMap<String, BTreeMap<u64, Option<Instant>>>,
}

impl State {
    /// Forgets the actions stamped longer than [`UNCLAIMED_BOUND`] ago
    /// whose call never claimed them. Whether any was.
    fn forget_unclaimed(&mut self) -> bool {
        let before: usize = self.pending.values().map(BTreeMap::len).sum();
        for actions in self.pending.values_mut() {
            actions.retain(|_, stamped| stamped.is_none_or(|at| at.elapsed() < UNCLAIMED_BOUND));
        }
        self.pending.retain(|_, actions| !actions.is_empty());
        before != self.pending.values().map(BTreeMap::len).sum::<usize>()
    }
}

/// The instance an input action addresses, as its arguments name it.
fn instance_of(arguments: Option<&Map<String, Value>>) -> String {
    let named = arguments
        .and_then(|a| a.get("instance_id"))
        .and_then(Value::as_str);
    named.unwrap_or("default").to_string()
}

impl Arrivals {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Stamps `message` if it calls an input action (not as a task, which
    /// this server refuses): the transport calls it for each message, in
    /// the order it reads them.
    pub(crate) fn stamp(&self, message: &mut ClientMessage) {
        let ClientMessage::Request(ClientJsonrpcRequest::CallToolRequest(request)) = message else {
            return;
        };
        let params = &mut request.params;
        let input = super::registry::INPUT_TOOLS.contains(&params.name.as_str());
        if !input || params.task.is_some() {
            return;
        }
        let instance = instance_of(params.arguments.as_ref());
        let mut state = self.state();
        state.forget_unclaimed();
        let stamp = state.next;
        state.next += 1;
        let actions = state.pending.entry(instance).or_default();
        actions.insert(stamp, Some(Instant::now()));
        params
            .arguments
            .get_or_insert_with(Map::new)
            .insert(STAMP_KEY.to_string(), stamp.into());
    }

    /// Takes the stamp out of `params`, where the transport put it: the
    /// call's place among the input actions of its instance, if it was
    /// stamped (a stamp the transport did not give is dropped).
    pub(crate) fn claim(self: &Arc<Self>, params: &mut CallToolRequestParams) -> Option<Arrival> {
        let stamp = params.arguments.as_mut()?.remove(STAMP_KEY)?.as_u64()?;
        let instance = instance_of(params.arguments.as_ref());
        let mut state = self.state();
        let claimed = state.pending.get_mut(&instance)?.get_mut(&stamp)?;
        claimed.take()?;
        Some(Arrival {
            arrivals: self.clone(),
            instance,
            stamp,
        })
    }

    /// Whether an action stamped before `stamp` on `instance` has not
    /// ended (one never claimed is forgotten after a while).
    fn earlier_pending(&self, instance: &str, stamp: u64) -> bool {
        let mut state = self.state();
        if state.forget_unclaimed() {
            self.changed.notify_waiters();
        }
        let actions = state.pending.get(instance);
        actions.is_some_and(|actions| actions.range(..stamp).next().is_some())
    }

    /// Forgets the action `stamp` of `instance`, which ended.
    fn end(&self, instance: &str, stamp: u64) {
        let mut state = self.state();
        if let Some(actions) = state.pending.get_mut(instance) {
            actions.remove(&stamp);
            if actions.is_empty() {
                state.pending.remove(instance);
            }
        }
        drop(state);
        self.changed.notify_waiters();
    }
}

/// An input action's place in the order its instance's actions came in:
/// it ends, letting the next one run, when dropped.
pub(crate) struct Arrival {
    arrivals: Arc<Arrivals>,
    instance: String,
    stamp: u64,
}

impl Arrival {
    /// Waits until every input action stamped before this one on its
    /// instance has ended.
    pub(crate) async fn wait(&self) {
        loop {
            let changed = self.arrivals.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if !self.arrivals.earlier_pending(&self.instance, self.stamp) {
                return;
            }
            // Woken by an end, or to forget an action never claimed.
            let _ = tokio::time::timeout(UNCLAIMED_BOUND, changed).await;
        }
    }
}

impl Drop for Arrival {
    fn drop(&mut self) {
        self.arrivals.end(&self.instance, self.stamp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A `tools/call` message of `tool` with `arguments`.
    fn call(tool: &str, arguments: Value) -> ClientMessage {
        serde_json::from_value(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": tool, "arguments": arguments}}))
        .unwrap()
    }

    /// The params of a `tools/call` message.
    fn params(message: ClientMessage) -> CallToolRequestParams {
        match message {
            ClientMessage::Request(ClientJsonrpcRequest::CallToolRequest(request)) => {
                request.params
            }
            other => panic!("not a tools/call: {other:?}"),
        }
    }

    /// Stamps the input actions `calls` in order, as the transport reads
    /// them, and claims them as their calls would.
    fn stamped(arrivals: &Arc<Arrivals>, calls: Vec<ClientMessage>) -> Vec<Option<Arrival>> {
        let mut all = Vec::new();
        for mut message in calls {
            arrivals.stamp(&mut message);
            all.push(params(message));
        }
        all.iter_mut().map(|p| arrivals.claim(p)).collect()
    }

    /// #324: input actions sent at once on an instance run in the order
    /// they came, whatever order their tasks start in; another instance's
    /// do not wait for them, and the stamp leaves no argument behind.
    #[tokio::test]
    async fn input_actions_run_in_the_order_they_came() {
        // Given three clicks on the default instance and one on "b", read in that order
        let arrivals = Arc::new(Arrivals::default());
        let clicks = (0..3).map(|i| call("click_element", json!({"selector": format!("#b{i}")})));
        let other = call(
            "click_element",
            json!({"selector": "#x", "instance_id": "b"}),
        );
        let mut turns = stamped(&arrivals, clicks.chain([other]).collect());
        let other = turns.pop().flatten().unwrap();
        let turns: Vec<Arrival> = turns.into_iter().map(Option::unwrap).collect();
        // When their tasks run last first, each noting when its turn came
        let order = Arc::new(Mutex::new(Vec::new()));
        let mut tasks = Vec::new();
        for (i, turn) in turns.into_iter().enumerate().rev() {
            let order = order.clone();
            tasks.push(tokio::spawn(async move {
                turn.wait().await;
                order.lock().unwrap().push(i);
                tokio::task::yield_now().await;
            }));
        }
        // Then the other instance's action has its turn at once
        tokio::time::timeout(Duration::from_millis(50), other.wait())
            .await
            .unwrap();
        // And the clicks ran in the order they came
        for task in tasks {
            task.await.unwrap();
        }
        assert_eq!(*order.lock().unwrap(), [0, 1, 2]);
        assert!(!arrivals.state().pending.contains_key("default"));
    }

    /// #324: what is not an input action, or is a task, is not stamped;
    /// the stamp is taken out of the arguments; a stamp the transport did
    /// not give is dropped without a turn.
    #[test]
    fn only_input_actions_are_stamped() {
        let arrivals = Arc::new(Arrivals::default());
        let mut read = call("evaluate_js", json!({"expression": "1"}));
        arrivals.stamp(&mut read);
        assert!(params(read).arguments.unwrap().get(STAMP_KEY).is_none());
        let mut task: ClientMessage = serde_json::from_value(json!({"jsonrpc": "2.0", "id": 2,
            "method": "tools/call", "params": {"name": "click_element", "arguments": {"selector": "#a"}, "task": {}}}))
        .unwrap();
        arrivals.stamp(&mut task);
        assert!(params(task).arguments.unwrap().get(STAMP_KEY).is_none());
        let mut click = params(call("click_element", json!({"selector": "#a"})));
        let claimed = arrivals.claim(&mut click);
        assert!(claimed.is_none());
        let mut forged = params(call("hover", json!({"selector": "#a", STAMP_KEY: 7})));
        assert!(arrivals.claim(&mut forged).is_none());
        assert_eq!(
            forged.arguments.unwrap(),
            *json!({"selector": "#a"}).as_object().unwrap()
        );
    }

    /// #324: an action whose call never claimed its stamp (a request that
    /// never reached the handler) holds the next ones only for a while; one
    /// that ended, failed or was dropped lets them run at once.
    #[tokio::test]
    async fn a_lost_action_does_not_hold_the_next_ones() {
        // Given two clicks stamped, the first never claimed
        let arrivals = Arc::new(Arrivals::default());
        let mut first = call("click_element", json!({"selector": "#a"}));
        let mut second = call("click_element", json!({"selector": "#b"}));
        arrivals.stamp(&mut first);
        arrivals.stamp(&mut second);
        let second = arrivals.claim(&mut params(second)).unwrap();
        // When the second waits, it runs once the bound passed
        let started = Instant::now();
        second.wait().await;
        assert!(
            started.elapsed() >= UNCLAIMED_BOUND,
            "{:?}",
            started.elapsed()
        );
        // And a claimed action that is dropped lets the next one run at once
        let mut third = call("press_key", json!({"key": "a"}));
        let mut fourth = call("press_key", json!({"key": "b"}));
        arrivals.stamp(&mut third);
        arrivals.stamp(&mut fourth);
        let third = arrivals.claim(&mut params(third)).unwrap();
        let fourth = arrivals.claim(&mut params(fourth)).unwrap();
        drop(second);
        drop(third);
        tokio::time::timeout(Duration::from_millis(50), fourth.wait())
            .await
            .unwrap();
    }
}
