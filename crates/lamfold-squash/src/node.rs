//! Node ids: An inode reference and the class its directory entry gave it.
//!
//! A listing names each entry's type, so the id carries it and every later use
//! of the id checks the inode against it. An entry that called a directory
//! something else would otherwise get past the loop check.

use lamfold::{FileKind, FoldError, NodeId, Result};

/// An inode reference is a 32-bit block offset and a 16-bit offset in it
/// ("Inode References" in the community description).
pub(crate) const REF_BITS: u32 = 48;

/// What an inode or an entry says it is, as far as the two have to agree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Class {
    Directory,
    File,
    Symlink,
    /// Devices, fifos and sockets.
    Special,
}

impl Class {
    /// The class of an inode or entry type, basic (1 to 7) or extended (8 to
    /// 14).
    pub(crate) fn of_type(t: u16) -> Result<Self> {
        match t {
            1 | 8 => Ok(Self::Directory),
            2 | 9 => Ok(Self::File),
            3 | 10 => Ok(Self::Symlink),
            4..=7 | 11..=14 => Ok(Self::Special),
            _ => Err(FoldError::Corrupt("squashfs: unknown inode type")),
        }
    }

    pub(crate) fn kind(self) -> FileKind {
        match self {
            Self::Directory => FileKind::Directory,
            Self::File => FileKind::Regular,
            Self::Symlink => FileKind::Symlink,
            Self::Special => FileKind::Other,
        }
    }

    pub(crate) fn node(self, inode_ref: u64) -> NodeId {
        let tag: u64 = match self {
            Self::Directory => 1,
            Self::File => 2,
            Self::Symlink => 3,
            Self::Special => 4,
        };
        (tag << REF_BITS) | inode_ref
    }

    /// The class and inode reference of an id, or `NotFound` for an id this
    /// reader never issues.
    pub(crate) fn split(node: NodeId) -> Result<(Self, u64)> {
        let class = match node >> REF_BITS {
            1 => Self::Directory,
            2 => Self::File,
            3 => Self::Symlink,
            4 => Self::Special,
            _ => return Err(FoldError::NotFound),
        };
        Ok((class, node & ((1 << REF_BITS) - 1)))
    }
}
