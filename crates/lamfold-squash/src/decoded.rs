//! Reading and decoding stored blocks, each through its cache.
//!
//! Nothing here allocates from a length the image states until the length has
//! been checked against what the format allows: 8 KiB for a metadata block, the
//! volume's block size for a data or fragment block.
//!
//! Metadata block header: <https://dr-emann.github.io/squashfs/>, "Metadata
//! Blocks"; libsqsh (BSD-2-Clause) `data/metablock_data.c`.

use alloc::vec::Vec;

use lamfold::{decode_into_with_dict_limit, BlockSource, Codec, FoldError, Result};

use crate::block_cache::{Block, BlockCache};
use crate::policy::ReadPolicy;
use crate::superblock::{max_dictionary, Superblock};

/// Most bytes a metadata block holds once decoded.
pub(crate) const META_MAX: usize = 8192;
/// A data or fragment block's size word: One flag, and the stored length in
/// every other bit ("Datablocks and Fragments" in the community description;
/// libsqsh `common/include/sqsh_common_private.h`).
pub(crate) const SIZE_UNCOMPRESSED: u32 = 1 << 24;
pub(crate) const SIZE_MASK: u32 = !SIZE_UNCOMPRESSED;

/// A position in a metadata table: A block, an offset inside its decoded bytes,
/// and where the table ends in the image.
const OUTSIDE: &str = "squashfs: metadata read past the end of its table";

#[derive(Clone, Copy, Debug)]
pub(crate) struct MetaCursor {
    pub(crate) block: u64,
    pub(crate) offset: usize,
    pub(crate) end: u64,
}

/// Which cache a data block belongs to.
#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Data,
    Fragment,
}

pub(crate) struct DecodedBlocks<S> {
    pub(crate) src: S,
    codec: Codec,
    pub(crate) block_size: u32,
    /// Nothing of the file system is stored past this.
    end: u64,
    metadata: BlockCache,
    data: BlockCache,
    fragments: BlockCache,
    /// Holds the stored bytes while they're decoded.
    stored: Vec<u8>,
}

fn buffer(len: usize) -> Result<Vec<u8>> {
    let mut v = Vec::new();
    v.try_reserve_exact(len)
        .map_err(|_| FoldError::Io("squashfs: out of memory"))?;
    v.resize(len, 0);
    Ok(v)
}

impl<S: BlockSource> DecodedBlocks<S> {
    pub(crate) fn new(src: S, sb: &Superblock, policy: &ReadPolicy) -> Self {
        Self {
            src,
            codec: sb.codec,
            block_size: sb.block_size,
            end: sb.bytes_used,
            metadata: BlockCache::new(policy.metadata_cache_bytes),
            data: BlockCache::new(policy.data_cache_bytes),
            fragments: BlockCache::new(policy.fragment_cache_bytes),
            stored: Vec::new(),
        }
    }

    pub(crate) fn set_caps(&mut self, policy: &ReadPolicy) {
        self.metadata.set_cap(policy.metadata_cache_bytes);
        self.data.set_cap(policy.data_cache_bytes);
        self.fragments.set_cap(policy.fragment_cache_bytes);
    }

    /// Fill `self.stored` with `len` bytes at `at`.
    fn fetch(&mut self, at: u64, len: usize) -> Result<()> {
        self.stored.clear();
        self.stored
            .try_reserve(len)
            .map_err(|_| FoldError::Io("squashfs: out of memory"))?;
        self.stored.resize(len, 0);
        self.src.read_at(at, &mut self.stored)
    }

    fn decode(&self, capacity: usize) -> Result<Vec<u8>> {
        let mut out = buffer(capacity)?;
        let dictionary = max_dictionary(self.block_size) as usize;
        let n = decode_into_with_dict_limit(self.codec, &self.stored, &mut out, dictionary)?;
        out.truncate(n);
        Ok(out)
    }

    fn metadata_block(&mut self, at: u64, end: u64) -> Result<&Block> {
        if !self.metadata.contains((at, 0)) {
            let (body, next, stored) = self.metadata_header(at, end)?;
            let len = (next - body) as usize;
            self.fetch(body, len)?;
            let data = if stored {
                let mut copy = buffer(len)?;
                copy.copy_from_slice(&self.stored);
                copy
            } else {
                self.decode(META_MAX)?
            };
            if data.is_empty() {
                return Err(FoldError::Corrupt("squashfs: empty metadata block"));
            }
            self.metadata.insert((at, 0), Block { data, next });
        }
        // The same block is reached through tables with different ends, so a
        // cached one is held to this read's end as a stored one would be.
        let block = self
            .metadata
            .get((at, 0))
            .ok_or(FoldError::Corrupt("squashfs: metadata block not cached"))?;
        if block.next > end {
            return Err(FoldError::Corrupt(OUTSIDE));
        }
        Ok(block)
    }

    /// Where the metadata block after the one at `at` starts, from its header
    /// alone.
    pub(crate) fn following_block(&mut self, at: u64, end: u64) -> Result<u64> {
        if let Some(block) = self.metadata.get((at, 0)) {
            let next = block.next;
            return if next <= end {
                Ok(next)
            } else {
                Err(FoldError::Corrupt(OUTSIDE))
            };
        }
        let (_, next, _) = self.metadata_header(at, end)?;
        Ok(next)
    }

    /// The body offset, end and stored flag of the metadata block at `at`.
    fn metadata_header(&mut self, at: u64, end: u64) -> Result<(u64, u64, bool)> {
        let body = at
            .checked_add(2)
            .filter(|&body| body <= end)
            .ok_or(FoldError::Corrupt(OUTSIDE))?;
        let mut head = [0u8; 2];
        self.src.read_at(at, &mut head)?;
        let head = u16::from_le_bytes(head);
        let len = usize::from(head & 0x7FFF);
        if len == 0 || len > META_MAX {
            return Err(FoldError::Corrupt("squashfs: bad metadata block length"));
        }
        let next = body
            .checked_add(len as u64)
            .filter(|&next| next <= end)
            .ok_or(FoldError::Corrupt(OUTSIDE))?;
        Ok((body, next, head & 0x8000 != 0))
    }

    /// Fill `out` from the table at `cursor`, running on into following blocks,
    /// and leave the cursor after the last byte taken.
    pub(crate) fn read_metadata(
        &mut self,
        cursor: &mut MetaCursor,
        mut out: &mut [u8],
    ) -> Result<()> {
        while !out.is_empty() {
            let block = self.metadata_block(cursor.block, cursor.end)?;
            let rest = block
                .data
                .get(cursor.offset..)
                .ok_or(FoldError::Corrupt("squashfs: offset past a metadata block"))?;
            let take = rest.len().min(out.len());
            if take == 0 {
                cursor.block = block.next;
                cursor.offset = 0;
                continue;
            }
            let (now, later) = out.split_at_mut(take);
            now.copy_from_slice(rest.get(..take).unwrap_or_default());
            out = later;
            cursor.offset += take;
        }
        Ok(())
    }

    /// The decoded bytes of the data or fragment block stored at `at`, whose size
    /// word is `raw_size`.
    pub(crate) fn data_block(&mut self, kind: Kind, at: u64, raw_size: u32) -> Result<&[u8]> {
        let key = (at, raw_size);
        let cache = match kind {
            Kind::Data => &self.data,
            Kind::Fragment => &self.fragments,
        };
        if !cache.contains(key) {
            let len = raw_size & SIZE_MASK;
            if len > self.block_size {
                return Err(FoldError::Corrupt(
                    "squashfs: stored block larger than the block size",
                ));
            }
            if at
                .checked_add(u64::from(len))
                .is_none_or(|after| after > self.end)
            {
                return Err(FoldError::Corrupt(
                    "squashfs: block stored past the end of the file system",
                ));
            }
            self.fetch(at, len as usize)?;
            let data = if raw_size & SIZE_UNCOMPRESSED != 0 {
                core::mem::take(&mut self.stored)
            } else {
                self.decode(self.block_size as usize)?
            };
            let cache = match kind {
                Kind::Data => &mut self.data,
                Kind::Fragment => &mut self.fragments,
            };
            cache.insert(key, Block { data, next: 0 });
        }
        let cache = match kind {
            Kind::Data => &mut self.data,
            Kind::Fragment => &mut self.fragments,
        };
        cache
            .get(key)
            .map(|b| b.data.as_slice())
            .ok_or(FoldError::Corrupt("squashfs: data block not cached"))
    }
}
