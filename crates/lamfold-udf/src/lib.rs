//! # lamfold-udf — the UDF frontend of the lamfold read-only media stack.
//!
//! Clean-room reader for UDF (ECMA-167 / OSTA UDF) volumes with a single
//! physical partition, which is what revisions 1.02 to 2.01 write on hard
//! disks, flash, DVD-ROM and DVD-RAM. It reads over a lamfold
//! [`lamfold::BlockSource`] and implements [`lamfold::FoldFrontend`], so it
//! composes through `dispatch_fs_over_source` like every other frontend and
//! sits beside `lamfold-iso` on UDF Bridge optical media.
//!
//! Read: Logical blocks of 512 to 4096 bytes, the anchors at sector 256 and
//! near the end, File Entries and Extended File Entries, inline, short_ad and
//! long_ad data with allocation-extent continuation, sparse files, and symbolic
//! links.
//!
//! Refused as unsupported: Sparable partitions (which CD-RW and DVD-RW use),
//! virtual (VAT) partitions, metadata partitions (UDF 2.50 and later), more
//! than one partition, and extended_ad. Not read: Extended attributes, named
//! streams, permissions, owners, times, and the reserve volume descriptor
//! sequence.
//!
//! Derived only from the free ECMA-167 and OSTA UDF specifications (see
//! `NOTICE`); the GPL Linux `fs/udf` and `udftools` are never read or copied.

#![cfg_attr(not(any(test, feature = "std")), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

mod udf;

pub use udf::Udf;
