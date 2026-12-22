//! Finding a file's data blocks without holding its block list.
//!
//! A block's place in the image is the sum of the stored sizes before it. The
//! sum is noted every `STRIDE` blocks, and only as far as a read has reached, so
//! the memory follows what was asked for and not what an inode claims.

use alloc::vec::Vec;

use lamfold::{BlockSource, FoldError, Result};

use crate::decoded::{DecodedBlocks, MetaCursor, SIZE_MASK};
use crate::fields::le_u32;

const STRIDE: u64 = 256;

/// The state before block `n`: Where its size word is, and where it is stored.
#[derive(Clone, Copy)]
pub(crate) struct Position {
    list: MetaCursor,
    at: u64,
}

impl Position {
    pub(crate) fn new(list: MetaCursor, at: u64) -> Self {
        Self { list, at }
    }

    /// The offset and size word of the block here; moves past it.
    pub(crate) fn step<S: BlockSource>(
        &mut self,
        blocks: &mut DecodedBlocks<S>,
    ) -> Result<(u64, u32)> {
        let mut word = [0u8; 4];
        blocks.read_metadata(&mut self.list, &mut word)?;
        let size = u32::from_le_bytes(word);
        let here = self.at;
        self.advance(size)?;
        Ok((here, size))
    }

    fn advance(&mut self, size: u32) -> Result<()> {
        self.at = self
            .at
            .checked_add(u64::from(size & SIZE_MASK))
            .ok_or(FoldError::Corrupt("squashfs: offset out of range"))?;
        Ok(())
    }

    fn skip<S: BlockSource>(
        &mut self,
        blocks: &mut DecodedBlocks<S>,
        mut count: u64,
    ) -> Result<()> {
        let mut words = [0u8; 1024];
        while count > 0 {
            let now = count.min(STRIDE);
            let part = words
                .get_mut(..now as usize * 4)
                .ok_or(FoldError::Corrupt("squashfs: block list window"))?;
            blocks.read_metadata(&mut self.list, part)?;
            for i in 0..now as usize {
                self.advance(le_u32(part, i * 4)?)?;
            }
            count -= now;
        }
        Ok(())
    }
}

struct BlockMap {
    node: u64,
    /// `points[k]` is the state before block `k * STRIDE`.
    points: Vec<Position>,
}

/// The maps of the files read last.
#[derive(Default)]
pub(crate) struct BlockMaps {
    recent: Vec<BlockMap>,
}

const KEPT: usize = 4;

impl BlockMaps {
    pub(crate) fn clear(&mut self) {
        self.recent.clear();
    }

    /// The position of block `index` of `node`, whose block list and first block
    /// are `first`. `index` must be below the file's block count.
    pub(crate) fn position<S: BlockSource>(
        &mut self,
        blocks: &mut DecodedBlocks<S>,
        node: u64,
        first: Position,
        index: u64,
    ) -> Result<Position> {
        let found = self.recent.iter().position(|m| m.node == node);
        let mut map = match found {
            Some(i) => self.recent.remove(i),
            None => BlockMap {
                node,
                points: Vec::new(),
            },
        };
        let point = map.extend_to(blocks, first, index / STRIDE);
        if self.recent.len() >= KEPT {
            self.recent.remove(0);
        }
        self.recent.push(map);
        let mut position = point?;
        position.skip(blocks, index % STRIDE)?;
        Ok(position)
    }
}

impl BlockMap {
    fn extend_to<S: BlockSource>(
        &mut self,
        blocks: &mut DecodedBlocks<S>,
        first: Position,
        point: u64,
    ) -> Result<Position> {
        let point = usize::try_from(point)
            .map_err(|_| FoldError::Corrupt("squashfs: block index out of range"))?;
        loop {
            if let Some(&p) = self.points.get(point) {
                return Ok(p);
            }
            let next = match self.points.last() {
                None => first,
                Some(&last) => {
                    let mut p = last;
                    p.skip(blocks, STRIDE)?;
                    p
                }
            };
            self.points
                .try_reserve(1)
                .map_err(|_| FoldError::Io("squashfs: out of memory"))?;
            self.points.push(next);
        }
    }
}
