//! Walking a directory listing one entry at a time.

use alloc::vec::Vec;

use lamfold::{BlockSource, FileKind, FoldError, Result};

use crate::decoded::{DecodedBlocks, MetaCursor};
use crate::fields::{le_u16, le_u32};

/// One entry; its name is in the buffer handed to [`Listing::next`].
pub(crate) struct Entry {
    /// `(inode block << 16) | offset`.
    pub(crate) inode_ref: u64,
    pub(crate) kind: FileKind,
}

pub(crate) struct Listing {
    cursor: MetaCursor,
    /// Bytes of the listing not yet taken.
    left: u64,
    /// Entries the current header still covers.
    run: u64,
    /// The inode metadata block those entries point into.
    start: u64,
}

fn kind_of(entry_type: u16) -> FileKind {
    match entry_type {
        1 | 8 => FileKind::Directory,
        2 | 9 => FileKind::Regular,
        3 | 10 => FileKind::Symlink,
        _ => FileKind::Other,
    }
}

impl Listing {
    /// A listing whose inode states `size`, which includes a 3-byte bias.
    pub(crate) fn new(cursor: MetaCursor, size: u32) -> Self {
        Self {
            cursor,
            left: u64::from(size.saturating_sub(3)),
            run: 0,
            start: 0,
        }
    }

    /// The next entry, leaving its name in `name`.
    pub(crate) fn next<S: BlockSource>(
        &mut self,
        blocks: &mut DecodedBlocks<S>,
        name: &mut Vec<u8>,
    ) -> Result<Option<Entry>> {
        while self.run == 0 {
            if self.left < 12 {
                return Ok(None);
            }
            let mut head = [0u8; 12];
            blocks.read_metadata(&mut self.cursor, &mut head)?;
            self.left -= 12;
            self.run = u64::from(le_u32(&head, 0)?) + 1;
            self.start = u64::from(le_u32(&head, 4)?);
        }
        if self.left < 8 {
            return Ok(None);
        }
        let mut fixed = [0u8; 8];
        blocks.read_metadata(&mut self.cursor, &mut fixed)?;
        self.left -= 8;
        self.run -= 1;
        let len = usize::from(le_u16(&fixed, 6)?) + 1;
        self.left = self
            .left
            .checked_sub(len as u64)
            .ok_or(FoldError::Corrupt("squashfs: dir entry name OOB"))?;
        name.clear();
        name.try_reserve(len)
            .map_err(|_| FoldError::Io("squashfs: out of memory"))?;
        name.resize(len, 0);
        blocks.read_metadata(&mut self.cursor, name)?;
        Ok(Some(Entry {
            inode_ref: (self.start << 16) | u64::from(le_u16(&fixed, 0)?),
            kind: kind_of(le_u16(&fixed, 4)?),
        }))
    }
}
