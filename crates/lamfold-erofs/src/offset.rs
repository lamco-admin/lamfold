//! An EROFS image that starts at a byte offset of a larger source: a partition
//! image inside a disk file, a payload after a header, the kernel's `fsoffset`
//! mount option.

use lamfold::{BlockSource, FoldError, Result};

use crate::erofs::Erofs;
use crate::policy::ReadPolicy;

/// A window of `inner` that starts at `offset` and runs to its end. Every
/// address a reader gives it is relative to the window, so the superblock is at
/// byte 1024 of the window, and a read past the window's end fails whatever lies
/// beyond it in `inner`.
///
/// This is a [`BlockSource`] like any other, so it also serves for the sources
/// of [`Erofs::attach_device`] when a device is itself embedded.
pub struct OffsetSource<S> {
    inner: S,
    offset: u64,
    len: u64,
}

impl<S: BlockSource> OffsetSource<S> {
    /// Fails if `offset` is past the end of `inner`. An offset at the end gives
    /// an empty window.
    pub fn new(inner: S, offset: u64) -> Result<Self> {
        let len = inner.len().checked_sub(offset).ok_or(FoldError::Corrupt(
            "erofs: image offset past the end of the source",
        ))?;
        Ok(Self { inner, offset, len })
    }

    /// The window's start in the underlying source.
    #[must_use]
    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// Give the underlying source back.
    #[must_use]
    pub fn into_inner(self) -> S {
        self.inner
    }
}

impl<S: BlockSource> BlockSource for OffsetSource<S> {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<()> {
        offset
            .checked_add(buf.len() as u64)
            .filter(|&end| end <= self.len)
            .ok_or(FoldError::Io("read past the end of the image"))?;
        // Both terms are at most `len`, and `offset + len` is the inner length.
        self.inner.read_at(self.offset + offset, buf)
    }
}

impl<S: BlockSource> Erofs<OffsetSource<S>> {
    /// Mount the EROFS image that starts `offset` bytes into `src`, under
    /// `policy`. Everything the volume addresses is relative to the image, and
    /// nothing before `offset` or past the end of `src` is read.
    pub fn open_at(src: S, offset: u64, policy: ReadPolicy) -> Result<Self> {
        Self::open_with_policy(OffsetSource::new(src, offset)?, policy)
    }
}
