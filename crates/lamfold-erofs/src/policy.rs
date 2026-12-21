//! What a caller lets the reader spend on one volume.

/// Limits a caller may tighten on an [`Erofs`](crate::Erofs) volume.
///
/// The defaults accept every image the crate can read. A boot path on a small
/// heap, or one that mounts media it doesn't trust, lowers them. Build one with
/// [`ReadPolicy::default`] and the `with_` methods; the type is
/// `#[non_exhaustive]`, so later releases can add limits without breaking callers.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct ReadPolicy {
    /// Bytes of decoded pclusters kept for later reads. See
    /// [`ReadPolicy::with_cache_bytes`].
    pub cache_bytes: usize,
    /// Most bytes one call (`read_at`, `read_dir`, `read_link`) may decode.
    /// A call that needs more fails with `FileTooLarge`.
    pub max_decoded_bytes_per_call: u64,
    /// Most entries one directory listing may return. A listing beyond it fails
    /// with `FileTooLarge`.
    pub max_dir_entries: usize,
}

/// Default for [`ReadPolicy::cache_bytes`]: 8 MiB, room for several
/// big pclusters (the format allows up to 12 MiB decoded each, mkfs defaults are
/// 4 KiB to 1 MiB) and small enough for a UEFI heap.
pub const DEFAULT_CACHE_BYTES: usize = 8 << 20;

/// Default for [`ReadPolicy::max_dir_entries`]: a million entries. Real
/// directories are far smaller (a 60,000-entry one is 2.5 MB), and a million
/// entries already cost tens of MiB of names.
pub const DEFAULT_MAX_DIR_ENTRIES: usize = 1 << 20;

impl Default for ReadPolicy {
    fn default() -> Self {
        Self {
            cache_bytes: DEFAULT_CACHE_BYTES,
            max_decoded_bytes_per_call: u64::MAX,
            max_dir_entries: DEFAULT_MAX_DIR_ENTRIES,
        }
    }
}

impl ReadPolicy {
    /// Keep at most `bytes` of decoded pclusters between reads, least recently
    /// used first out. The pcluster being read is always kept, so the cache can
    /// hold up to one pcluster (at most 12 MiB, the format's cap) beyond `bytes`;
    /// `0` keeps only that one. A read larger than the cache still works: Each
    /// pcluster is decoded once, copied out, and dropped when the next one needs
    /// the room.
    #[must_use]
    pub fn with_cache_bytes(mut self, bytes: usize) -> Self {
        self.cache_bytes = bytes;
        self
    }

    /// Cap the bytes one call may decode.
    #[must_use]
    pub fn with_max_decoded_bytes_per_call(mut self, bytes: u64) -> Self {
        self.max_decoded_bytes_per_call = bytes;
        self
    }

    /// Cap the entries of one directory listing.
    #[must_use]
    pub fn with_max_dir_entries(mut self, entries: usize) -> Self {
        self.max_dir_entries = entries;
        self
    }
}
