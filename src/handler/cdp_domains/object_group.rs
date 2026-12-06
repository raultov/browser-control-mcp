//! Object groups of the remote objects one call holds. Chrome releases a
//! group whole (`Runtime.releaseObjectGroup`), so each call names its own:
//! with one name shared by every call, the release that ended a quick
//! `evaluate_js` freed the promise a longer one sent meanwhile was still
//! awaiting, which then failed with "Could not find object with given id"
//! (#275). The same held for `get_issues` and the snapshot's closed shadow
//! roots.

use std::sync::atomic::{AtomicU64, Ordering};

/// A group name no other call of this server uses: `prefix` and a number.
pub(crate) fn unique(prefix: &str) -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    format!("{prefix}-{}", NEXT.fetch_add(1, Ordering::Relaxed))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #275: two calls never share an object group, so the release of one
    /// leaves the other's objects alone.
    #[test]
    fn each_call_gets_a_group_of_its_own() {
        // When two calls name their groups
        let (first, second) = (
            unique("browser-control-evaluate"),
            unique("browser-control-evaluate"),
        );
        // Then the names differ, and both say whose they are
        assert_ne!(first, second);
        assert!(first.starts_with("browser-control-evaluate-"), "{first}");
        assert!(second.starts_with("browser-control-evaluate-"), "{second}");
    }
}
