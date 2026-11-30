//! Stream preview cache (official `useStreamPreview.ts`): at most 24 previews, LRU-evicted, and
//! an entry older than 60 seconds counts as stale so the card fetches a fresh one.

use std::cell::RefCell;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::RenderImage;

/// `MAX_CACHE_ENTRIES` in `useStreamPreview.ts`.
pub(crate) const MAX_ENTRIES: usize = 24;
/// Freshness window of a cached preview.
pub(crate) const FRESH_FOR: Duration = Duration::from_secs(60);

/// Recency-ordered cache keyed by voice connection id (front = least recently used).
pub(crate) struct StreamPreviewCache<V> {
    entries: Vec<(String, Instant, V)>,
    cap: usize,
}

impl<V: Clone> StreamPreviewCache<V> {
    pub(crate) const fn new(cap: usize) -> Self {
        Self { entries: Vec::new(), cap }
    }

    /// The cached value when it is younger than [`FRESH_FOR`]; a hit becomes most recently
    /// used, a stale entry is dropped.
    pub(crate) fn get_fresh(&mut self, key: &str, now: Instant) -> Option<V> {
        let idx = self.entries.iter().position(|(k, _, _)| k == key)?;
        let entry = self.entries.remove(idx);
        if now.saturating_duration_since(entry.1) >= FRESH_FOR {
            return None;
        }
        let value = entry.2.clone();
        self.entries.push(entry);
        Some(value)
    }

    /// Stores `value` as the most recently used entry, dropping the least recently used ones
    /// beyond the capacity.
    pub(crate) fn insert(&mut self, key: String, now: Instant, value: V) {
        self.entries.retain(|(k, _, _)| *k != key);
        self.entries.push((key, now, value));
        while self.entries.len() > self.cap {
            self.entries.remove(0);
        }
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}

thread_local! {
    /// UI-thread cache of decoded preview images.
    static CACHE: RefCell<StreamPreviewCache<Arc<RenderImage>>> = const { RefCell::new(StreamPreviewCache::new(MAX_ENTRIES)) };
}

pub(crate) fn cached_preview(connection: &str) -> Option<Arc<RenderImage>> {
    CACHE.with(|cache| cache.borrow_mut().get_fresh(connection, Instant::now()))
}

pub(crate) fn store_preview(connection: &str, image: Arc<RenderImage>) {
    CACHE.with(|cache| cache.borrow_mut().insert(connection.to_owned(), Instant::now(), image));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evicts_least_recently_used_beyond_24() {
        let mut cache = StreamPreviewCache::new(MAX_ENTRIES);
        let t0 = Instant::now();
        for n in 0..24 {
            cache.insert(format!("c{n}"), t0, n);
        }
        // A hit on the oldest entry refreshes its recency, so the next insert evicts c1.
        assert_eq!(cache.get_fresh("c0", t0), Some(0));
        cache.insert("c24".to_owned(), t0, 24);
        assert_eq!(cache.len(), 24);
        assert_eq!(cache.get_fresh("c1", t0), None);
        assert_eq!(cache.get_fresh("c0", t0), Some(0));
        assert_eq!(cache.get_fresh("c24", t0), Some(24));
    }

    #[test]
    fn entries_go_stale_after_60_seconds() {
        let mut cache = StreamPreviewCache::new(MAX_ENTRIES);
        let t0 = Instant::now();
        cache.insert("a".to_owned(), t0, 1);
        assert_eq!(cache.get_fresh("a", t0 + Duration::from_secs(59)), Some(1));
        // The hit above does not extend the entry's age: freshness counts from insertion.
        assert_eq!(cache.get_fresh("a", t0 + Duration::from_secs(60)), None);
        assert_eq!(cache.len(), 0, "stale entries are dropped");
    }

    #[test]
    fn reinsert_replaces_the_entry_and_restarts_its_age() {
        let mut cache = StreamPreviewCache::new(2);
        let t0 = Instant::now();
        cache.insert("a".to_owned(), t0, 1);
        cache.insert("a".to_owned(), t0 + Duration::from_secs(50), 2);
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.get_fresh("a", t0 + Duration::from_secs(100)), Some(2));
    }
}
