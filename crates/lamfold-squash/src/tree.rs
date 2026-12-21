//! Holding the directories of a volume to a tree.
//!
//! Directories can't be hard linked, so each one is listed by one entry of one
//! parent. An image that lists one twice can describe a loop or an exponential
//! number of paths, and a caller that walks the volume would never finish.

use alloc::collections::BTreeMap;

use lamfold::{FoldError, Result};

#[derive(Default)]
pub(crate) struct DirectoryTree {
    /// Directory reference to the parent reference and entry index listing it.
    listed: BTreeMap<u64, (u64, usize)>,
}

impl DirectoryTree {
    /// Note that entry `index` of `parent` is the directory `child`.
    pub(crate) fn enter(
        &mut self,
        root: u64,
        parent: u64,
        index: usize,
        child: u64,
        limit: usize,
    ) -> Result<()> {
        if child == root || child == parent {
            return Err(FoldError::Corrupt("squashfs: directory loop"));
        }
        if let Some(&first) = self.listed.get(&child) {
            return if first == (parent, index) {
                Ok(())
            } else {
                Err(FoldError::Corrupt("squashfs: directory listed twice"))
            };
        }
        if self.listed.len() >= limit {
            return Err(FoldError::FileTooLarge {
                size: self.listed.len() as u64 + 1,
                max: limit as u64,
            });
        }
        self.listed.insert(child, (parent, index));
        Ok(())
    }
}
