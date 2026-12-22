//! SquashFS 4.0 reader, clean-roomed from the public on-disk format docs.
//!
//! Layout: A 96-byte superblock; inodes and directory listings packed into
//! compressed 8 KiB "metadata blocks" (a 2-byte header per block, top bit =
//! uncompressed); file data in `block_size` data blocks plus a shared fragment
//! for tails. All decompression goes through the shared substrate codec.
//!
//! A node id holds the inode reference, so nothing is kept per node: Each call
//! reads the inode it needs from the metadata cache.

use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;

use lamfold::{
    BlockSource, DirEntry, FoldError, FoldFrontend, Metadata, NodeId, Result, SubstrateCtx,
};

use crate::attributes::Attributes;
use crate::block_map::{BlockMaps, Position};
use crate::decoded::{DecodedBlocks, Kind, MetaCursor, SIZE_MASK};
use crate::dir_index::{self, Start};
use crate::directory::{Entry, Listing};
use crate::export;
use crate::fields::{le_u32, le_u64};
use crate::inode::{read_inode, Body, Inode, XattrIndex, NO_FRAGMENT, NO_XATTR};
use crate::node::Class;
use crate::policy::ReadPolicy;
use crate::superblock::{
    check_xz_options, Superblock, MAGIC, NO_TABLE, SUPERBLOCK_LEN, XZ_OPTIONS_LEN,
};
use crate::xattr::{Xattr, XattrTable};

struct Tables {
    inodes: u64,
    directories: u64,
    fragments: u64,
    fragment_count: u32,
    ids: u16,
    id_table: u64,
    xattrs: u64,
    export: u64,
    inode_count: u32,
    /// `bytes_used`: Nothing of the file system is stored past it.
    end: u64,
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
    /// The same for the id table.
    id_pointer: Option<(u64, u64)>,
    /// The xattr table's header, once one has been asked for.
    xattr_table: Option<XattrTable>,
}

/// Table starts and block pointers are u64s from the image, so adding a small
/// delta to one can wrap.
fn offset_in_image(base: u64, delta: u64) -> Result<u64> {
    base.checked_add(delta)
        .ok_or(FoldError::Corrupt("squashfs: offset out of range"))
}

/// How far a search of a listing has to go.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Order {
    /// To the end.
    Any,
    /// Until a name sorts after the one wanted. The listing has an index, which
    /// means it's sorted.
    Sorted,
}

/// What one walk for a name found.
enum Search {
    Found(Entry),
    Absent,
    /// The listing or its index isn't what [`Order::Sorted`] assumes.
    Misled,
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
        if src.len() < SUPERBLOCK_LEN {
            return Err(FoldError::Corrupt(
                "squashfs: source shorter than superblock",
            ));
        }
        src.read_at(0, &mut sb)?;
        let sb = Superblock::parse(&sb, src.len())?;
        if sb.has_xz_options {
            let mut options = [0u8; XZ_OPTIONS_LEN];
            src.read_at(SUPERBLOCK_LEN, &mut options)?;
            check_xz_options(&options, sb.block_size)?;
        }
        let mut me = SquashFs {
            blocks: DecodedBlocks::new(src, &sb, &policy),
            root: sb.root,
            tables: Tables {
                inodes: sb.inodes,
                directories: sb.directories,
                fragments: sb.fragments,
                fragment_count: sb.fragment_count,
                ids: sb.ids,
                id_table: sb.id_table,
                xattrs: sb.xattr_table,
                export: sb.export_table,
                inode_count: sb.inode_count,
                end: sb.bytes_used,
            },
            policy,
            maps: BlockMaps::default(),
            fragment_pointer: None,
            id_pointer: None,
            xattr_table: None,
        };
        if me.inode_at(me.root)?.class != Class::Directory {
            return Err(FoldError::Corrupt("squashfs: the root is not a directory"));
        }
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

    /// The owner, permissions and modification time `node`'s inode records.
    /// [`FoldFrontend::metadata`] carries the mode only.
    pub fn attributes(&mut self, node: NodeId) -> Result<Attributes> {
        let head = self.inode(node)?.head;
        Ok(Attributes {
            mode: head.mode,
            uid: self.id(head.uid)?,
            gid: self.id(head.gid)?,
            mtime: head.mtime,
            inode_number: head.number,
        })
    }

    /// The node with inode number `number`, through the export table that lets
    /// a volume be served over NFS.
    ///
    /// A number that's 0 or past the volume's inode count is `NotFound`. An
    /// image made without the table (`mksquashfs -no-exports`) is
    /// `Unsupported`. An entry that leads to an inode with another number is
    /// `Corrupt`.
    pub fn node_by_inode_number(&mut self, number: u32) -> Result<NodeId> {
        if self.tables.export == NO_TABLE {
            return Err(FoldError::Unsupported(
                "squashfs: the image has no export table",
            ));
        }
        if number == 0 || number > self.tables.inode_count {
            return Err(FoldError::NotFound);
        }
        let inode_ref = export::inode_ref(
            &mut self.blocks,
            self.tables.export,
            self.tables.end,
            number,
        )?;
        if inode_ref >> 16 >= self.tables.directories - self.tables.inodes {
            return Err(FoldError::Corrupt("squashfs: inode reference out of range"));
        }
        let inode = self.inode_at(inode_ref)?;
        if inode.head.number != number {
            return Err(FoldError::Corrupt(
                "squashfs: export table entry leads to another inode",
            ));
        }
        Ok(inode.class.node(inode_ref))
    }

    /// `node`'s extended attributes, in the order the image stores them. Each
    /// name carries its prefix, `user.`, `trusted.` or `security.`.
    ///
    /// A value longer than 65,536 bytes, more attributes than
    /// [`ReadPolicy::max_xattrs`] or more bytes than
    /// [`ReadPolicy::max_xattr_bytes`] is `FileTooLarge`.
    pub fn xattrs(&mut self, node: NodeId) -> Result<Vec<Xattr>> {
        let index = match self.inode(node)?.xattr {
            XattrIndex::Stated(index) => index,
            XattrIndex::AfterTarget(mut cursor, len) => {
                let mut target = Vec::new();
                target
                    .try_reserve_exact(len as usize)
                    .map_err(|_| FoldError::Io("squashfs: out of memory"))?;
                target.resize(len as usize, 0);
                self.blocks.read_metadata(&mut cursor, &mut target)?;
                let mut index = [0u8; 4];
                self.blocks.read_metadata(&mut cursor, &mut index)?;
                u32::from_le_bytes(index)
            }
        };
        if index == NO_XATTR {
            return Ok(Vec::new());
        }
        let table = match self.xattr_table {
            Some(table) => table,
            None => {
                if self.tables.xattrs == NO_TABLE {
                    return Err(FoldError::Corrupt(
                        "squashfs: xattr index in an image with no xattr table",
                    ));
                }
                let table =
                    XattrTable::read(&mut self.blocks.src, self.tables.xattrs, self.tables.end)?;
                self.xattr_table = Some(table);
                table
            }
        };
        table.list(&mut self.blocks, index, &self.policy)
    }

    /// Entry `index` of the id table, which the caller has checked against its
    /// length.
    fn id(&mut self, index: u16) -> Result<u32> {
        // An array of u64 pointers to metadata blocks of 2048 u32 ids each
        // ("UID/GID Table" in the community description; libsqsh
        // `table/id_table.c`). The blocks are written before the pointers, as
        // backhand's writer also has it.
        let group = u64::from(index / 2048);
        let entries = match self.id_pointer {
            Some((g, p)) if g == group => p,
            _ => {
                let mut ptr = [0u8; 8];
                self.blocks
                    .src
                    .read_at(offset_in_image(self.tables.id_table, group * 8)?, &mut ptr)?;
                let p = u64::from_le_bytes(ptr);
                self.id_pointer = Some((group, p));
                p
            }
        };
        let mut cursor = MetaCursor {
            block: entries,
            offset: usize::from(index % 2048) * 4,
            end: self.tables.id_table,
        };
        let mut id = [0u8; 4];
        self.blocks.read_metadata(&mut cursor, &mut id)?;
        Ok(u32::from_le_bytes(id))
    }

    fn inode_at(&mut self, inode_ref: u64) -> Result<Inode> {
        let block = offset_in_image(self.tables.inodes, inode_ref >> 16)?;
        let cursor = MetaCursor {
            block,
            offset: (inode_ref & 0xFFFF) as usize,
            end: self.tables.directories,
        };
        read_inode(&mut self.blocks, cursor, self.tables.ids)
    }

    fn inode(&mut self, node: NodeId) -> Result<Inode> {
        let (class, inode_ref) = Class::split(node)?;
        let inode = self.inode_at(inode_ref)?;
        if inode.class != class {
            return Err(FoldError::Corrupt(
                "squashfs: directory entry type does not match its inode",
            ));
        }
        Ok(inode)
    }

    /// The id of `entry` of the directory `dir`, refused if the two can't be
    /// parent and child.
    ///
    /// A directory's inode holds where its listing is, and the listing where its
    /// entries' inodes are, so a writer has to have placed every subdirectory's
    /// inode before the parent's. Holding to that order means no walk can come
    /// back to a directory it's inside, and it takes nothing but the two
    /// references, so the answer is the same whatever was asked before.
    fn child(dir: NodeId, entry: &Entry) -> Result<NodeId> {
        if entry.class == Class::Directory {
            let (_, parent) = Class::split(dir)?;
            if entry.inode_ref >= parent {
                return Err(FoldError::Corrupt(
                    "squashfs: directory loop: a subdirectory is not written before its parent",
                ));
            }
        }
        Ok(entry.class.node(entry.inode_ref))
    }

    /// Refuse a directory that holds a name twice. Listings are written sorted,
    /// which shows it by comparing neighbors; one that isn't sorted is read
    /// again into a set.
    fn distinct_names(&mut self, mut listing: Listing) -> Result<()> {
        let mut name = Vec::new();
        let mut names = BTreeSet::new();
        let mut seen = 0;
        while listing.next(&mut self.blocks, &mut name)?.is_some() {
            self.count_entry(&mut seen)?;
            if !names.insert(name.clone()) {
                return Err(FoldError::Corrupt("squashfs: duplicate name in directory"));
            }
        }
        Ok(())
    }

    /// A listing of `size` bytes plus 3 at `block` and `offset` of the
    /// directory table.
    fn listing_at(&self, block: u32, offset: u16, size: u32) -> Result<Listing> {
        // The directory table runs up to the first fragment metadata block, or
        // to the end of the file system when the image has no fragments.
        let end = if self.tables.fragments >= self.tables.directories {
            self.tables.fragments.min(self.tables.end)
        } else {
            self.tables.end
        };
        let cursor = MetaCursor {
            block: offset_in_image(self.tables.directories, u64::from(block))?,
            offset: usize::from(offset),
            end,
        };
        Ok(Listing::new(cursor, size))
    }

    /// The listing of the directory at `dir`.
    fn listing(&mut self, dir: NodeId) -> Result<Listing> {
        let Body::Directory {
            block,
            offset,
            size,
            ..
        } = self.inode(dir)?.body
        else {
            return Err(FoldError::NotDirectory);
        };
        self.listing_at(block, offset, size)
    }

    /// Walk `listing` for `wanted`. `first` is the name its first entry has to
    /// have, when the index gave one.
    fn search(
        &mut self,
        mut listing: Listing,
        wanted: &str,
        order: Order,
        first: Option<&[u8]>,
    ) -> Result<Search> {
        let mut stored = Vec::new();
        let mut previous = Vec::new();
        let mut seen = 0;
        while let Some(entry) = listing.next(&mut self.blocks, &mut stored)? {
            self.count_entry(&mut seen)?;
            if order == Order::Sorted {
                let follows = if seen == 1 {
                    first.is_none_or(|name| stored == name)
                } else {
                    stored >= previous
                };
                if !follows {
                    return Ok(Search::Misled);
                }
            }
            if name_is(&stored, wanted) {
                // A sorted listing has a second copy of a name right after the
                // first, so this much of what `read_dir` refuses costs one
                // entry to see.
                previous.clone_from(&stored);
                if listing.next(&mut self.blocks, &mut stored)?.is_some() && stored == previous {
                    return Err(FoldError::Corrupt("squashfs: duplicate name in directory"));
                }
                return Ok(Search::Found(entry));
            }
            if order == Order::Sorted && stored.as_slice() > wanted.as_bytes() {
                break;
            }
            core::mem::swap(&mut previous, &mut stored);
        }
        Ok(Search::Absent)
    }

    /// The entry of `dir` called `wanted`.
    fn find(&mut self, dir: NodeId, wanted: &str) -> Result<Option<Entry>> {
        let Body::Directory {
            block,
            offset,
            size,
            index_count,
            index,
        } = self.inode(dir)?.body
        else {
            return Err(FoldError::NotDirectory);
        };
        let listing = self.listing_at(block, offset, size)?;
        // A name shown with U+FFFD isn't the stored bytes, so it has no place in
        // their order.
        if index_count > 0 && !wanted.contains('\u{FFFD}') {
            let start = dir_index::start(
                &mut self.blocks,
                index,
                index_count,
                &listing,
                self.tables.directories,
                wanted.as_bytes(),
            )?;
            let found = match start {
                Start::Unusable => Ok(Search::Misled),
                Start::Beginning => self.search(listing.clone(), wanted, Order::Sorted, None),
                Start::At(from, first) => {
                    // A point that leads nowhere is the index's fault; the walk
                    // below says whether the listing is at fault too.
                    match self.search(from, wanted, Order::Sorted, Some(&first)) {
                        Err(FoldError::Corrupt(_)) => Ok(Search::Misled),
                        other => other,
                    }
                }
            };
            match found? {
                Search::Found(entry) => return Ok(Some(entry)),
                Search::Absent => return Ok(None),
                Search::Misled => {}
            }
        }
        Ok(match self.search(listing, wanted, Order::Any, None)? {
            Search::Found(entry) => Some(entry),
            Search::Absent | Search::Misled => None,
        })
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
        // 16-byte fragment entries, 512 per 8 KiB block ("Fragment Table" in the
        // community description; libsqsh `sqsh_data_private.h`).
        if index >= self.tables.fragment_count {
            return Err(FoldError::Corrupt("squashfs: fragment index out of range"));
        }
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
            end: self.tables.fragments.min(self.tables.end),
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
        Class::Directory.node(self.root)
    }

    fn lookup(
        &mut self,
        dir: NodeId,
        name: &str,
        _cx: &mut SubstrateCtx<'_>,
    ) -> Result<Option<NodeId>> {
        let Some(entry) = self.find(dir, name)? else {
            return Ok(None);
        };
        Self::child(dir, &entry).map(Some)
    }

    fn read_dir(&mut self, dir: NodeId, _cx: &mut SubstrateCtx<'_>) -> Result<Vec<DirEntry>> {
        let mut listing = self.listing(dir)?;
        let start = listing.clone();
        let mut stored = Vec::new();
        let mut previous = Vec::new();
        let mut sorted = true;
        let mut seen = 0;
        let mut out = Vec::new();
        let mut directories = BTreeSet::new();
        while let Some(entry) = listing.next(&mut self.blocks, &mut stored)? {
            self.count_entry(&mut seen)?;
            if sorted && seen > 1 {
                if stored == previous {
                    return Err(FoldError::Corrupt("squashfs: duplicate name in directory"));
                }
                sorted = stored > previous;
            }
            core::mem::swap(&mut previous, &mut stored);
            // Directories can't be hard linked.
            if entry.class == Class::Directory && !directories.insert(entry.inode_ref) {
                return Err(FoldError::Corrupt("squashfs: directory listed twice"));
            }
            out.try_reserve(1)
                .map_err(|_| FoldError::Io("squashfs: out of memory"))?;
            out.push(DirEntry {
                name: copy_name(&previous)?,
                node: Self::child(dir, &entry)?,
                kind: entry.class.kind(),
            });
        }
        if !sorted {
            self.distinct_names(start)?;
        }
        Ok(out)
    }

    fn metadata(&mut self, node: NodeId, _cx: &mut SubstrateCtx<'_>) -> Result<Metadata> {
        let inode = self.inode(node)?;
        Ok(Metadata {
            kind: inode.class.kind(),
            size: inode.size,
            mode: inode.head.mode & 0o7777,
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
            return Err(if inode.class == Class::Directory {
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
