//! # lamfold-squash — the SquashFS frontend of the lamfold read-only media stack.
//!
//! Clean-room SquashFS 4.0 reader. SquashFS is the root filesystem inside almost
//! every Linux live ISO, so this frontend is the *recursion payoff*: mounted over
//! a file-inside-an-ISO (`FileBlockSource`) via `dispatch_fs_over_source`, it
//! reads the live root directly — the `lamoptical` + boot-from-ISO + read-the-root
//! convergence (`the lamfold design spec` §9).
//!
//! Reads over a lamfold [`lamfold::BlockSource`] and implements
//! [`lamfold::FoldFrontend`]; all decompression (gzip/xz/zstd/lz4/lzo) goes
//! through the shared substrate codec registry — the frontend describes only the
//! on-disk layout (superblock, compressed metadata blocks, inodes, directory
//! listings, data blocks, fragments).
//!
//! Scope: The read path for basic and extended inodes, directory listings, data
//! blocks, sparse blocks, fragments, extended attributes and the export table.
//!
//! Blocks are decoded when a request first needs them and kept in caches bounded
//! by bytes; [`ReadPolicy`] sets the bounds.
//!
//! Derived only from the public SquashFS format documentation (kernel
//! `Documentation/filesystems/squashfs` + the community spec); the GPL kernel
//! driver and `squashfs-tools` are fenced off — never read or copied.

#![cfg_attr(not(any(test, feature = "std")), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

mod attributes;
mod block_cache;
mod block_map;
mod decoded;
mod dir_index;
mod directory;
mod export;
mod fields;
mod inode;
mod node;
mod offset;
mod policy;
mod squash;
mod superblock;
mod xattr;

pub use attributes::Attributes;
pub use offset::OffsetSource;
pub use policy::{
    ReadPolicy, DEFAULT_DATA_CACHE_BYTES, DEFAULT_FRAGMENT_CACHE_BYTES, DEFAULT_MAX_DIR_ENTRIES,
    DEFAULT_MAX_FILE_BLOCKS, DEFAULT_MAX_XATTRS, DEFAULT_MAX_XATTR_BYTES,
    DEFAULT_METADATA_CACHE_BYTES,
};
pub use squash::SquashFs;
pub use xattr::Xattr;
