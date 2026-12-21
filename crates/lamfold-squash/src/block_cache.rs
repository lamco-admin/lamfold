//! A byte-bounded cache of decoded blocks, least recently used out first.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

/// A decoded block, and for a metadata block the offset of the one after it.
pub(crate) struct Block {
    pub(crate) data: Vec<u8>,
    pub(crate) next: u64,
}

/// Charged per entry besides its bytes, so a cap also bounds the number of
/// entries when an image is made of tiny blocks.
const ENTRY_OVERHEAD: usize = 96;

struct Entry {
    block: Block,
    tick: u64,
}

/// Blocks keyed by where they are stored. The total charge stays at or under the
/// cap, except that the entry used last is never evicted.
pub(crate) struct BlockCache {
    cap: usize,
    used: usize,
    tick: u64,
    entries: BTreeMap<(u64, u32), Entry>,
    /// Recency order: Tick to key. The first element is the oldest.
    order: BTreeMap<u64, (u64, u32)>,
}

fn charge(block: &Block) -> usize {
    block.data.capacity().saturating_add(ENTRY_OVERHEAD)
}

impl BlockCache {
    pub(crate) fn new(cap: usize) -> Self {
        Self {
            cap,
            used: 0,
            tick: 0,
            entries: BTreeMap::new(),
            order: BTreeMap::new(),
        }
    }

    pub(crate) fn set_cap(&mut self, cap: usize) {
        self.cap = cap;
        self.evict();
    }

    pub(crate) fn contains(&self, key: (u64, u32)) -> bool {
        self.entries.contains_key(&key)
    }

    /// The block at `key`, marked most recently used.
    pub(crate) fn get(&mut self, key: (u64, u32)) -> Option<&Block> {
        let entry = self.entries.get_mut(&key)?;
        self.tick += 1;
        self.order.remove(&entry.tick);
        entry.tick = self.tick;
        self.order.insert(self.tick, key);
        Some(&entry.block)
    }

    pub(crate) fn insert(&mut self, key: (u64, u32), block: Block) {
        if let Some(old) = self.entries.remove(&key) {
            self.used -= charge(&old.block);
            self.order.remove(&old.tick);
        }
        self.tick += 1;
        self.used = self.used.saturating_add(charge(&block));
        self.order.insert(self.tick, key);
        self.entries.insert(
            key,
            Entry {
                block,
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
                self.used -= charge(&old.block);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(len: usize) -> Block {
        Block {
            data: alloc::vec![0; len],
            next: 0,
        }
    }

    #[test]
    fn evicts_the_least_recently_used_and_keeps_the_newest() {
        let mut c = BlockCache::new(2 * (1000 + ENTRY_OVERHEAD));
        c.insert((1, 0), block(1000));
        c.insert((2, 0), block(1000));
        assert!(c.get((1, 0)).is_some());
        c.insert((3, 0), block(1000));
        assert!(!c.contains((2, 0)));
        assert!(c.contains((1, 0)));
        c.insert((4, 0), block(9000));
        assert!(c.contains((4, 0)), "an oversized newest entry stays");
        assert!(!c.contains((1, 0)));
        c.set_cap(0);
        assert!(c.contains((4, 0)));
    }
}
