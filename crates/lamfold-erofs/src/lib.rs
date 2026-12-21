//! # lamfold-erofs — the EROFS frontend of the lamfold read-only media stack.
//!
//! Clean-room EROFS (Enhanced Read-Only File System) reader. EROFS is the
//! forward standard for immutable images — the metadata format **composefs**
//! builds on for content-addressed OS and OCI images — so this frontend is where
//! the lamfold stack meets the shepherd: read the metadata here, anchor trust in
//! [`lamfold`]'s native fs-verity Merkle (`the lamfold design spec` §7).
//!
//! Reads over a lamfold [`lamfold::BlockSource`] and implements
//! [`lamfold::FoldFrontend`]; with a [`lamfold::MerkleVerifier`] in the
//! [`lamfold::SubstrateCtx`] the read path verifies every data block of one file,
//! whose trusted digest built the verifier, and refuses tampered media.
//!
//! Scope: superblock, compact and extended inodes, `FLAT_PLAIN`, `FLAT_INLINE`
//! and chunk-based data, directories, symlinks, and compressed files (full and
//! compact indexes, big pclusters; LZ4, LZMA, DEFLATE and zstd behind their
//! features), including ztailpacking, fragments with the packed inode,
//! interlaced plain pclusters and deduplicated pclusters, extra devices, and
//! the 48-bit layout with its encoded-extents index, the metabox, and hole
//! pclusters. What it refuses is
//! listed in the README; each refusal is a typed error, never a misread.
//!
//! ## How a compressed read works
//!
//! A compressed file is a sequence of independent pclusters (the format's
//! encoded units), each decoding to the logical range between its HEAD index
//! entry and the next one. A read at `(inode, offset, len)` finds the HEAD for
//! `offset` from the few index entries around it, reads and decodes that one
//! pcluster into a buffer of its decoded length, copies out what the read
//! needs, and moves to the next pcluster. The buffers are held to the format's
//! caps (at most 1 MiB encoded and 12 MiB decoded per pcluster,
//! `Z_EROFS_PCLUSTER_MAX_SIZE` and `Z_EROFS_PCLUSTER_MAX_DSIZE`), so no
//! allocation depends on a size the image claims for the whole file.
//!
//! Decoded pclusters are kept in a cache bounded in bytes
//! ([`ReadPolicy::cache_bytes`], 8 MiB by default), least recently used out
//! first, so reading a file front to back decodes each pcluster once and holds
//! about one pcluster plus the cache, and a block-sized read at the end of a
//! large file doesn't decode the rest.
//!
//! Three layouts keep part of a file somewhere else. A ztailpacking file's last
//! pcluster sits inline after its index, `plen` bytes at a byte position instead
//! of whole blocks. A fragment, the tail of a file or with `-E all-fragments` the
//! whole file, is a range of the packed inode, a regular file the superblock
//! names; reading it is a read of that file at an offset, through the same
//! decoder and cache. The packed inode can't hold fragments itself, so nesting
//! stops at one level. An interlaced plain pcluster is one block rotated by the
//! extent's offset in it.
//!
//! Derived only from the public EROFS on-disk format — the kernel header
//! `fs/erofs/erofs_fs.h` is itself **SPDX MIT**, so it is referenced directly;
//! the GPL-2 `fs/erofs` *driver* is fenced off (never read or copied). The
//! compression map follows erofs-utils' `lib/zmap.c`, read under its MIT option;
//! see the NOTICE.

#![cfg_attr(not(any(test, feature = "std")), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

mod crc32c;
mod device;
mod erofs;
mod extent_cache;
mod offset;
mod pcluster;
mod policy;
mod xattr;
mod zmap;

pub use device::DeviceInfo;
pub use erofs::Erofs;
pub use offset::OffsetSource;
pub use policy::{
    AlgorithmSet, CompressionAlgorithm, ReadPolicy, DEFAULT_CACHE_BYTES, DEFAULT_MAX_DIR_ENTRIES,
    DEFAULT_MAX_EXTRA_DEVICES,
};
pub use xattr::ExternalData;
