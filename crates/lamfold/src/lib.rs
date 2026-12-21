//! # lamfold — read-only media filesystem stack (substrate core)
//!
//! `lamfold` is an **immutable-media filesystem stack**: a shared `no_std`
//! substrate under thin, clean-room format frontends (the *flock*). This crate
//! is the substrate (L2) — the shared engine every frontend sits on:
//!
//! * `codec` — the decompression-codec registry (deflate, lz4, zstd, xz and lzo,
//!   each behind a cargo feature), one decoder shared across all compressed
//!   formats ([`decode`], or [`decode_into`] for a buffer the caller owns;
//!   [`lz4_block_with_dict`] and [`microlzma_block_decode`] for EROFS).
//! * `stream` — whole-stream decoding for data of unknown size, such as a
//!   compressed initramfs member ([`decode_stream`], [`StreamCodec`]).
//! * [`BlockCache`] — an immutable decompressed-block LRU (read-only ⇒ no
//!   invalidation), for a frontend or host that wants one. One per volume: The
//!   keys are whatever numbers its owner picks.
//! * `read_cap` — bounded-allocation hardening (no OOM on a hostile size;
//!   [`checked_full_read_len`], [`checked_block_len`]).
//! * [`FoldFrontend`] — the trait the flock implements; [`Verifier`] — the
//!   shepherd (integrity-verification seam).
//! * Access by path over any frontend: [`resolve`], [`read_path`],
//!   [`read_dir_path`], [`metadata_path`].
//! * With the `verify` feature: fs-verity digests and block checks
//!   (`fsverity_digest`, `MerkleVerifier`, `HashAlgorithm`) and a dm-verity
//!   hash tree reader over any [`BlockSource`] (`DmVeritySource`).
//! * [`BlockSource`] — the byte source a frontend reads over (LamBoot adapts its
//!   own `BlockSource` to this at integration).
//!
//! Frontends (`lamfold-iso`, `-udf`, `-squash`, `-erofs`, …) live in their own
//! crates and depend on this one. See `the lamfold design spec`.
//!
//! Read-only by construction; `#![forbid(unsafe_code)]` in the substrate.
//!
//! With the default features the crate builds with `std`; depend on it with
//! `default-features = false` for `no_std` + `alloc`, as a bootloader does.

#![cfg_attr(not(any(test, feature = "std")), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

mod cache;
mod codec;
mod dict_limit;
#[cfg(feature = "verify")]
mod dm_verity;
mod error;
mod frontend;
#[cfg(feature = "verify")]
mod hash_algorithm;
#[cfg(feature = "codec-xz")]
mod lzma_decode;
mod path;
mod read_cap;
mod source;
mod stream;
mod verify;
#[cfg(feature = "verify")]
mod verity;
#[cfg(any(feature = "codec-zstd", feature = "codec-zstd-zrip"))]
mod xxh64;
#[cfg(any(feature = "codec-zstd", feature = "codec-zstd-zrip"))]
mod zstd_backend;
#[cfg(any(feature = "codec-zstd", feature = "codec-zstd-zrip"))]
mod zstd_frame;

pub use cache::BlockCache;
pub use codec::{
    decode, decode_into, decode_into_with_dict_limit, decode_with_dict_limit, lz4_block_with_dict,
    lz4_block_with_dict_into, microlzma_block_decode, microlzma_block_decode_into,
    microlzma_block_decode_into_with_dict_limit,
    microlzma_block_decode_prefix_into_with_dict_limit, microlzma_block_decode_with_dict_limit,
    Codec,
};
pub use dict_limit::DEFAULT_MAX_LZMA_DICT_BYTES;
#[cfg(feature = "verify")]
pub use dm_verity::{
    DmVerityParams, DmVeritySource, DM_VERITY_MAX_BLOCK_LOG, DM_VERITY_MAX_SALT_LEN,
    DM_VERITY_MIN_BLOCK_LOG, DM_VERITY_SUPERBLOCK_LEN,
};
pub use error::{FoldError, Result};
pub use frontend::{DirEntry, FileKind, FoldFrontend, Metadata, NodeId, SubstrateCtx};
#[cfg(feature = "verify")]
pub use hash_algorithm::{HashAlgorithm, VerityDigest};
pub use path::{metadata_path, read_dir_path, read_path, resolve, MAX_SYMLINKS};
pub use read_cap::{
    checked_block_len, checked_full_read_len, MAX_BOOT_FILE_BYTES, MAX_DECOMPRESSED_BLOCK_BYTES,
};
pub use source::{BlockSource, SliceSource};
pub use stream::{decode_stream, decode_stream_with_dict_limit, StreamCodec};
pub use verify::{NoVerifier, Verifier};
#[cfg(feature = "verify")]
pub use verity::{
    fsverity_digest, MerkleVerifier, DEFAULT_BLOCK_LOG, MAX_BLOCK_LOG, MAX_SALT_LEN, MIN_BLOCK_LOG,
};
