//! A byte-bounded cache of decoded pclusters, least recently used out first.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

/// Decoded pclusters keyed by `(nid, logical start)`. The total of the
/// cached lengths stays at or under the cap, except that the entry inserted last
/// is never evicted: A read in progress must be able to finish with the pcluster
/// it just decoded, whatever the cap.
pub(crate) struct ExtentCache {
    cap: usize,
    used: usize,
    tick: u64,
    entries: BTreeMap<(u64, u64), Entry>,
    /// Recency order: tick to key. The first element is the oldest.
    order: BTreeMap<u64, (u64, u64)>,
}

struct Entry {
    data: Vec<u8>,
    tick: u64,
}

impl ExtentCache {
    pub(crate) fn new(cap: usize) -> Self {
        Self {
            cap,
            used: 0,
            tick: 0,
            entries: BTreeMap::new(),
            order: BTreeMap::new(),
        }
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.used = 0;
    }

    pub(crate) fn set_cap(&mut self, cap: usize) {
        self.cap = cap;
        self.evict();
    }

    /// The cached pcluster of `nid` that holds logical offset `off`, as its
    /// start and bytes. Marks it most recently used.
    pub(crate) fn covering(&mut self, nid: u64, off: u64) -> Option<(u64, &[u8])> {
        let (&key, entry) = self.entries.range_mut(..=(nid, off)).next_back()?;
        if key.0 != nid || off - key.1 >= entry.data.len() as u64 {
            return None;
        }
        self.tick += 1;
        self.order.remove(&entry.tick);
        entry.tick = self.tick;
        self.order.insert(self.tick, key);
        Some((key.1, &entry.data))
    }

    pub(crate) fn insert(&mut self, nid: u64, la: u64, data: Vec<u8>) {
        let key = (nid, la);
        if let Some(old) = self.entries.remove(&key) {
            self.used -= old.data.len();
            self.order.remove(&old.tick);
        }
        self.tick += 1;
        self.used += data.len();
        self.order.insert(self.tick, key);
        self.entries.insert(
            key,
            Entry {
                data,
                tick: self.tick,
            },
        );
        self.evict();
    }

    fn evict(&mut self) {
        while self.used > self.cap && self.entries.len() > 1 {
            let Some((_, key)) = self.order.pop_first() else {
                return;
            };
            if let Some(old) = self.entries.remove(&key) {
                self.used -= old.data.len();
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn bytes(&self) -> usize {
        self.used
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evicts_oldest_and_keeps_the_newest_over_the_cap() {
        let mut c = ExtentCache::new(100);
        c.insert(1, 0, alloc::vec![0; 60]);
        c.insert(1, 60, alloc::vec![0; 60]);
        assert!(c.covering(1, 0).is_none(), "oldest evicted");
        assert!(c.covering(1, 100).is_some());
        c.insert(1, 120, alloc::vec![0; 500]);
        assert_eq!(c.bytes(), 500, "an oversized newest entry stays alone");
        assert!(c.covering(1, 130).is_some());
        c.set_cap(0);
        assert_eq!(c.bytes(), 500);
    }

    #[test]
    fn recency_decides_the_victim() {
        let mut c = ExtentCache::new(100);
        c.insert(1, 0, alloc::vec![0; 40]);
        c.insert(1, 40, alloc::vec![0; 40]);
        assert!(c.covering(1, 0).is_some());
        c.insert(1, 80, alloc::vec![0; 40]);
        assert!(c.covering(1, 40).is_none());
        assert!(c.covering(1, 0).is_some());
        assert!(c.covering(2, 0).is_none());
    }
}
