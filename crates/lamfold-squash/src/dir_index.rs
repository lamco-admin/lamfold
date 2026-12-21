//! The index an extended directory inode carries over a long listing: For some
//! of its headers, where the header is and the name of its first entry.
//!
//! Layout: <https://dr-emann.github.io/squashfs/>, "Directory Index"; libsqsh
//! (BSD-2-Clause) `sqsh_data_private.h` and, for what the two offsets are
//! relative to, `directory/directory_iterator.c`.

use alloc::vec::Vec;

use lamfold::{BlockSource, FoldError, Result};

use crate::decoded::{DecodedBlocks, MetaCursor, META_MAX};
use crate::directory::{check_name, Listing};
use crate::fields::le_u32;

/// A header the index points at.
struct Point {
    /// Bytes into the listing.
    at: u64,
    /// The metadata block holding it, relative to the directory table.
    block: u64,
    name: Vec<u8>,
}

/// Where a search for a name may begin.
pub(crate) enum Start {
    /// The index doesn't agree with itself or with the listing.
    Unusable,
    /// No indexed name sorts before the one wanted.
    Beginning,
    /// This listing, from a header whose first name is the one given.
    At(Listing, Vec<u8>),
}

/// The last of the `count` points at `cursor` whose name sorts before `wanted`.
/// Strictly before, so that a second copy of `wanted` on the far side of a
/// header is still reached.
fn last_before<S: BlockSource>(
    blocks: &mut DecodedBlocks<S>,
    mut cursor: MetaCursor,
    count: u16,
    listing_len: u64,
    wanted: &[u8],
) -> Result<Option<Point>> {
    const BAD: FoldError = FoldError::Corrupt("squashfs: bad directory index");
    let mut found: Option<Point> = None;
    let mut name = Vec::new();
    for _ in 0..count {
        let mut fixed = [0u8; 12];
        blocks.read_metadata(&mut cursor, &mut fixed)?;
        let at = u64::from(le_u32(&fixed, 0)?);
        let block = u64::from(le_u32(&fixed, 4)?);
        let len = le_u32(&fixed, 8)?;
        if len >= 256 || at >= listing_len {
            return Err(BAD);
        }
        name.clear();
        name.try_reserve(len as usize + 1)
            .map_err(|_| FoldError::Io("squashfs: out of memory"))?;
        name.resize(len as usize + 1, 0);
        blocks.read_metadata(&mut cursor, &mut name)?;
        check_name(&name)?;
        if found
            .as_ref()
            .is_some_and(|p| at <= p.at || block < p.block || name <= p.name)
        {
            return Err(BAD);
        }
        if name.as_slice() >= wanted {
            break;
        }
        let spare = found.map(|p| p.name).unwrap_or_default();
        found = Some(Point {
            at,
            block,
            name: core::mem::replace(&mut name, spare),
        });
    }
    Ok(found)
}

/// Find where to start in `listing`, whose directory table begins at `table`.
/// A point is used only if the block it names is the one its offset into the
/// listing falls in, counted along the chain of blocks from the listing's
/// first, so it can't lead into another directory's listing.
pub(crate) fn start<S: BlockSource>(
    blocks: &mut DecodedBlocks<S>,
    index: MetaCursor,
    count: u16,
    listing: &Listing,
    table: u64,
    wanted: &[u8],
) -> Result<Start> {
    let found = last_before(blocks, index, count, listing.len(), wanted).and_then(|point| {
        let Some(point) = point else {
            return Ok(Start::Beginning);
        };
        let mut cursor = listing.cursor();
        let logical = cursor.offset as u64 + point.at;
        for _ in 0..logical / META_MAX as u64 {
            cursor.block = blocks.following_block(cursor.block, cursor.end)?;
        }
        cursor.offset = (logical % META_MAX as u64) as usize;
        if cursor.block.checked_sub(table) != Some(point.block) {
            return Ok(Start::Unusable);
        }
        Ok(Start::At(listing.resumed_at(cursor, point.at), point.name))
    });
    match found {
        Err(FoldError::Corrupt(_)) => Ok(Start::Unusable),
        other => other,
    }
}
