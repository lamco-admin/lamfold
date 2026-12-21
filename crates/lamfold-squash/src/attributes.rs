//! What an inode says about a node beyond what [`lamfold::Metadata`] carries.

/// A node's owner, permissions and modification time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Attributes {
    /// File type and permission bits, as `st_mode` has them.
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    /// Seconds since the Unix epoch.
    pub mtime: u32,
    /// The inode number, which hard links share.
    /// [`SquashFs::node_by_inode_number`](crate::SquashFs::node_by_inode_number)
    /// takes it back to the node.
    pub inode_number: u32,
}
