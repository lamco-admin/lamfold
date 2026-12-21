//! Inodes: What one says, without reading anything it only points to.

use lamfold::{BlockSource, FileKind, FoldError, Result};

use crate::decoded::{DecodedBlocks, MetaCursor};
use crate::fields::{le_u16, le_u32, le_u64};

pub(crate) const NO_FRAGMENT: u32 = 0xFFFF_FFFF;

/// The longest symlink target accepted. Linux stops a path at 4095 bytes, so
/// this is far past anything a producer can have read from a file system.
const MAX_SYMLINK_TARGET: u32 = 65_535;

pub(crate) enum Body {
    Directory {
        /// Block and offset of the listing, relative to the directory table.
        block: u32,
        offset: u16,
        /// The listing's length plus 3.
        size: u32,
    },
    File {
        /// Where the first data block is stored.
        blocks_start: u64,
        /// The block list, which follows the inode.
        block_list: MetaCursor,
        frag_idx: u32,
        frag_off: u32,
    },
    Symlink {
        target: MetaCursor,
        len: u32,
    },
    Other,
}

pub(crate) struct Inode {
    pub(crate) kind: FileKind,
    pub(crate) size: u64,
    pub(crate) body: Body,
}

/// Read the fixed part of the inode at `cursor`.
pub(crate) fn read_inode<S: BlockSource>(
    blocks: &mut DecodedBlocks<S>,
    mut cursor: MetaCursor,
) -> Result<Inode> {
    let mut head = [0u8; 16];
    blocks.read_metadata(&mut cursor, &mut head)?;
    let itype = le_u16(&head, 0)?;
    let mut b = [0u8; 40];
    let len = match itype {
        1 => 16,
        8 => 24,
        2 => 16,
        9 => 40,
        3 | 10 => 8,
        _ => 0,
    };
    let fields = b
        .get_mut(..len)
        .ok_or(FoldError::Corrupt("squashfs: inode length"))?;
    blocks.read_metadata(&mut cursor, fields)?;
    Ok(match itype {
        1 => {
            let size = u32::from(le_u16(&b, 8)?);
            Inode {
                kind: FileKind::Directory,
                size: u64::from(size),
                body: Body::Directory {
                    block: le_u32(&b, 0)?,
                    offset: le_u16(&b, 10)?,
                    size,
                },
            }
        }
        8 => {
            let size = le_u32(&b, 4)?;
            Inode {
                kind: FileKind::Directory,
                size: u64::from(size),
                body: Body::Directory {
                    block: le_u32(&b, 8)?,
                    offset: le_u16(&b, 18)?,
                    size,
                },
            }
        }
        2 => Inode {
            kind: FileKind::Regular,
            size: u64::from(le_u32(&b, 12)?),
            body: Body::File {
                blocks_start: u64::from(le_u32(&b, 0)?),
                block_list: cursor,
                frag_idx: le_u32(&b, 4)?,
                frag_off: le_u32(&b, 8)?,
            },
        },
        9 => Inode {
            kind: FileKind::Regular,
            size: le_u64(&b, 8)?,
            body: Body::File {
                blocks_start: le_u64(&b, 0)?,
                block_list: cursor,
                frag_idx: le_u32(&b, 28)?,
                frag_off: le_u32(&b, 32)?,
            },
        },
        3 | 10 => {
            let len = le_u32(&b, 4)?;
            if len > MAX_SYMLINK_TARGET {
                return Err(FoldError::Corrupt("squashfs: symlink target too long"));
            }
            Inode {
                kind: FileKind::Symlink,
                size: u64::from(len),
                body: Body::Symlink {
                    target: cursor,
                    len,
                },
            }
        }
        _ => Inode {
            kind: FileKind::Other,
            size: 0,
            body: Body::Other,
        },
    })
}
