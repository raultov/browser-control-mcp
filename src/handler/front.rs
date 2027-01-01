//! What the browser shows while an input action runs, put back after it.
//!
//! On Chrome a hidden page is shown to itself for the action
//! (`cdp_domains::input::background`), and the active tab stays the one in
//! front, whatever the action's page does. Chrome shows another tab when a
//! page opens one, and also when it uses a window that is open again, by its
//! name (a link's or a form's `target`, `window.open`), or focuses it. The
//! active tab is then hidden: its timers are slowed and its frames stopped.
//! The instance's tabs tell an opened one (`registry::tab_notes`), but
//! nothing tells a window shown again, so the page of the active tab is asked
//! whether it is still shown (#417). Firefox delivers input to a hidden page
//! as to a shown one, and Firefox 162 shows no other tab in those cases.

use crate::backend::BrowserKind;
use crate::handler::cdp_domains::cdp_target::CdpTarget;
use crate::handler::cdp_domains::input::background::{Shown, shown_if_hidden};
use crate::handler::cdp_domains::page::capture_screenshot::window_of;
use crate::handler::chrome_instance::tab_lifecycle::front_active;
use crate::handler::{BrowserSession, McpHandler, TargetArgs};
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

/// Whether a page is shown, and its URL.
const PAGE: &str = crate::util::js::of_document!(
    "{ state: native(document, 'visibilityState'), url: location.href }"
);

/// How long a page is given to say so: one a script keeps busy does not hold
/// up the action.
const ANSWER: Duration = Duration::from_millis(500);

/// What an input action changes of what is shown, for [`Self::restored`].
#[derive(Default)]
pub(crate) struct Showing {
    /// The page of the action, shown to itself for it.
    shown: Option<Shown>,
    front: Option<InFront>,
}

impl Showing {
    /// Shows the page of the tab `ids` address to itself, focused, when it is
    /// hidden or has not the focus (#298), noting whether the instance's
    /// active tab is in front. Nothing on Firefox.
    pub(crate) async fn before(
        handler: &McpHandler,
        browser: BrowserKind,
        ids: &TargetArgs,
    ) -> Self {
        if browser != BrowserKind::Chrome {
            return Self::default();
        }
        let Ok(session) = handler.session(ids.instance_id.clone()).await else {
            return Self::default();
        };
        let target = session.target(ids.tab_id.clone()).await.ok();
        let shown = match target {
            Some(target) => shown_if_hidden(&target).await,
            None => None,
        };
        let front = InFront::before(session, ids.tab_id.as_deref(), shown.as_ref()).await;
        Self { shown, front }
    }

    /// Hides the page from itself again, and brings the active tab back to
    /// the front when the action left another one there: what the reply says
    /// of that one.
    pub(crate) async fn restored(self) -> Option<String> {
        if let Some(shown) = self.shown {
            shown.hide();
        }
        self.front?.restored().await
    }
}

/// The active tab of a Chrome instance, in front as an input action began.
struct InFront {
    session: Arc<BrowserSession>,
    active: String,
    /// The other tabs there were: one opened since has a note of its own.
    others: Vec<String>,
}

impl InFront {
    /// The active tab of `session`, unless it is hidden already or no other
    /// tab could take its place. `tab` is the action's, whose page was
    /// `shown` to itself when it was not in front.
    async fn before(
        session: Arc<BrowserSession>,
        tab: Option<&str>,
        shown: Option<&Shown>,
    ) -> Option<Self> {
        let (active, mut others) = {
            let registry = crate::util::sync::read(&session.tabs);
            let others: Vec<String> = registry.tabs.keys().cloned().collect();
            (registry.active_tab_id.clone()?, others)
        };
        others.retain(|other| *other != active);
        let front = Self {
            session,
            active,
            others,
        };
        let hidden = match tab {
            _ if front.others.is_empty() => true,
            Some(tab) if tab != front.active => {
                front.page(&front.active).await?.1["state"] == "hidden"
            }
            _ => shown.is_some_and(Shown::was_hidden),
        };
        (!hidden).then_some(front)
    }

    /// Brings the active tab back to the front when another tab of its
    /// window is there (see [`Showing::restored`]).
    async fn restored(self) -> Option<String> {
        let (active, page) = self.page(&self.active).await?;
        // A call sent with the action may have made another tab the active one.
        let now = crate::util::sync::read(&self.session.tabs)
            .active_tab_id
            .clone();
        if page["state"] != "hidden" || now.as_ref() != Some(&self.active) {
            return None;
        }
        let (tab, url) = self.shown_beside(&active).await?;
        front_active(&self.session.tabs).await;
        Some(format!(
            "The action showed tab {tab} ({url}), already open: call switch_tab with its tab_id to act in it."
        ))
    }

    /// The tab shown in the window of `active`, with its URL.
    async fn shown_beside(&self, active: &CdpTarget) -> Option<(String, String)> {
        let window = window_of(active).await?["windowId"].take();
        for tab in &self.others {
            let Some((target, page)) = self.page(tab).await else {
                continue;
            };
            let its = window_of(&target).await.unwrap_or_default();
            if page["state"] == "visible" && its["windowId"] == window {
                return Some((tab.clone(), page["url"].as_str()?.to_string()));
            }
        }
        None
    }

    /// The page of `tab` and what it says of itself ([`PAGE`]), if it
    /// answers in time.
    async fn page(&self, tab: &str) -> Option<(CdpTarget, Value)> {
        let target = self.session.target(Some(tab.to_string())).await.ok()?;
        let page = crate::handler::snippet_value(&target, PAGE);
        let page = tokio::time::timeout(ANSWER, page).await.ok()?.ok()?;
        Some((target, page))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::cdp_domains::own_world::snippet_of;
    use crate::handler::chrome_instance::tab_lifecycle::tests::{activated, two_tabs};
    use serde_json::json;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    /// #417 (Chrome): an open tab the action's page showed (a link whose
    /// `target` names its window) gives way to the active one, and the reply
    /// names it. An active tab that was not in front stays so, and one whose
    /// window shows no other tab (another program covers it) is left alone.
    #[tokio::test]
    async fn an_open_tab_an_action_shows_gives_way_to_the_active_one() {
        let (hidden, visible) = ("hidden", "visible");
        // (the action's tab, its page as the action begins, what the pages
        // asked say in turn, the windows asked for, whether the active tab
        // is brought back)
        let cases = [
            (None, "focused", vec![hidden, visible], vec![7, 7], true),
            (None, "focused", vec![visible], vec![], false),
            (None, hidden, vec![], vec![], false),
            (
                Some("tab-1"),
                hidden,
                vec![visible, hidden, visible],
                vec![7, 7],
                true,
            ),
            (Some("tab-1"), hidden, vec![hidden], vec![], false),
            (None, "focused", vec![hidden, hidden], vec![7, 7], false),
            (None, "focused", vec![hidden, visible], vec![7, 8], false),
        ];
        for (tab, state, says, windows, back) in cases {
            // Given tab-1 and the active tab-2
            let (mock, handler, _browser) = two_tabs().await;
            let asked = says.len();
            let (says, windows) = (
                Mutex::new(VecDeque::from(says)),
                Mutex::new(VecDeque::from(windows)),
            );
            mock.respond_with("Runtime.evaluate", move |params| {
                let mut says = says.lock().unwrap();
                let value = match snippet_of(params) == PAGE {
                    true => json!({"state": says.pop_front(), "url": "http://a/help"}),
                    false => json!(state),
                };
                json!({"result": {"result": {"value": value}}})
            });
            mock.respond_with(
                "Browser.getWindowForTarget",
                move |_| json!({"result": {"windowId": windows.lock().unwrap().pop_front()}}),
            );
            // When an action ran, and its page showed what the pages say
            let ids = TargetArgs {
                tab_id: tab.map(str::to_string),
                ..Default::default()
            };
            let showing = Showing::before(&handler, BrowserKind::Chrome, &ids).await;
            let note = showing.restored().await;
            // Then the active tab is in front, and the other named, only
            // when the action put that one there
            let named = "The action showed tab tab-1 (http://a/help), already open: call switch_tab with its tab_id to act in it.";
            assert_eq!(note.as_deref(), back.then_some(named), "{tab:?} {state}");
            assert_eq!(activated(mock), vec!["T-page-2"; usize::from(back)]);
            let evaluated = mock.commands_named("Runtime.evaluate");
            let pages = evaluated.iter().filter(|c| snippet_of(&c.params) == PAGE);
            assert_eq!(pages.count(), asked, "{tab:?} {state}");
        }
    }
}
