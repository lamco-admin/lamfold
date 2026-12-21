//! The export table: Each inode number's inode reference, in order.
//!
//! Layout: First written without a fetched source, then verified against the
//! community description (<https://dr-emann.github.io/squashfs/>, "Export
//! Table") and libsqsh (BSD-2-Clause: `table/export_table.c`). That the blocks
//! precede their pointers is in neither; it's what mksquashfs writes.

use lamfold::{BlockSource, FoldError, Result};

use crate::decoded::{DecodedBlocks, MetaCursor};

const REFS_PER_BLOCK: u32 = 1024;

/// The reference the table at `table` holds for inode `number`, which is at
/// least 1, in a file system that ends at `end`.
pub(crate) fn inode_ref<S: BlockSource>(
    blocks: &mut DecodedBlocks<S>,
    table: u64,
    end: u64,
    number: u32,
) -> Result<u64> {
    // Pointers to metadata blocks of 1024 references each. The blocks are
    // written before the pointers.
    let index = number - 1;
    let at = table
        .checked_add(u64::from(index / REFS_PER_BLOCK) * 8)
        .filter(|&at| at.checked_add(8).is_some_and(|after| after <= end))
        .ok_or(FoldError::Corrupt("squashfs: export table out of range"))?;
    let mut pointer = [0u8; 8];
    blocks.src.read_at(at, &mut pointer)?;
    let mut cursor = MetaCursor {
        block: u64::from_le_bytes(pointer),
        offset: (index % REFS_PER_BLOCK) as usize * 8,
        end: table,
    };
    let mut reference = [0u8; 8];
    blocks.read_metadata(&mut cursor, &mut reference)?;
    Ok(u64::from_le_bytes(reference))
}
