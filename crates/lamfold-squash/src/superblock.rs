//! The superblock, and what has to hold for the rest of the image to be read.
//!
//! Layout: <https://dr-emann.github.io/squashfs/>, "The superblock", "Superblock
//! Flags" and "Compression Options"; libsqsh (BSD-2-Clause)
//! `sqsh_data_private.h`. The all-ones absent table is from backhand (MIT OR
//! Apache-2.0) `v4/squashfs.rs`.

use lamfold::{Codec, FoldError, Result};

use crate::decoded::META_MAX;
use crate::fields::{le_u16, le_u32, le_u64};

pub(crate) const SUPERBLOCK_LEN: u64 = 96;
pub(crate) const MAGIC: u32 = 0x7371_7368; // "hsqs"
/// The start of a table the image doesn't have.
pub(crate) const NO_TABLE: u64 = u64::MAX;
/// The flag that says a compressor options block follows the superblock.
const HAS_OPTIONS: u16 = 0x0400;
/// The options block of an xz image: A stored metadata block of 8 bytes.
pub(crate) const XZ_OPTIONS_LEN: usize = 10;

pub(crate) struct Superblock {
    pub(crate) codec: Codec,
    pub(crate) block_size: u32,
    pub(crate) root: u64,
    pub(crate) bytes_used: u64,
    pub(crate) inodes: u64,
    pub(crate) directories: u64,
    /// Where the fragment table's pointers start, and how many fragments there
    /// are.
    pub(crate) fragments: u64,
    pub(crate) fragment_count: u32,
    /// Entries of the id table, which every inode indexes.
    pub(crate) ids: u16,
    /// Where the id table's pointers start.
    pub(crate) id_table: u64,
    /// Where the xattr id table's header is, or [`NO_TABLE`].
    pub(crate) xattr_table: u64,
    /// How many inodes there are, numbered from 1.
    pub(crate) inode_count: u32,
    /// Where the export table's pointers start, or [`NO_TABLE`].
    pub(crate) export_table: u64,
    /// Whether an xz options block has to be checked.
    pub(crate) has_xz_options: bool,
}

/// The largest dictionary an xz stream of this volume needs: No block is longer
/// than the block size, and a metadata block is 8 KiB whatever that is.
pub(crate) fn max_dictionary(block_size: u32) -> u32 {
    block_size.max(META_MAX as u32)
}

/// Check the dictionary size an xz options block states: Not zero, no more than
/// a block needs, and `2^n` or `2^n + 2^(n-1)` as the format requires.
pub(crate) fn check_xz_options(block: &[u8; XZ_OPTIONS_LEN], block_size: u32) -> Result<()> {
    let dictionary = le_u32(block, 2)?;
    let shape = dictionary
        .checked_shr(dictionary.trailing_zeros())
        .is_some_and(|odd| odd == 1 || odd == 3);
    if le_u16(block, 0)? != 0x8008 || !shape || dictionary > max_dictionary(block_size) {
        return Err(FoldError::Corrupt("squashfs: bad xz compressor options"));
    }
    Ok(())
}

/// Whether `count` u64 pointers starting at `at` lie between the superblock and
/// `end`.
fn pointers_fit(at: u64, count: u32, end: u64) -> bool {
    at >= SUPERBLOCK_LEN
        && at
            .checked_add(u64::from(count) * 8)
            .is_some_and(|after| after <= end)
}

impl Superblock {
    /// Parse and check `sb`, the first 96 bytes of a source of `len` bytes.
    pub(crate) fn parse(sb: &[u8; 96], len: u64) -> Result<Self> {
        if le_u32(sb, 0)? != MAGIC {
            return Err(FoldError::Corrupt("squashfs: bad magic"));
        }
        if le_u16(sb, 28)? != 4 || le_u16(sb, 30)? != 0 {
            return Err(FoldError::Unsupported(
                "squashfs: only version 4.0 is supported",
            ));
        }
        let codec = match le_u16(sb, 20)? {
            1 => Codec::Zlib,
            3 => Codec::Lzo,
            4 => Codec::Xz,
            5 => Codec::Lz4,
            6 => Codec::Zstd,
            2 => return Err(FoldError::Unsupported("squashfs: legacy lzma1 compression")),
            _ => return Err(FoldError::Unsupported("squashfs: unknown compression id")),
        };
        let block_size = le_u32(sb, 12)?;
        if !block_size.is_power_of_two() || !(4096..=1 << 20).contains(&block_size) {
            return Err(FoldError::Corrupt("squashfs: implausible block size"));
        }
        if u32::from(le_u16(sb, 22)?) != block_size.trailing_zeros() {
            return Err(FoldError::Corrupt(
                "squashfs: block_log does not match the block size",
            ));
        }
        let bytes_used = le_u64(sb, 40)?;
        if bytes_used < SUPERBLOCK_LEN {
            return Err(FoldError::Corrupt("squashfs: implausible bytes_used"));
        }
        if bytes_used > len {
            return Err(FoldError::Corrupt(
                "squashfs: source shorter than the file system",
            ));
        }
        let inodes = le_u64(sb, 64)?;
        let directories = le_u64(sb, 72)?;
        if inodes < SUPERBLOCK_LEN || inodes >= directories || directories > bytes_used {
            return Err(FoldError::Corrupt("squashfs: table offset out of range"));
        }
        let fragment_count = le_u32(sb, 16)?;
        let fragments = le_u64(sb, 80)?;
        let ids = le_u16(sb, 26)?;
        let fragments_fit = if fragment_count == 0 {
            fragments == NO_TABLE || fragments <= bytes_used
        } else {
            pointers_fit(fragments, fragment_count.div_ceil(512), bytes_used)
        };
        let id_table = le_u64(sb, 48)?;
        let ids_fit = ids != 0 && pointers_fit(id_table, u32::from(ids.div_ceil(2048)), bytes_used);
        let optional_fit = [56, 88]
            .iter()
            .all(|&at| le_u64(sb, at).is_ok_and(|start| start == NO_TABLE || start <= bytes_used));
        if !(fragments_fit && ids_fit && optional_fit) {
            return Err(FoldError::Corrupt("squashfs: table offset out of range"));
        }
        let root = le_u64(sb, 32)?;
        let root_block = root >> 16;
        if root_block >= directories - inodes || (root & 0xFFFF) as usize >= META_MAX {
            return Err(FoldError::Corrupt("squashfs: inode reference out of range"));
        }
        Ok(Self {
            codec,
            block_size,
            root,
            bytes_used,
            inodes,
            directories,
            fragments,
            fragment_count,
            ids,
            id_table,
            xattr_table: le_u64(sb, 56)?,
            inode_count: le_u32(sb, 4)?,
            export_table: le_u64(sb, 88)?,
            has_xz_options: codec == Codec::Xz && le_u16(sb, 24)? & HAS_OPTIONS != 0,
        })
    }
}
