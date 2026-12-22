//! Extended attributes: The table that places each list, and the lists.
//!
//! An inode holds an index. The id entry at that index says where a list starts
//! and how many attributes it has. A value is either in the list or, shared
//! between lists, somewhere else in the same metadata, which the list points to.
//!
//! Layout, prefix ids and flag: First written without a fetched source, then
//! verified against the community description
//! (<https://dr-emann.github.io/squashfs/>, "Xattr Table") and libsqsh
//! (BSD-2-Clause: `sqsh_data_private.h`, `xattr/xattr_iterator.c`,
//! `sqsh_data.h`). The order of the lists, the id blocks and the header is in
//! neither; it's what mksquashfs writes. The crate's NOTICE has the table.

use alloc::vec::Vec;

use lamfold::{BlockSource, FoldError, Result};

use crate::decoded::{DecodedBlocks, MetaCursor};
use crate::fields::{le_u16, le_u32, le_u64};
use crate::policy::ReadPolicy;
use crate::superblock::SUPERBLOCK_LEN;

/// The id table's header: Where the lists start, how many ids, four spare bytes.
const HEADER_LEN: u64 = 16;
const IDS_PER_BLOCK: u32 = 512;
/// Flag on an entry's type: Its value field holds a reference to the value.
const OUT_OF_LINE: u16 = 0x0100;
/// The longest name Linux has, prefix included, and the longest value.
const MAX_NAME: usize = 255;
const MAX_VALUE: u32 = 65_536;

/// One extended attribute of a node.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Xattr {
    /// The full name with its prefix, as the bytes the image holds.
    pub name: Vec<u8>,
    pub value: Vec<u8>,
}

fn zeroed(len: usize) -> Result<Vec<u8>> {
    let mut v = Vec::new();
    v.try_reserve_exact(len)
        .map_err(|_| FoldError::Io("squashfs: out of memory"))?;
    v.resize(len, 0);
    Ok(v)
}

fn too_large(size: usize, max: usize) -> FoldError {
    FoldError::FileTooLarge {
        size: size as u64,
        max: max as u64,
    }
}

#[derive(Clone, Copy)]
pub(crate) struct XattrTable {
    /// Where the lists and shared values start.
    lists: u64,
    /// Where they end, which is where the id entries start.
    lists_end: u64,
    /// The header. The id entries are stored before it and their pointers after.
    header: u64,
    ids: u32,
}

impl XattrTable {
    /// Read and check the header at `header`, in a file system that ends at
    /// `end`.
    pub(crate) fn read<S: BlockSource>(src: &mut S, header: u64, end: u64) -> Result<Self> {
        const BAD: FoldError = FoldError::Corrupt("squashfs: xattr table out of range");
        let pointers = header
            .checked_add(HEADER_LEN)
            .filter(|&at| at <= end)
            .ok_or(BAD)?;
        let mut head = [0u8; 16];
        src.read_at(header, &mut head)?;
        let lists = le_u64(&head, 0)?;
        let ids = le_u32(&head, 8)?;
        let pointers_end = pointers.checked_add(u64::from(ids.div_ceil(IDS_PER_BLOCK)) * 8);
        if ids == 0 || pointers_end.is_none_or(|after| after > end) {
            return Err(BAD);
        }
        let mut first = [0u8; 8];
        src.read_at(pointers, &mut first)?;
        let lists_end = u64::from_le_bytes(first);
        if !(SUPERBLOCK_LEN <= lists && lists < lists_end && lists_end < header) {
            return Err(BAD);
        }
        Ok(Self {
            lists,
            lists_end,
            header,
            ids,
        })
    }

    /// The position a reference into the lists stands for.
    fn at(&self, reference: u64) -> Result<MetaCursor> {
        let block = self
            .lists
            .checked_add(reference >> 16)
            .ok_or(FoldError::Corrupt("squashfs: xattr reference out of range"))?;
        Ok(MetaCursor {
            block,
            offset: (reference & 0xFFFF) as usize,
            end: self.lists_end,
        })
    }

    /// The attributes of xattr id `index`.
    pub(crate) fn list<S: BlockSource>(
        &self,
        blocks: &mut DecodedBlocks<S>,
        index: u32,
        policy: &ReadPolicy,
    ) -> Result<Vec<Xattr>> {
        if index >= self.ids {
            return Err(FoldError::Corrupt("squashfs: xattr index out of range"));
        }
        let mut pointer = [0u8; 8];
        let at = self.header + HEADER_LEN + u64::from(index / IDS_PER_BLOCK) * 8;
        blocks.src.read_at(at, &mut pointer)?;
        let mut cursor = MetaCursor {
            block: u64::from_le_bytes(pointer),
            offset: (index % IDS_PER_BLOCK) as usize * 16,
            end: self.header,
        };
        let mut id = [0u8; 16];
        blocks.read_metadata(&mut cursor, &mut id)?;
        let count = le_u32(&id, 8)? as usize;
        if count > policy.max_xattrs {
            return Err(too_large(count, policy.max_xattrs));
        }

        let mut cursor = self.at(le_u64(&id, 0)?)?;
        let mut used = 0usize;
        let mut out = Vec::new();
        for _ in 0..count {
            let mut head = [0u8; 4];
            blocks.read_metadata(&mut cursor, &mut head)?;
            let kind = le_u16(&head, 0)?;
            let prefix: &[u8] = match kind & !OUT_OF_LINE {
                0 => b"user.",
                1 => b"trusted.",
                2 => b"security.",
                _ => return Err(FoldError::Unsupported("squashfs: unknown xattr type")),
            };
            let rest = usize::from(le_u16(&head, 2)?);
            if rest == 0 || prefix.len() + rest > MAX_NAME {
                return Err(FoldError::Corrupt("squashfs: bad xattr name length"));
            }
            let mut name = zeroed(prefix.len() + rest)?;
            let (start, tail) = name.split_at_mut(prefix.len());
            start.copy_from_slice(prefix);
            blocks.read_metadata(&mut cursor, tail)?;
            if tail.contains(&0) {
                return Err(FoldError::Corrupt("squashfs: NUL in an xattr name"));
            }

            let mut word = [0u8; 4];
            blocks.read_metadata(&mut cursor, &mut word)?;
            let mut len = u32::from_le_bytes(word);
            // A shared value has no list of its own to lead on from, so one
            // step is all there ever is.
            let mut shared = None;
            if kind & OUT_OF_LINE != 0 {
                if len != 8 {
                    return Err(FoldError::Corrupt("squashfs: bad xattr value reference"));
                }
                let mut reference = [0u8; 8];
                blocks.read_metadata(&mut cursor, &mut reference)?;
                let mut from = self.at(u64::from_le_bytes(reference))?;
                blocks.read_metadata(&mut from, &mut word)?;
                len = u32::from_le_bytes(word);
                shared = Some(from);
            }
            if len > MAX_VALUE {
                return Err(too_large(len as usize, MAX_VALUE as usize));
            }
            used = used.saturating_add(name.len() + len as usize);
            if used > policy.max_xattr_bytes {
                return Err(too_large(used, policy.max_xattr_bytes));
            }
            let mut value = zeroed(len as usize)?;
            blocks.read_metadata(shared.as_mut().unwrap_or(&mut cursor), &mut value)?;
            out.try_reserve(1)
                .map_err(|_| FoldError::Io("squashfs: out of memory"))?;
            out.push(Xattr { name, value });
        }
        Ok(out)
    }
}
