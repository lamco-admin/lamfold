//! Inodes: What one says, without reading anything it only points to.
//!
//! Layout: <https://dr-emann.github.io/squashfs/>, "Inode Header" and each inode
//! type; libsqsh (BSD-2-Clause) `sqsh_data_private.h` and, for the extended
//! symlink's xattr index, `data/inode_data.c`.

use lamfold::{BlockSource, FoldError, Result};

use crate::decoded::{DecodedBlocks, MetaCursor};
use crate::fields::{le_u16, le_u32, le_u64};
use crate::node::Class;

pub(crate) const NO_FRAGMENT: u32 = 0xFFFF_FFFF;

/// The longest symlink target accepted. Linux stops a path at 4095 bytes, so
/// this is far past anything a producer can have read from a file system.
const MAX_SYMLINK_TARGET: u32 = 65_535;

pub(crate) const NO_XATTR: u32 = 0xFFFF_FFFF;

/// Where an inode states its xattr index. Only the extended types have one.
#[derive(Clone, Copy)]
pub(crate) enum XattrIndex {
    Stated(u32),
    /// An extended symlink puts it after the target.
    AfterTarget(MetaCursor, u32),
}

pub(crate) enum Body {
    Directory {
        /// Block and offset of the listing, relative to the directory table.
        block: u32,
        offset: u16,
        /// The listing's length plus 3.
        size: u32,
        /// How many index entries follow an extended inode, and where.
        index_count: u16,
        index: MetaCursor,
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

/// The first 16 bytes of every inode, apart from its number.
#[derive(Clone, Copy)]
pub(crate) struct Head {
    /// File type and permission bits, as `st_mode` has them.
    pub(crate) mode: u32,
    /// Indexes into the id table.
    pub(crate) uid: u16,
    pub(crate) gid: u16,
    pub(crate) mtime: u32,
    pub(crate) number: u32,
}

/// The `st_mode` type bits an inode type stands for.
fn type_bits(itype: u16) -> u32 {
    match itype {
        1 | 8 => 0o040_000,
        2 | 9 => 0o100_000,
        3 | 10 => 0o120_000,
        4 | 11 => 0o060_000,
        5 | 12 => 0o020_000,
        6 | 13 => 0o010_000,
        _ => 0o140_000,
    }
}

pub(crate) struct Inode {
    pub(crate) head: Head,
    pub(crate) class: Class,
    pub(crate) size: u64,
    pub(crate) body: Body,
    pub(crate) xattr: XattrIndex,
}

/// Read the fixed part of the inode at `cursor`, on a volume with `ids` entries
/// in its id table.
pub(crate) fn read_inode<S: BlockSource>(
    blocks: &mut DecodedBlocks<S>,
    mut cursor: MetaCursor,
    ids: u16,
) -> Result<Inode> {
    let mut head = [0u8; 16];
    blocks.read_metadata(&mut cursor, &mut head)?;
    let itype = le_u16(&head, 0)?;
    let class = Class::of_type(itype)?;
    let head = Head {
        mode: type_bits(itype) | u32::from(le_u16(&head, 2)? & 0o7777),
        uid: le_u16(&head, 4)?,
        gid: le_u16(&head, 6)?,
        mtime: le_u32(&head, 8)?,
        number: le_u32(&head, 12)?,
    };
    if head.uid >= ids || head.gid >= ids {
        return Err(FoldError::Corrupt("squashfs: owner index out of range"));
    }
    let mut b = [0u8; 40];
    let len = match itype {
        1 => 16,
        8 => 24,
        2 => 16,
        9 => 40,
        3 | 10 => 8,
        11 | 12 => 12,
        13 | 14 => 8,
        _ => 0,
    };
    let fields = b
        .get_mut(..len)
        .ok_or(FoldError::Corrupt("squashfs: inode length"))?;
    blocks.read_metadata(&mut cursor, fields)?;
    let mut xattr = XattrIndex::Stated(match itype {
        8 => le_u32(&b, 20)?,
        9 => le_u32(&b, 36)?,
        11 | 12 => le_u32(&b, 8)?,
        13 | 14 => le_u32(&b, 4)?,
        _ => NO_XATTR,
    });
    if itype == 10 {
        xattr = XattrIndex::AfterTarget(cursor, le_u32(&b, 4)?);
    }
    Ok(match itype {
        1 => {
            let size = u32::from(le_u16(&b, 8)?);
            Inode {
                head,
                class,
                xattr,
                size: u64::from(size),
                body: Body::Directory {
                    block: le_u32(&b, 0)?,
                    offset: le_u16(&b, 10)?,
                    size,
                    index_count: 0,
                    index: cursor,
                },
            }
        }
        8 => {
            let size = le_u32(&b, 4)?;
            Inode {
                head,
                class,
                xattr,
                size: u64::from(size),
                body: Body::Directory {
                    block: le_u32(&b, 8)?,
                    offset: le_u16(&b, 18)?,
                    size,
                    index_count: le_u16(&b, 16)?,
                    index: cursor,
                },
            }
        }
        2 => Inode {
            head,
            class,
            xattr,
            size: u64::from(le_u32(&b, 12)?),
            body: Body::File {
                blocks_start: u64::from(le_u32(&b, 0)?),
                block_list: cursor,
                frag_idx: le_u32(&b, 4)?,
                frag_off: le_u32(&b, 8)?,
            },
        },
        9 => Inode {
            head,
            class,
            xattr,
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
                head,
                class,
                xattr,
                size: u64::from(len),
                body: Body::Symlink {
                    target: cursor,
                    len,
                },
            }
        }
        _ => Inode {
            head,
            class,
            xattr,
            size: 0,
            body: Body::Other,
        },
    })
}
