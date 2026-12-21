//! SquashFS 4.0 reader, clean-roomed from the public on-disk format docs.
//!
//! Layout: A 96-byte superblock; inodes and directory listings packed into
//! compressed 8 KiB "metadata blocks" (a 2-byte header per block, top bit =
//! uncompressed); file data in `block_size` data blocks plus a shared fragment
//! for tails. All decompression goes through the shared substrate codec.
//!
//! A node id is the inode reference, so nothing is kept per node: Each call
//! reads the inode it needs from the metadata cache.

use alloc::string::String;
use alloc::vec::Vec;

use lamfold::{
    BlockSource, Codec, DirEntry, FileKind, FoldError, FoldFrontend, Metadata, NodeId, Result,
    SubstrateCtx,
};

use crate::block_map::{BlockMaps, Position};
use crate::decoded::{DecodedBlocks, Kind, MetaCursor, SIZE_MASK};
use crate::directory::Listing;
use crate::fields::{le_u16, le_u32, le_u64};
use crate::inode::{read_inode, Body, Inode, NO_FRAGMENT};
use crate::policy::ReadPolicy;

const MAGIC: u32 = 0x7371_7368; // "hsqs"
/// An inode reference is a 32-bit block offset and a 16-bit offset in it.
const REF_BITS: u32 = 48;

struct Tables {
    inodes: u64,
    directories: u64,
    fragments: u64,
}

/// A mounted SquashFS volume.
pub struct SquashFs<S: BlockSource> {
    blocks: DecodedBlocks<S>,
    tables: Tables,
    root: u64,
    policy: ReadPolicy,
    maps: BlockMaps,
    /// The last fragment table pointer read, as (table index, value).
    fragment_pointer: Option<(u64, u64)>,
}

/// Table starts and block pointers are u64s from the image, so adding a small
/// delta to one can wrap.
fn offset_in_image(base: u64, delta: u64) -> Result<u64> {
    base.checked_add(delta)
        .ok_or(FoldError::Corrupt("squashfs: offset out of range"))
}

fn copy_name(name: &[u8]) -> Result<String> {
    let Ok(valid) = core::str::from_utf8(name) else {
        return Ok(String::from_utf8_lossy(name).into_owned());
    };
    let mut out = String::new();
    out.try_reserve_exact(valid.len())
        .map_err(|_| FoldError::Io("squashfs: out of memory"))?;
    out.push_str(valid);
    Ok(out)
}

/// Whether the stored name is the one looked for, as [`copy_name`] shows it.
fn name_is(stored: &[u8], wanted: &str) -> bool {
    match core::str::from_utf8(stored) {
        Ok(s) => s == wanted,
        Err(_) => String::from_utf8_lossy(stored) == wanted,
    }
}

impl<S: BlockSource> SquashFs<S> {
    /// [`FoldFrontend::open`] with limits of the caller's choosing.
    pub fn open_with_policy(mut src: S, policy: ReadPolicy) -> Result<Self> {
        let mut sb = [0u8; 96];
        if src.len() < 96 {
            return Err(FoldError::Corrupt(
                "squashfs: source shorter than superblock",
            ));
        }
        src.read_at(0, &mut sb)?;
        if le_u32(&sb, 0)? != MAGIC {
            return Err(FoldError::Corrupt("squashfs: bad magic"));
        }
        let codec = match le_u16(&sb, 20)? {
            1 => Codec::Zlib,
            3 => Codec::Lzo,
            4 => Codec::Xz,
            5 => Codec::Lz4,
            6 => Codec::Zstd,
            2 => return Err(FoldError::Unsupported("squashfs: legacy lzma1 compression")),
            _ => return Err(FoldError::Unsupported("squashfs: unknown compression id")),
        };
        let block_size = le_u32(&sb, 12)?;
        if block_size == 0 || block_size > (1 << 20) {
            return Err(FoldError::Corrupt("squashfs: implausible block size"));
        }
        let root = le_u64(&sb, 32)?;
        if root >> REF_BITS != 0 {
            return Err(FoldError::Corrupt("squashfs: inode reference out of range"));
        }
        let tables = Tables {
            inodes: le_u64(&sb, 64)?,
            directories: le_u64(&sb, 72)?,
            fragments: le_u64(&sb, 80)?,
        };
        let mut me = SquashFs {
            blocks: DecodedBlocks::new(src, codec, block_size, &policy),
            tables,
            root,
            policy,
            maps: BlockMaps::default(),
            fragment_pointer: None,
        };
        me.inode(root)?;
        Ok(me)
    }

    /// The limits this volume is read under.
    #[must_use]
    pub fn read_policy(&self) -> &ReadPolicy {
        &self.policy
    }

    /// Replace the limits. Blocks over the new cache caps are dropped.
    pub fn set_read_policy(&mut self, policy: ReadPolicy) {
        self.blocks.set_caps(&policy);
        self.maps.clear();
        self.policy = policy;
    }

    fn inode(&mut self, node: NodeId) -> Result<Inode> {
        if node >> REF_BITS != 0 {
            return Err(FoldError::NotFound);
        }
        let block = offset_in_image(self.tables.inodes, node >> 16)?;
        let cursor = MetaCursor {
            block,
            offset: (node & 0xFFFF) as usize,
            end: self.tables.directories.min(self.blocks.src.len()),
        };
        read_inode(&mut self.blocks, cursor)
    }

    /// The listing of the directory at `dir`.
    fn listing(&mut self, dir: NodeId) -> Result<Listing> {
        let Body::Directory {
            block,
            offset,
            size,
        } = self.inode(dir)?.body
        else {
            return Err(FoldError::NotDirectory);
        };
        // The directory table runs up to the first fragment metadata block, or
        // to the end of the source when the image has no fragments.
        let len = self.blocks.src.len();
        let end = if self.tables.fragments >= self.tables.directories {
            self.tables.fragments.min(len)
        } else {
            len
        };
        let cursor = MetaCursor {
            block: offset_in_image(self.tables.directories, u64::from(block))?,
            offset: usize::from(offset),
            end,
        };
        Ok(Listing::new(cursor, size))
    }

    fn count_entry(&self, seen: &mut usize) -> Result<()> {
        if *seen >= self.policy.max_dir_entries {
            return Err(FoldError::FileTooLarge {
                size: *seen as u64 + 1,
                max: self.policy.max_dir_entries as u64,
            });
        }
        *seen += 1;
        Ok(())
    }

    /// The stored offset and size word of fragment `index`.
    fn fragment(&mut self, index: u32) -> Result<(u64, u32)> {
        // The fragment table is an array of u64 pointers to metadata blocks of
        // 16-byte fragment entries (512 per 8 KiB block).
        let group = u64::from(index / 512);
        let entries = match self.fragment_pointer {
            Some((g, p)) if g == group => p,
            _ => {
                let mut ptr = [0u8; 8];
                self.blocks
                    .src
                    .read_at(offset_in_image(self.tables.fragments, group * 8)?, &mut ptr)?;
                let p = u64::from_le_bytes(ptr);
                self.fragment_pointer = Some((group, p));
                p
            }
        };
        let mut cursor = MetaCursor {
            block: entries,
            offset: (index % 512) as usize * 16,
            end: self.tables.fragments.min(self.blocks.src.len()),
        };
        let mut entry = [0u8; 16];
        self.blocks.read_metadata(&mut cursor, &mut entry)?;
        Ok((le_u64(&entry, 0)?, le_u32(&entry, 8)?))
    }
}

impl<S: BlockSource> FoldFrontend<S> for SquashFs<S> {
    const TAG: &'static str = "squashfs";

    fn probe(src: &mut S) -> Result<bool> {
        if src.len() < 4 {
            return Ok(false);
        }
        let mut m = [0u8; 4];
        src.read_at(0, &mut m)?;
        Ok(u32::from_le_bytes(m) == MAGIC)
    }

    fn open(src: S, _cx: &mut SubstrateCtx<'_>) -> Result<Self> {
        Self::open_with_policy(src, ReadPolicy::default())
    }

    fn root(&self) -> NodeId {
        self.root
    }

    fn lookup(
        &mut self,
        dir: NodeId,
        name: &str,
        _cx: &mut SubstrateCtx<'_>,
    ) -> Result<Option<NodeId>> {
        let mut listing = self.listing(dir)?;
        let mut stored = Vec::new();
        let mut seen = 0;
        while let Some(entry) = listing.next(&mut self.blocks, &mut stored)? {
            self.count_entry(&mut seen)?;
            if name_is(&stored, name) {
                return Ok(Some(entry.inode_ref));
            }
        }
        Ok(None)
    }

    fn read_dir(&mut self, dir: NodeId, _cx: &mut SubstrateCtx<'_>) -> Result<Vec<DirEntry>> {
        let mut listing = self.listing(dir)?;
        let mut stored = Vec::new();
        let mut seen = 0;
        let mut out = Vec::new();
        while let Some(entry) = listing.next(&mut self.blocks, &mut stored)? {
            self.count_entry(&mut seen)?;
            out.try_reserve(1)
                .map_err(|_| FoldError::Io("squashfs: out of memory"))?;
            out.push(DirEntry {
                name: copy_name(&stored)?,
                node: entry.inode_ref,
                kind: entry.kind,
            });
        }
        Ok(out)
    }

    fn metadata(&mut self, node: NodeId, _cx: &mut SubstrateCtx<'_>) -> Result<Metadata> {
        let inode = self.inode(node)?;
        Ok(Metadata {
            kind: inode.kind,
            size: inode.size,
            mode: 0,
        })
    }

    fn read_at(
        &mut self,
        node: NodeId,
        off: u64,
        buf: &mut [u8],
        _cx: &mut SubstrateCtx<'_>,
    ) -> Result<usize> {
        let inode = self.inode(node)?;
        let Body::File {
            blocks_start,
            block_list,
            frag_idx,
            frag_off,
        } = inode.body
        else {
            return Err(if inode.kind == FileKind::Directory {
                FoldError::IsDirectory
            } else {
                FoldError::Unsupported("squashfs: read of a non-regular inode")
            });
        };
        if off >= inode.size || buf.is_empty() {
            return Ok(0);
        }
        let bs = u64::from(self.blocks.block_size);
        let block_count = if frag_idx == NO_FRAGMENT {
            inode.size.div_ceil(bs)
        } else {
            inode.size / bs
        };
        if block_count > self.policy.max_file_blocks {
            return Err(FoldError::FileTooLarge {
                size: inode.size,
                max: self.policy.max_file_blocks.saturating_mul(bs),
            });
        }
        let end = inode.size.min(off.saturating_add(buf.len() as u64));
        let total =
            usize::try_from(end - off).map_err(|_| FoldError::Corrupt("squashfs: read window"))?;
        let mut out = buf
            .get_mut(..total)
            .ok_or(FoldError::Corrupt("squashfs: read window"))?;
        let mut pos = off;
        let mut position = None;
        // Only the blocks the window touches are read and decoded.
        while pos < end {
            let index = pos / bs;
            let within = (pos % bs) as usize;
            let block_len = bs.min(inode.size - index * bs) as usize;
            let want = (block_len - within).min(out.len());
            let (dst, rest) = out.split_at_mut(want);
            if index < block_count {
                let mut at = match position {
                    Some(p) => p,
                    None => self.maps.position(
                        &mut self.blocks,
                        node,
                        Position::new(block_list, blocks_start),
                        index,
                    )?,
                };
                let (stored_at, raw) = at.step(&mut self.blocks)?;
                position = Some(at);
                if raw & SIZE_MASK == 0 {
                    // A sparse block: All zeros, stored as nothing.
                    dst.fill(0);
                } else {
                    let block = self.blocks.data_block(Kind::Data, stored_at, raw)?;
                    let src = block.get(within..within + want).ok_or(FoldError::Corrupt(
                        "squashfs: data block shorter than its file",
                    ))?;
                    dst.copy_from_slice(src);
                }
            } else if frag_idx != NO_FRAGMENT && index == block_count {
                // The tail lives in a shared fragment block.
                let (stored_at, raw) = self.fragment(frag_idx)?;
                let block = self.blocks.data_block(Kind::Fragment, stored_at, raw)?;
                let src = (frag_off as usize)
                    .checked_add(within)
                    .and_then(|start| block.get(start..start.checked_add(want)?))
                    .ok_or(FoldError::Corrupt("squashfs: fragment tail OOB"))?;
                dst.copy_from_slice(src);
            } else {
                return Err(FoldError::Corrupt("squashfs: file longer than its blocks"));
            }
            out = rest;
            pos += want as u64;
        }
        Ok(total)
    }

    fn read_link(&mut self, node: NodeId, _cx: &mut SubstrateCtx<'_>) -> Result<Option<Vec<u8>>> {
        let Body::Symlink { mut target, len } = self.inode(node)?.body else {
            return Ok(None);
        };
        let mut out = Vec::new();
        out.try_reserve_exact(len as usize)
            .map_err(|_| FoldError::Io("squashfs: out of memory"))?;
        out.resize(len as usize, 0);
        self.blocks.read_metadata(&mut target, &mut out)?;
        Ok(Some(out))
    }
}
