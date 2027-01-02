//! A map with a size cap, so state fed by the browser cannot grow forever,
//! and what a reply says of a full log.

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;

/// A `HashMap` that keeps at most `CAP` entries, evicting the oldest
/// insertion first. Reads go through `Deref`; writes only through the
/// bounded methods, so the cap cannot be bypassed.
#[derive(Debug, Clone)]
pub struct BoundedMap<K, V, const CAP: usize> {
    map: HashMap<K, V>,
    order: VecDeque<K>,
}

impl<K, V, const CAP: usize> Default for BoundedMap<K, V, CAP> {
    fn default() -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
        }
    }
}

impl<K: Eq + Hash + Clone, V, const CAP: usize> BoundedMap<K, V, CAP> {
    /// Inserts or replaces `key`; returns the key evicted to respect the cap.
    pub fn insert(&mut self, key: K, value: V) -> Option<K> {
        if self.map.insert(key.clone(), value).is_none() {
            self.order.push_back(key);
        }
        if self.map.len() <= CAP {
            return None;
        }
        let oldest = self.order.pop_front()?;
        self.map.remove(&oldest);
        Some(oldest)
    }

    /// Mutable access to an existing entry.
    pub fn get_mut<Q>(&mut self, key: &Q) -> Option<&mut V>
    where
        K: std::borrow::Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        self.map.get_mut(key)
    }

    /// Mutable access to every value (keys and the cap stay as they are).
    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut V> {
        self.map.values_mut()
    }

    /// Removes `key`.
    pub fn remove(&mut self, key: &K) -> Option<V> {
        self.order.retain(|k| k != key);
        self.map.remove(key)
    }

    /// Keeps only the entries `keep` accepts.
    pub fn retain(&mut self, mut keep: impl FnMut(&K, &V) -> bool) {
        self.map.retain(|key, value| keep(key, value));
        let map = &self.map;
        self.order.retain(|key| map.contains_key(key));
    }

    /// Removes every entry.
    pub fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
    }

    /// The keys in insertion order, oldest first.
    pub fn keys_oldest_first(&self) -> impl DoubleEndedIterator<Item = &K> + Clone {
        self.order.iter()
    }
}

impl<K, V, const CAP: usize> IntoIterator for BoundedMap<K, V, CAP> {
    type Item = (K, V);
    type IntoIter = std::collections::hash_map::IntoIter<K, V>;
    fn into_iter(self) -> Self::IntoIter {
        self.map.into_iter()
    }
}

impl<K: serde::Serialize, V: serde::Serialize, const CAP: usize> serde::Serialize
    for BoundedMap<K, V, CAP>
{
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.map.serialize(serializer)
    }
}

impl<K, V, const CAP: usize> std::ops::Deref for BoundedMap<K, V, CAP> {
    type Target = HashMap<K, V>;
    fn deref(&self) -> &Self::Target {
        &self.map
    }
}

/// What a reply says of a log that left out `count` older `what`, as it keeps
/// only `kept`; nothing when it left none out. Unsaid, the list read as all
/// there was (#468).
pub fn left_out(count: u64, what: &str, kept: &str) -> Option<String> {
    (count > 0).then(|| format!("{count} older {what} were left out: the log keeps {kept}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #468: a full log says how many entries it left out, and how many it
    /// keeps; one that left none out says nothing.
    #[test]
    fn a_full_log_says_what_it_left_out() {
        assert_eq!(left_out(0, "message(s)", "the newest 1000"), None);
        assert_eq!(
            left_out(2, "message(s)", "the newest 1000").as_deref(),
            Some("2 older message(s) were left out: the log keeps the newest 1000")
        );
    }

    #[test]
    fn oldest_entry_is_evicted_and_replacing_keeps_the_slot() {
        let mut map = BoundedMap::<_, _, 2>::default();
        assert_eq!(map.insert("a", 1), None);
        assert_eq!(map.insert("b", 2), None);
        assert_eq!(map.insert("a", 3), None, "replacing does not grow the map");
        assert_eq!(map.insert("c", 4), Some("a"));
        assert_eq!(map.len(), 2);
        assert!(map.contains_key("b") && map.contains_key("c"));
        assert_eq!(map.remove(&"b"), Some(2));
        assert_eq!(map.insert("d", 5), None);
    }
}
