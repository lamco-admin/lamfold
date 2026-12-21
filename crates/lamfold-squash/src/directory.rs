//! Walking a directory listing one entry at a time.

use alloc::vec::Vec;

use lamfold::{BlockSource, FoldError, Result};

use crate::decoded::{DecodedBlocks, MetaCursor};
use crate::fields::{le_u16, le_u32};
use crate::node::Class;

/// Most entries one header covers, and the longest name, in the format.
const MAX_RUN: u32 = 256;
const MAX_NAME: usize = 256;
const SHORT: &str = "squashfs: directory listing does not match its size";

/// One entry; its name is in the buffer handed to [`Listing::next`].
pub(crate) struct Entry {
    /// `(inode block << 16) | offset`.
    pub(crate) inode_ref: u64,
    pub(crate) class: Class,
    /// Where the entry starts in its listing, which is the same however the
    /// listing was entered.
    pub(crate) at: u64,
}

#[derive(Clone)]
pub(crate) struct Listing {
    cursor: MetaCursor,
    /// The listing's length.
    len: u64,
    /// Bytes of the listing not yet taken.
    left: u64,
    /// Entries the current header still covers.
    run: u64,
    /// The inode metadata block those entries point into.
    start: u64,
}

/// A name has to be one path component.
pub(crate) fn check_name(name: &[u8]) -> Result<()> {
    if name == b"." || name == b".." || name.iter().any(|&b| b == b'/' || b == 0) {
        return Err(FoldError::Corrupt("squashfs: bad name in directory"));
    }
    Ok(())
}

impl Listing {
    /// A listing whose inode states `size`, which includes a 3-byte bias.
    pub(crate) fn new(cursor: MetaCursor, size: u32) -> Self {
        let len = u64::from(size.saturating_sub(3));
        Self {
            cursor,
            len,
            left: len,
            run: 0,
            start: 0,
        }
    }

    pub(crate) fn len(&self) -> u64 {
        self.len
    }

    pub(crate) fn cursor(&self) -> MetaCursor {
        self.cursor
    }

    /// The same listing from the header `at` bytes into it, which is stored at
    /// `cursor`.
    pub(crate) fn from_header(&self, cursor: MetaCursor, at: u64) -> Self {
        Self {
            cursor,
            len: self.len,
            left: self.len.saturating_sub(at),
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
            if self.left == 0 {
                return Ok(None);
            }
            if self.left < 12 {
                return Err(FoldError::Corrupt(SHORT));
            }
            let mut head = [0u8; 12];
            blocks.read_metadata(&mut self.cursor, &mut head)?;
            self.left -= 12;
            let count = le_u32(&head, 0)?;
            if count >= MAX_RUN {
                return Err(FoldError::Corrupt(
                    "squashfs: directory header covers too many entries",
                ));
            }
            self.run = u64::from(count) + 1;
            self.start = u64::from(le_u32(&head, 4)?);
        }
        if self.left < 8 {
            return Err(FoldError::Corrupt(SHORT));
        }
        let at = self.len - self.left;
        let mut fixed = [0u8; 8];
        blocks.read_metadata(&mut self.cursor, &mut fixed)?;
        self.left -= 8;
        self.run -= 1;
        let len = usize::from(le_u16(&fixed, 6)?) + 1;
        if len > MAX_NAME {
            return Err(FoldError::Corrupt("squashfs: name too long"));
        }
        self.left = self
            .left
            .checked_sub(len as u64)
            .ok_or(FoldError::Corrupt(SHORT))?;
        name.clear();
        name.try_reserve(len)
            .map_err(|_| FoldError::Io("squashfs: out of memory"))?;
        name.resize(len, 0);
        blocks.read_metadata(&mut self.cursor, name)?;
        check_name(name)?;
        Ok(Some(Entry {
            inode_ref: (self.start << 16) | u64::from(le_u16(&fixed, 0)?),
            class: Class::of_type(le_u16(&fixed, 4)?)?,
            at,
        }))
    }
}
