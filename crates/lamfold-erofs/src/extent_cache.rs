//! What a volume keeps between reads: Decoded pclusters, and the last few blocks
//! of compression index. Neither may change what a read returns, so a pcluster
//! is found by everything that went into decoding it, never by the range it
//! covers. The index is asked about every offset, because a corrupt one can
//! claim a range for a pcluster and say otherwise for an offset inside it.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use crate::zmap::Extent;

/// Decoded pclusters keyed by `(nid, logical start)` and served only to a
/// request for the very same [`Extent`]. The total of the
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
    extent: Extent,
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

    /// The bytes `extent` of `nid` decodes to, if they are cached. Marks them
    /// most recently used.
    pub(crate) fn get(&mut self, nid: u64, extent: &Extent) -> Option<&[u8]> {
        let key = (nid, extent.la);
        let entry = self.entries.get_mut(&key)?;
        if entry.extent != *extent {
            return None;
        }
        self.tick += 1;
        self.order.remove(&entry.tick);
        entry.tick = self.tick;
        self.order.insert(self.tick, key);
        Some(&entry.data)
    }

    pub(crate) fn insert(&mut self, nid: u64, extent: Extent, data: Vec<u8>) {
        let key = (nid, extent.la);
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
                extent,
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

/// Blocks the index window keeps: A lookup touches the entry, its head and
/// the next head, which lie in at most this many.
const INDEX_BLOCKS: usize = 4;

/// The last few blocks of index read, most recent first, so that asking the
/// index about every offset doesn't read the source every time. Keyed by
/// whether the block is in the metabox and its offset there.
#[derive(Default)]
pub(crate) struct IndexWindow {
    blocks: Vec<(bool, u64, Vec<u8>)>,
}

impl IndexWindow {
    pub(crate) fn clear(&mut self) {
        self.blocks.clear();
    }

    pub(crate) fn get(&mut self, in_box: bool, start: u64) -> Option<&[u8]> {
        let at = self
            .blocks
            .iter()
            .position(|b| b.0 == in_box && b.1 == start)?;
        self.blocks.get_mut(..=at)?.rotate_right(1);
        self.blocks.first().map(|b| b.2.as_slice())
    }

    pub(crate) fn insert(&mut self, in_box: bool, start: u64, data: Vec<u8>) {
        self.blocks.truncate(INDEX_BLOCKS - 1);
        self.blocks.insert(0, (in_box, start, data));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zmap::Origin;

    fn extent(la: u64) -> Extent {
        Extent {
            la,
            llen: 40,
            pa: 4096,
            plen: 4096,
            ty: 0,
            algo: 0,
            partial_ref: false,
            origin: Origin::Blocks,
            interlaced: false,
        }
    }

    fn holds(c: &mut ExtentCache, la: u64) -> bool {
        c.get(1, &extent(la)).is_some()
    }

    #[test]
    fn evicts_oldest_and_keeps_the_newest_over_the_cap() {
        let mut c = ExtentCache::new(100);
        c.insert(1, extent(0), alloc::vec![0; 60]);
        c.insert(1, extent(60), alloc::vec![0; 60]);
        assert!(!holds(&mut c, 0), "oldest evicted");
        assert!(holds(&mut c, 60));
        c.insert(1, extent(120), alloc::vec![0; 500]);
        assert_eq!(c.bytes(), 500, "an oversized newest entry stays alone");
        assert!(holds(&mut c, 120));
        c.set_cap(0);
        assert_eq!(c.bytes(), 500);
    }

    #[test]
    fn recency_decides_the_victim() {
        let mut c = ExtentCache::new(100);
        c.insert(1, extent(0), alloc::vec![0; 40]);
        c.insert(1, extent(40), alloc::vec![0; 40]);
        assert!(holds(&mut c, 0));
        c.insert(1, extent(80), alloc::vec![0; 40]);
        assert!(!holds(&mut c, 40));
        assert!(holds(&mut c, 0));
        assert!(c.get(2, &extent(0)).is_none());
    }

    #[test]
    fn only_the_same_extent_is_served() {
        let mut c = ExtentCache::new(100);
        c.insert(1, extent(0), alloc::vec![0; 40]);
        for other in [
            Extent {
                llen: 41,
                ..extent(0)
            },
            Extent {
                pa: 8192,
                ..extent(0)
            },
            Extent {
                plen: 8192,
                ..extent(0)
            },
            Extent {
                algo: 1,
                ..extent(0)
            },
            Extent {
                partial_ref: true,
                ..extent(0)
            },
            Extent {
                interlaced: true,
                ..extent(0)
            },
        ] {
            assert!(c.get(1, &other).is_none(), "{other:?}");
        }
    }
}
