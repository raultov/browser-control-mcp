//! The cookies, storage and cache a tab has for itself (`open_tab` with
//! `isolated`, #384). The browser keeps them in a context of its own
//! (Chrome's `Target.createBrowserContext`, Firefox's
//! `browser.createUserContext`), which the pages the tab opens share, and
//! which goes with the last of them. Here is what both browsers share: which
//! context a tab is in, and when one is left without tabs.

use std::collections::HashSet;

/// The contexts of a browser: its own one, of its profile, and those
/// `open_tab` created.
#[derive(Debug, Default)]
pub(crate) struct Contexts {
    /// The id of the browser's own context; `None` until it said it (an
    /// older Chrome never does).
    own: Option<String>,
    created: HashSet<String>,
}

impl Contexts {
    /// The browser says that its own context is `own`.
    pub(crate) fn learn_own(&mut self, own: Option<&str>) {
        self.own = own.map(str::to_string);
    }

    /// `open_tab` created `context`: before its tab is, so the browser's
    /// announcement of the tab finds it.
    pub(crate) fn add(&mut self, context: &str) {
        self.created.insert(context.to_string());
    }

    /// The context a tab the browser says is in `context` is isolated in:
    /// `None` for the browser's own. Also one the server did not create (an
    /// incognito window's, a Firefox container's): its cookies are not the
    /// other tabs' either.
    pub(crate) fn isolating(&self, context: Option<&str>) -> Option<String> {
        let context = context?;
        let isolated = match self.own.as_deref() {
            Some(own) => context != own,
            None => self.created.contains(context),
        };
        isolated.then(|| context.to_string())
    }

    /// The context a tab isolated in `closed` leaves without tabs as it
    /// closes: one `open_tab` created that no other tab is in (`others`, the
    /// contexts of the tabs left).
    pub(crate) fn left_empty<'a>(
        &self,
        closed: Option<&str>,
        others: impl IntoIterator<Item = Option<&'a str>>,
    ) -> Option<String> {
        let shared = others.into_iter().any(|other| other == closed);
        let created = self.created.get(closed.filter(|_| !shared)?)?;
        Some(created.clone())
    }

    /// `context` is about to be discarded: `false` when `open_tab` did not
    /// create it, or another call discards it already.
    pub(crate) fn forget(&mut self, context: &str) -> bool {
        self.created.remove(context)
    }

    /// Those `open_tab` created and not discarded yet.
    pub(crate) fn created(&self) -> Vec<String> {
        self.created.iter().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #384: a tab is isolated in any context but the browser's own; until
    /// the browser names that one, only in those open_tab created.
    #[test]
    fn a_tab_is_isolated_in_a_context_not_the_browsers() {
        let mut contexts = Contexts::default();
        contexts.add("C1");
        let isolated = |contexts: &Contexts, id| contexts.isolating(id).is_some();
        assert!(isolated(&contexts, Some("C1")));
        assert!(!isolated(&contexts, Some("incognito")));
        contexts.learn_own(Some("own"));
        assert!(isolated(&contexts, Some("incognito")));
        assert!(!isolated(&contexts, Some("own")));
        assert!(!isolated(&contexts, None));
    }

    /// #384: a context goes with its last tab, once, and only one open_tab
    /// created: never the browser's own nor another client's.
    #[test]
    fn a_context_goes_with_its_last_tab() {
        let mut contexts = Contexts::default();
        contexts.learn_own(Some("own"));
        contexts.add("C1");
        contexts.add("C2");
        assert_eq!(contexts.left_empty(Some("C1"), [None, Some("C1")]), None);
        assert_eq!(contexts.left_empty(None, []), None);
        assert_eq!(contexts.left_empty(Some("incognito"), []), None);
        let empty = contexts.left_empty(Some("C1"), [None, Some("C2")]);
        assert_eq!(empty.as_deref(), Some("C1"));
        assert!(contexts.forget("C1"));
        assert!(!contexts.forget("C1"));
        assert_eq!(contexts.left_empty(Some("C1"), []), None);
        assert_eq!(contexts.created(), ["C2"]);
    }
}
