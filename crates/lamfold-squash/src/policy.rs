//! What a caller lets the reader spend on one volume.

/// Limits a caller may tighten or widen on a [`SquashFs`](crate::SquashFs)
/// volume.
///
/// Build one with [`ReadPolicy::default`] and the `with_` methods; the type is
/// `#[non_exhaustive]`, so later releases can add limits without breaking
/// callers. Each cache always keeps the block used last, whatever its cap, so a
/// read in progress never has to decode the same block again.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct ReadPolicy {
    /// Bytes of decoded metadata blocks (inodes, directory listings, block
    /// lists, the fragment table) kept for later use.
    pub metadata_cache_bytes: usize,
    /// Bytes of decoded data blocks kept for later reads.
    pub data_cache_bytes: usize,
    /// Bytes of decoded fragment blocks kept for later reads.
    pub fragment_cache_bytes: usize,
    /// Most entries one directory may hold. Listing or searching past it fails
    /// with `FileTooLarge`.
    pub max_dir_entries: usize,
    /// Most data blocks a file may claim. Reading a file that claims more fails
    /// with `FileTooLarge`; listing and stat don't depend on it.
    pub max_file_blocks: u64,
    /// Most extended attributes one node may have. Past it,
    /// [`SquashFs::xattrs`](crate::SquashFs::xattrs) fails with
    /// `FileTooLarge`.
    pub max_xattrs: usize,
    /// Most bytes of names and values one call to
    /// [`SquashFs::xattrs`](crate::SquashFs::xattrs) returns. Past it, the call
    /// fails with `FileTooLarge`.
    pub max_xattr_bytes: usize,
}

/// Default for [`ReadPolicy::metadata_cache_bytes`]: 1 MiB, 128 metadata blocks.
pub const DEFAULT_METADATA_CACHE_BYTES: usize = 1 << 20;

/// Default for [`ReadPolicy::data_cache_bytes`]: 2 MiB, two of the largest
/// blocks the format allows.
pub const DEFAULT_DATA_CACHE_BYTES: usize = 2 << 20;

/// Default for [`ReadPolicy::fragment_cache_bytes`]: 4 MiB. Files read in
/// directory order take their tails from a few neighboring fragment blocks.
pub const DEFAULT_FRAGMENT_CACHE_BYTES: usize = 4 << 20;

/// Default for [`ReadPolicy::max_dir_entries`]: a million entries. Real
/// directories are far smaller, and a million entries already cost tens of MiB.
pub const DEFAULT_MAX_DIR_ENTRIES: usize = 1 << 20;

/// Default for [`ReadPolicy::max_file_blocks`]: 2^24 blocks, which is 2 TiB at
/// the 128 KiB block size mksquashfs defaults to and 64 GiB at 4 KiB.
pub const DEFAULT_MAX_FILE_BLOCKS: u64 = 1 << 24;

/// Default for [`ReadPolicy::max_xattrs`].
pub const DEFAULT_MAX_XATTRS: usize = 4096;

/// Default for [`ReadPolicy::max_xattr_bytes`]: 1 MiB, sixteen of the largest
/// values Linux can set.
pub const DEFAULT_MAX_XATTR_BYTES: usize = 1 << 20;

impl Default for ReadPolicy {
    fn default() -> Self {
        Self {
            metadata_cache_bytes: DEFAULT_METADATA_CACHE_BYTES,
            data_cache_bytes: DEFAULT_DATA_CACHE_BYTES,
            fragment_cache_bytes: DEFAULT_FRAGMENT_CACHE_BYTES,
            max_dir_entries: DEFAULT_MAX_DIR_ENTRIES,
            max_file_blocks: DEFAULT_MAX_FILE_BLOCKS,
            max_xattrs: DEFAULT_MAX_XATTRS,
            max_xattr_bytes: DEFAULT_MAX_XATTR_BYTES,
        }
    }
}

impl ReadPolicy {
    /// Keep at most `bytes` of decoded metadata blocks.
    #[must_use]
    pub fn with_metadata_cache_bytes(mut self, bytes: usize) -> Self {
        self.metadata_cache_bytes = bytes;
        self
    }

    /// Keep at most `bytes` of decoded data blocks.
    #[must_use]
    pub fn with_data_cache_bytes(mut self, bytes: usize) -> Self {
        self.data_cache_bytes = bytes;
        self
    }

    /// Keep at most `bytes` of decoded fragment blocks.
    #[must_use]
    pub fn with_fragment_cache_bytes(mut self, bytes: usize) -> Self {
        self.fragment_cache_bytes = bytes;
        self
    }

    /// Cap the entries of one directory.
    #[must_use]
    pub fn with_max_dir_entries(mut self, entries: usize) -> Self {
        self.max_dir_entries = entries;
        self
    }

    /// Cap the data blocks of one file.
    #[must_use]
    pub fn with_max_file_blocks(mut self, blocks: u64) -> Self {
        self.max_file_blocks = blocks;
        self
    }

    /// Cap the extended attributes of one node.
    #[must_use]
    pub fn with_max_xattrs(mut self, count: usize) -> Self {
        self.max_xattrs = count;
        self
    }

    /// Cap the bytes of extended attribute names and values of one node.
    #[must_use]
    pub fn with_max_xattr_bytes(mut self, bytes: usize) -> Self {
        self.max_xattr_bytes = bytes;
        self
    }
}
