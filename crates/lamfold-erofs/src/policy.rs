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
    /// Whether compressed files may be read. `false` makes every read of a
    /// compressed file fail with `Unsupported`; uncompressed files, directories and
    /// symlinks are unaffected.
    pub allow_compressed: bool,
    /// The algorithms a compressed file may use. A pcluster that uses another
    /// fails with `Unsupported`.
    pub allowed_algorithms: AlgorithmSet,
    /// Bytes of decoded pclusters kept for later reads. See
    /// [`ReadPolicy::with_cache_bytes`].
    pub cache_bytes: usize,
    /// Most bytes one call (`read_at`, `read_dir`, `read_link`) may decode.
    /// A call that needs more fails with `FileTooLarge`. Each pcluster a call
    /// uses counts once, cached or not; the metabox doesn't count.
    pub max_decoded_bytes_per_call: u64,
    /// Most entries one directory listing may return. A listing beyond it fails
    /// with `FileTooLarge`.
    pub max_dir_entries: usize,
    /// Most extra devices a volume's device table may list. A volume that lists
    /// more is refused at open with `Unsupported`; `0` refuses every volume that
    /// has a device table.
    pub max_extra_devices: usize,
    /// Whether the layouts the format and erofs-utils label experimental, or that
    /// no producer verifies, may be read: the 48-bit layout (with its
    /// encoded-extents index), the metabox, and hole pclusters. `true` by
    /// default. With `false` a volume that sets the 48-bit or metabox feature is
    /// refused at open with `Unsupported`, and a hole pcluster fails per file.
    ///
    /// The default accepts them because the Linux kernel does (48-bit since 6.15,
    /// the metabox since 6.17, holes since 7.2), erofs-utils 1.9 writes them, and
    /// refusing a volume the running OS can mount would leave a boot path unable
    /// to read an image that its own kernel reads. A caller that mounts media it
    /// doesn't trust and wants only the long-tested layouts (5.4 to 6.x: flat,
    /// chunked, compressed, fragments, devices) sets it to `false`.
    pub allow_experimental: bool,
}

/// A compression algorithm EROFS can use for a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum CompressionAlgorithm {
    Lz4,
    /// MicroLZMA, the LZMA1 stream without a container.
    Lzma,
    /// Raw DEFLATE.
    Deflate,
    Zstd,
}

impl CompressionAlgorithm {
    const fn bit(self) -> u8 {
        match self {
            Self::Lz4 => 1,
            Self::Lzma => 2,
            Self::Deflate => 4,
            Self::Zstd => 8,
        }
    }

    /// The algorithm a pcluster's head nibble (`h_algorithmtype`) names.
    pub(crate) fn from_nibble(n: u8) -> Option<Self> {
        match n {
            0 => Some(Self::Lz4),
            1 => Some(Self::Lzma),
            2 => Some(Self::Deflate),
            3 => Some(Self::Zstd),
            _ => None,
        }
    }
}

/// A set of [`CompressionAlgorithm`]s.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AlgorithmSet(u8);

impl AlgorithmSet {
    /// Every algorithm.
    #[must_use]
    pub const fn all() -> Self {
        Self(0x0f)
    }

    /// No algorithm.
    #[must_use]
    pub const fn none() -> Self {
        Self(0)
    }

    /// This set and `alg`.
    #[must_use]
    pub const fn with(self, alg: CompressionAlgorithm) -> Self {
        Self(self.0 | alg.bit())
    }

    /// This set without `alg`.
    #[must_use]
    pub const fn without(self, alg: CompressionAlgorithm) -> Self {
        Self(self.0 & !alg.bit())
    }

    #[must_use]
    pub const fn contains(self, alg: CompressionAlgorithm) -> bool {
        self.0 & alg.bit() != 0
    }
}

/// Default for [`ReadPolicy::cache_bytes`]: 8 MiB, room for several
/// big pclusters (the format allows up to 12 MiB decoded each, mkfs defaults are
/// 4 KiB to 1 MiB) and small enough for a UEFI heap.
pub const DEFAULT_CACHE_BYTES: usize = 8 << 20;

/// Default for [`ReadPolicy::max_dir_entries`]: a million entries. Real
/// directories are far smaller (a 60,000-entry one is 2.5 MB), and a million
/// entries already cost tens of MiB of names.
pub const DEFAULT_MAX_DIR_ENTRIES: usize = 1 << 20;

/// Default for [`ReadPolicy::max_extra_devices`]: 256. mkfs writes one extra
/// device (`--blobdev`); a table is 128 bytes a device and the format's id is 16
/// bits, so the cap bounds what a hostile table makes the reader allocate.
pub const DEFAULT_MAX_EXTRA_DEVICES: usize = 256;

impl Default for ReadPolicy {
    fn default() -> Self {
        Self {
            allow_compressed: true,
            allowed_algorithms: AlgorithmSet::all(),
            cache_bytes: DEFAULT_CACHE_BYTES,
            max_decoded_bytes_per_call: u64::MAX,
            max_dir_entries: DEFAULT_MAX_DIR_ENTRIES,
            max_extra_devices: DEFAULT_MAX_EXTRA_DEVICES,
            allow_experimental: true,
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

    /// Cap the extra devices a volume may list.
    #[must_use]
    pub fn with_max_extra_devices(mut self, devices: usize) -> Self {
        self.max_extra_devices = devices;
        self
    }

    /// Allow or refuse the experimental layouts. See
    /// [`ReadPolicy::allow_experimental`].
    #[must_use]
    pub fn with_allow_experimental(mut self, allow: bool) -> Self {
        self.allow_experimental = allow;
        self
    }

    /// Allow or refuse every compressed file.
    #[must_use]
    pub fn with_allow_compressed(mut self, allow: bool) -> Self {
        self.allow_compressed = allow;
        self
    }

    /// Allow only these algorithms.
    #[must_use]
    pub fn with_allowed_algorithms(mut self, algorithms: AlgorithmSet) -> Self {
        self.allowed_algorithms = algorithms;
        self
    }
}
