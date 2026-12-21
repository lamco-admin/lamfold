//! A dm-verity hash tree reader and verifier — `no_std` + `alloc`.
//!
//! dm-verity protects a whole block device with a Merkle tree stored on a
//! second device (or after the data on the same one). The kernel checks each
//! block as it's read; this module does the same for a bootloader, over any
//! [`BlockSource`] pair: [`DmVeritySource`] is a [`BlockSource`] whose every
//! read is checked against the tree, up to a root hash the caller trusts. It's
//! the building block for reading a kernel or initrd out of a verity-protected
//! image without trusting the medium.
//!
//! What the module doesn't do, deliberately: It doesn't verify a signature on
//! the root hash (the root hash is an input, and where its trust comes from
//! is the caller's business: a signed UKI command line, or the kernel and
//! systemd after the handoff), and it doesn't repair anything with the
//! forward-error-correction data (a block that fails its hash is an error,
//! never repaired). Only SHA-256 and SHA-512 are supported; the superblock of
//! any other algorithm is [`FoldError::Unsupported`].
//!
//! # The format
//!
//! The kernel's `Documentation/admin-guide/device-mapper/verity.rst` defines
//! the table and the tree. The on-disk superblock that `veritysetup` writes is
//! specified on the cryptsetup wiki ("Verity superblock format", under
//! DMVerity). Where the format has a subtle rule, the code cites it:
//!
//! * The data is divided into `data_block_size` blocks, each hashed with the
//!   salt: **version 1** prepends the salt (`H(salt || block)`), **version 0**
//!   (the original Chrome OS format) appends it (`H(block || salt)`). There is
//!   no zero-padding of the salt to a hash input block here, unlike fs-verity.
//! * The hashes of neighboring blocks are packed into a `hash_block_size`
//!   block, each digest padded with zeros up to a power of two (a no-op for
//!   SHA-256's 32 bytes and SHA-512's 64), and the rest of the block, after
//!   the last whole entry, is zeros. The unused tail is ignored when the entry
//!   is looked up, but it's part of the block, so it is hashed into the parent.
//!   A partly filled last block is zero-padded the same way.
//! * Those blocks form a level; the hashes of a level's blocks form the next
//!   level, until one block, the top, remains. The root hash is the salted hash
//!   of that top block. A device of one data block has no hash blocks at all,
//!   and its root hash is the hash of the data block itself.
//! * On the hash device the levels are stored top first: The top block is at
//!   `hash_start`, then the next level down, and the leaf level, the one of
//!   hashes of data blocks, last. With a superblock, the hash area starts at
//!   the first hash block after the 512 bytes of the superblock.

use alloc::vec::Vec;

use crate::error::{FoldError, Result};
use crate::hash_algorithm::{ct_eq, HashAlgorithm, Hasher, VerityDigest};
use crate::source::BlockSource;

/// The least dm-verity block size accepted is 512 bytes, the smallest sector
/// (`log2` is 9). This is its own range: fs-verity's starts at 1 KiB
/// ([`crate::MIN_BLOCK_LOG`]).
pub const DM_VERITY_MIN_BLOCK_LOG: u8 = 9;

/// The most dm-verity block size accepted is 64 KiB (`log2` is 16), the largest
/// page size, which bounds the memory the reader holds.
pub const DM_VERITY_MAX_BLOCK_LOG: u8 = 16;

/// The longest salt, the size of the superblock's salt field.
pub const DM_VERITY_MAX_SALT_LEN: usize = 256;

/// The superblock is always 512 bytes.
pub const DM_VERITY_SUPERBLOCK_LEN: usize = 512;

const SUPERBLOCK_SIGNATURE: &[u8; 8] = b"verity\0\0";

/// The parameters of a dm-verity device: what the kernel's table line carries,
/// or what the superblock records. Every field is checked when the reader is
/// opened, so a hostile superblock or a wrong table can only produce an error.
///
/// The struct is `#[non_exhaustive]`, so a later parameter of the format isn't
/// a breaking change. Outside this crate, build it with
/// [`new`](Self::new) and the `with_` methods, or read it from a superblock:
///
/// ```
/// use lamfold::{DmVerityParams, HashAlgorithm};
///
/// let params = DmVerityParams::new(HashAlgorithm::Sha256, 4096, 4096, 32768)
///     .with_salt(&[0x5a; 32])
///     .with_hash_start(1);
/// assert_eq!(params.version, 1);
/// ```
///
/// A struct literal doesn't compile:
///
/// ```compile_fail,E0639
/// use lamfold::{DmVerityParams, HashAlgorithm};
///
/// let params = DmVerityParams {
///     algorithm: HashAlgorithm::Sha256,
///     version: 1,
///     data_block_size: 4096,
///     hash_block_size: 4096,
///     data_blocks: 1,
///     salt: Vec::new(),
///     hash_start: 0,
/// };
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct DmVerityParams {
    /// The hash algorithm (`alg` in the table).
    pub algorithm: HashAlgorithm,
    /// The on-disk format: `1` prepends the salt when hashing (the format for
    /// new devices), `0` appends it (the original Chrome OS format). The
    /// superblock calls this `hash_type`.
    pub version: u8,
    /// The size of a data block in bytes, a power of two from 512 to 65536.
    pub data_block_size: u32,
    /// The size of a hash block in bytes, a power of two from 512 to 65536.
    pub hash_block_size: u32,
    /// The number of data blocks the tree covers. The data source may be longer
    /// (a filesystem smaller than its device); the extra is not readable.
    pub data_blocks: u64,
    /// The salt, up to [`DM_VERITY_MAX_SALT_LEN`] bytes.
    pub salt: Vec<u8>,
    /// Where the tree's top block is, counted in hash blocks from the start of
    /// the hash source (`hash_start_block` in the kernel table).
    pub hash_start: u64,
}

impl DmVerityParams {
    /// The parameters of a version 1 device with no salt, whose tree starts at
    /// hash block 0 (a hash device without a superblock). Change what differs
    /// with the `with_` methods. Nothing is checked here:
    /// [`DmVeritySource::open`] checks every field.
    #[must_use]
    pub fn new(
        algorithm: HashAlgorithm,
        data_block_size: u32,
        hash_block_size: u32,
        data_blocks: u64,
    ) -> Self {
        Self {
            algorithm,
            version: 1,
            data_block_size,
            hash_block_size,
            data_blocks,
            salt: Vec::new(),
            hash_start: 0,
        }
    }

    /// Set the on-disk format, [`version`](Self::version).
    #[must_use]
    pub fn with_version(mut self, version: u8) -> Self {
        self.version = version;
        self
    }

    /// Set the salt, [`salt`](Self::salt).
    #[must_use]
    pub fn with_salt(mut self, salt: &[u8]) -> Self {
        self.salt = salt.to_vec();
        self
    }

    /// Set where the tree starts, [`hash_start`](Self::hash_start).
    #[must_use]
    pub fn with_hash_start(mut self, hash_start: u64) -> Self {
        self.hash_start = hash_start;
        self
    }

    /// Read the superblock at byte `superblock_offset` of `hash_source` (the
    /// offset is 0 unless `veritysetup --hash-offset` placed it elsewhere) and
    /// return the parameters it records. The hash area starts at the first hash
    /// block past the superblock's 512 bytes.
    ///
    /// The superblock is untrusted media: The trust anchor is the root hash,
    /// which a caller passes to [`DmVeritySource::open`] separately. The salt
    /// and the block sizes feed every hash, so a forged one makes the tree fail
    /// to verify. `data_blocks` is the exception: A forged smaller count still
    /// verifies, as a shorter device, because the root hash doesn't cover the
    /// count. A caller for whom the size matters takes `data_blocks` from the
    /// same trusted place as the root hash (the kernel's table does) and
    /// overrides it before opening.
    pub fn from_superblock<S: BlockSource>(
        hash_source: &mut S,
        superblock_offset: u64,
    ) -> Result<Self> {
        let mut raw = [0u8; DM_VERITY_SUPERBLOCK_LEN];
        hash_source.read_at(superblock_offset, &mut raw)?;
        Self::parse_superblock(&raw, superblock_offset)
    }

    /// [`from_superblock`](Self::from_superblock) over the 512 bytes already
    /// read; `superblock_offset` is where they were, in bytes, and only sets
    /// `hash_start`.
    pub fn parse_superblock(raw: &[u8], superblock_offset: u64) -> Result<Self> {
        const BAD: FoldError = FoldError::Corrupt("dm-verity superblock");
        let raw = raw.get(..DM_VERITY_SUPERBLOCK_LEN).ok_or(BAD)?;
        if raw.get(..8) != Some(SUPERBLOCK_SIGNATURE) {
            return Err(FoldError::Corrupt("dm-verity superblock signature"));
        }
        let u32_at = |at: usize| -> Result<u32> {
            let b = raw.get(at..at + 4).ok_or(BAD)?;
            Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        };
        if u32_at(8)? != 1 {
            return Err(FoldError::Unsupported("dm-verity superblock version"));
        }
        let version = u8::try_from(u32_at(12)?)
            .ok()
            .filter(|v| *v <= 1)
            .ok_or(FoldError::Unsupported("dm-verity hash type"))?;
        let name = raw.get(32..64).ok_or(BAD)?;
        let name = name.split(|b| *b == 0).next().unwrap_or_default();
        let algorithm = HashAlgorithm::from_name(name)
            .ok_or(FoldError::Unsupported("dm-verity hash algorithm"))?;
        let data_block_size = u32_at(64)?;
        let hash_block_size = u32_at(68)?;
        let data_blocks = {
            let b = raw.get(72..80).ok_or(BAD)?;
            u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
        };
        let salt_len = {
            let b = raw.get(80..82).ok_or(BAD)?;
            usize::from(u16::from_le_bytes([b[0], b[1]]))
        };
        let salt = raw
            .get(88..88 + DM_VERITY_MAX_SALT_LEN)
            .and_then(|field| field.get(..salt_len))
            .ok_or(FoldError::Corrupt("dm-verity superblock salt size"))?
            .to_vec();
        check_block_size(hash_block_size)?;
        let hash_start = superblock_offset
            .checked_add(DM_VERITY_SUPERBLOCK_LEN as u64)
            .map(|end| end.div_ceil(u64::from(hash_block_size)))
            .ok_or(FoldError::Corrupt("dm-verity superblock offset"))?;
        let params = DmVerityParams {
            algorithm,
            version,
            data_block_size,
            hash_block_size,
            data_blocks,
            salt,
            hash_start,
        };
        params.check()?;
        Ok(params)
    }

    fn check(&self) -> Result<()> {
        if self.version > 1 {
            return Err(FoldError::Unsupported("dm-verity hash type"));
        }
        check_block_size(self.data_block_size)?;
        check_block_size(self.hash_block_size)?;
        if self.salt.len() > DM_VERITY_MAX_SALT_LEN {
            return Err(FoldError::Unsupported("dm-verity salt over 256 bytes"));
        }
        if self.data_blocks == 0 {
            return Err(FoldError::Corrupt("dm-verity device has no data blocks"));
        }
        Ok(())
    }
}

fn check_block_size(size: u32) -> Result<()> {
    let min = 1u32 << DM_VERITY_MIN_BLOCK_LOG;
    let max = 1u32 << DM_VERITY_MAX_BLOCK_LOG;
    if size.is_power_of_two() && (min..=max).contains(&size) {
        Ok(())
    } else {
        Err(FoldError::Unsupported("dm-verity block size out of range"))
    }
}

/// The salted hash of one data or hash block. Version 1 prepends the salt and
/// version 0 appends it (`verity.rst`, the `<version>` parameter).
fn hash_salted(params: &DmVerityParams, block: &[u8]) -> VerityDigest {
    let mut h = Hasher::new(params.algorithm);
    if params.version == 1 {
        h.update(&params.salt);
    }
    h.update(block);
    if params.version == 0 {
        h.update(&params.salt);
    }
    h.finalize()
}

/// Where each level of the tree is.
struct TreeLayout {
    /// `log2` of the digests per hash block.
    fanout_bits: u32,
    /// Bytes one digest takes in a hash block: the digest length rounded up to a
    /// power of two.
    stride: usize,
    /// The first hash block of each level; index 0 is the leaf level (the
    /// hashes of data blocks). Empty when the device is a single data block.
    level_start: Vec<u64>,
    /// One past the last hash block of the tree.
    end_block: u64,
}

impl TreeLayout {
    fn new(params: &DmVerityParams) -> Result<Self> {
        let too_big = FoldError::Corrupt("dm-verity hash tree overflows");
        let stride = params.algorithm.digest_len().next_power_of_two();
        let fanout = usize::try_from(params.hash_block_size).map_err(|_| too_big)? / stride;
        // `check_block_size` keeps this at 8 or more (512-byte blocks of
        // SHA-512 digests), so every level is smaller than the one below.
        let fanout_bits = fanout.trailing_zeros();
        let last = params.data_blocks - 1;
        let shifted = |bits: u32| last.checked_shr(bits).unwrap_or(0);

        // Levels needed: the least count that leaves every data block's path
        // inside one top block (the kernel's `levels`).
        let mut levels = 0u32;
        while shifted(fanout_bits * levels) != 0 {
            levels += 1;
        }
        let blocks_in = |level: u32| shifted(fanout_bits * (level + 1)) + 1;

        let mut level_start = alloc::vec![0u64; levels as usize];
        let mut next = params.hash_start;
        for level in (0..levels).rev() {
            if let Some(slot) = level_start.get_mut(level as usize) {
                *slot = next;
            }
            next = next
                .checked_add(blocks_in(level))
                .ok_or(FoldError::Corrupt("dm-verity hash tree overflows"))?;
        }
        Ok(TreeLayout {
            fanout_bits,
            stride,
            // A device of one data block has no hash blocks to need.
            end_block: if levels == 0 { 0 } else { next },
            level_start,
        })
    }
}

/// A [`BlockSource`] over the data of a dm-verity device, in which every block
/// is checked against the hash tree and the trusted root hash before it's
/// returned. A block that doesn't match, or a hash block that doesn't match
/// its parent, is [`FoldError::VerifyFailed`]; nothing is repaired.
///
/// Memory is bounded by the parameters: one data block, and one hash block for
/// each level of the tree (at most 22 levels, for 512-byte SHA-512 blocks on a
/// device of 2^64 blocks; three or four for real images), so well under 2 MiB
/// at the 64 KiB block-size limit. Each hash block is verified once and kept,
/// so a sequential read doesn't rehash the upper levels for every block.
pub struct DmVeritySource<D, H> {
    data: D,
    hash: H,
    params: DmVerityParams,
    root: VerityDigest,
    layout: TreeLayout,
    data_len: u64,
    data_buf: Vec<u8>,
    /// The block of `data_buf`, once it has been verified.
    data_buf_block: Option<u64>,
    /// One hash block per level, leaf level first; each holds the block named in
    /// `level_block` after it was verified up to the root.
    hash_cache: Vec<u8>,
    level_block: Vec<Option<u64>>,
}

impl<D: BlockSource, H: BlockSource> DmVeritySource<D, H> {
    /// Open a verified view of `data`, whose tree is on `hash`, against `root`,
    /// the trusted root hash (the `digest` of the kernel table, the "Root hash"
    /// `veritysetup format` prints). `root` must use `params.algorithm`.
    ///
    /// Nothing is read from either source here beyond its length. A source too
    /// short for the geometry (a truncated data or hash image) is
    /// [`FoldError::Corrupt`], and so is a tree that would overflow 64 bits.
    pub fn open(data: D, hash: H, params: DmVerityParams, root: VerityDigest) -> Result<Self> {
        params.check()?;
        if root.algorithm() != params.algorithm {
            return Err(FoldError::Unsupported(
                "dm-verity root hash is for another algorithm",
            ));
        }
        let data_block = params.data_block_size as usize;
        let hash_block = params.hash_block_size as usize;
        let data_len = params
            .data_blocks
            .checked_mul(u64::from(params.data_block_size))
            .ok_or(FoldError::Corrupt("dm-verity data size overflows"))?;
        if data.len() < data_len {
            return Err(FoldError::Corrupt("dm-verity data source is too short"));
        }
        let layout = TreeLayout::new(&params)?;
        let hash_end = layout
            .end_block
            .checked_mul(u64::from(params.hash_block_size))
            .ok_or(FoldError::Corrupt("dm-verity hash tree overflows"))?;
        if hash.len() < hash_end {
            return Err(FoldError::Corrupt("dm-verity hash source is too short"));
        }
        let levels = layout.level_start.len();
        Ok(Self {
            data,
            hash,
            data_buf: alloc::vec![0u8; data_block],
            data_buf_block: None,
            hash_cache: alloc::vec![0u8; levels * hash_block],
            level_block: alloc::vec![None; levels],
            params,
            root,
            layout,
            data_len,
        })
    }

    /// The parameters this view was opened with.
    pub fn params(&self) -> &DmVerityParams {
        &self.params
    }

    /// The number of levels in the hash tree: 0 for a device of one data block.
    pub fn levels(&self) -> usize {
        self.layout.level_start.len()
    }

    /// Read data block `index` and verify it up to the root hash.
    pub fn verify_block(&mut self, index: u64) -> Result<()> {
        if index >= self.params.data_blocks {
            return Err(FoldError::VerifyFailed("dm-verity block past the device"));
        }
        self.load_verified(index)
    }

    /// Verify every data block and every hash block on the way: a full check of
    /// the image. The work is one read and hash of each block of the data
    /// device, so it is bounded by the device's size.
    pub fn verify_all(&mut self) -> Result<()> {
        (0..self.params.data_blocks).try_for_each(|index| self.verify_block(index))
    }

    /// Put block `index` in `data_buf`, verified.
    fn load_verified(&mut self, index: u64) -> Result<()> {
        if self.data_buf_block == Some(index) {
            return Ok(());
        }
        self.data_buf_block = None;
        let offset = index
            .checked_mul(u64::from(self.params.data_block_size))
            .ok_or(FoldError::VerifyFailed("dm-verity block past the device"))?;
        self.data.read_at(offset, &mut self.data_buf)?;
        let got = hash_salted(&self.params, &self.data_buf);
        if self.layout.level_start.is_empty() {
            // One data block: its salted hash is the root hash itself.
            if got != self.root {
                return Err(FoldError::VerifyFailed("dm-verity block hash mismatch"));
            }
        } else {
            self.verify_path(index)?;
            let entry = self.entry(0, index)?;
            if !ct_eq(got.as_bytes(), entry) {
                return Err(FoldError::VerifyFailed("dm-verity block hash mismatch"));
            }
        }
        self.data_buf_block = Some(index);
        Ok(())
    }

    /// The digest of `index`'s path entry in the cached block of `level`.
    fn entry(&self, level: usize, index: u64) -> Result<&[u8]> {
        let hash_block = self.params.hash_block_size as usize;
        let mask = (1u64 << self.layout.fanout_bits) - 1;
        let shift = self.layout.fanout_bits * level as u32;
        let slot = usize::try_from(index.checked_shr(shift).unwrap_or(0) & mask)
            .map_err(|_| FoldError::Corrupt("dm-verity entry index"))?;
        let at = level * hash_block + slot * self.layout.stride;
        self.hash_cache
            .get(at..at + self.params.algorithm.digest_len())
            .ok_or(FoldError::Corrupt("dm-verity entry out of range"))
    }

    /// Make the hash block of every level on `index`'s path be in the cache,
    /// verified: the top against the root hash, each other against its entry in
    /// the level above.
    fn verify_path(&mut self, index: u64) -> Result<()> {
        let hash_block = self.params.hash_block_size as usize;
        let bits = self.layout.fanout_bits;
        let levels = self.layout.level_start.len();
        for level in (0..levels).rev() {
            let block = index.checked_shr(bits * (level as u32 + 1)).unwrap_or(0);
            if self.level_block.get(level) == Some(&Some(block)) {
                continue;
            }
            // Its parent's entry, copied out: The level above holds the block
            // this one hashes into, which an earlier pass of this loop made
            // current and verified.
            let want = if level + 1 == levels {
                self.root
            } else {
                VerityDigest::from_slice(self.params.algorithm, self.entry(level + 1, index)?)
            };
            if let Some(slot) = self.level_block.get_mut(level) {
                *slot = None;
            }
            let start = *self
                .layout
                .level_start
                .get(level)
                .ok_or(FoldError::Corrupt("dm-verity level"))?;
            let offset = start
                .checked_add(block)
                .and_then(|b| b.checked_mul(u64::from(self.params.hash_block_size)))
                .ok_or(FoldError::Corrupt("dm-verity hash tree overflows"))?;
            let from = level * hash_block;
            let slot = self
                .hash_cache
                .get_mut(from..from + hash_block)
                .ok_or(FoldError::Corrupt("dm-verity hash cache"))?;
            self.hash.read_at(offset, slot)?;
            if hash_salted(&self.params, slot) != want {
                return Err(FoldError::VerifyFailed("dm-verity hash block mismatch"));
            }
            if let Some(cached) = self.level_block.get_mut(level) {
                *cached = Some(block);
            }
        }
        Ok(())
    }
}

impl<D: BlockSource, H: BlockSource> BlockSource for DmVeritySource<D, H> {
    fn len(&self) -> u64 {
        self.data_len
    }

    /// Fill `buf` from the device, verifying each block it touches. Fails with
    /// [`FoldError::VerifyFailed`] at the first block that doesn't verify, and
    /// with [`FoldError::Io`] for a read past the end of the device (the blocks
    /// after `data_blocks` are not readable).
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<()> {
        let past_end = FoldError::Io("dm-verity read past the end of the device");
        let end = offset.checked_add(buf.len() as u64).ok_or(past_end)?;
        if end > self.data_len {
            return Err(FoldError::Io("dm-verity read past the end of the device"));
        }
        let block_size = u64::from(self.params.data_block_size);
        let mut done = 0usize;
        while done < buf.len() {
            let at = offset + done as u64;
            self.load_verified(at / block_size)?;
            let within = (at % block_size) as usize;
            let n = (self.data_buf.len() - within).min(buf.len() - done);
            let from = self
                .data_buf
                .get(within..within + n)
                .ok_or(FoldError::Corrupt("dm-verity block slice"))?;
            buf.get_mut(done..done + n)
                .ok_or(FoldError::Corrupt("dm-verity output slice"))?
                .copy_from_slice(from);
            done += n;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(algorithm: HashAlgorithm, block: u32, blocks: u64) -> DmVerityParams {
        DmVerityParams {
            algorithm,
            version: 1,
            data_block_size: block,
            hash_block_size: block,
            data_blocks: blocks,
            salt: Vec::new(),
            hash_start: 1,
        }
    }

    /// The example in the cryptsetup wiki's "Hash Tree": SHA-256, 32768 blocks
    /// of 4096 bytes is a root block over two blocks over 256 leaf blocks.
    #[test]
    fn layout_matches_the_documented_example() {
        let l = TreeLayout::new(&params(HashAlgorithm::Sha256, 4096, 32768)).unwrap();
        assert_eq!(l.fanout_bits, 7);
        // Top first on disk: root at hash_start (1), two blocks, then 256.
        assert_eq!(l.level_start, [1 + 1 + 2, 1 + 1, 1]);
        assert_eq!(l.end_block, 1 + 1 + 2 + 256);
    }

    #[test]
    fn layout_edges() {
        let one = TreeLayout::new(&params(HashAlgorithm::Sha256, 4096, 1)).unwrap();
        assert!(one.level_start.is_empty());
        assert_eq!(one.end_block, 0);
        // 128 digests fill one block exactly; 129 need a second level.
        let full = TreeLayout::new(&params(HashAlgorithm::Sha256, 4096, 128)).unwrap();
        assert_eq!(full.level_start, [1]);
        assert_eq!(full.end_block, 2);
        let over = TreeLayout::new(&params(HashAlgorithm::Sha256, 4096, 129)).unwrap();
        assert_eq!(over.level_start, [2, 1]);
        assert_eq!(over.end_block, 4);
        // SHA-512 halves the fanout.
        let wide = TreeLayout::new(&params(HashAlgorithm::Sha512, 4096, 65)).unwrap();
        assert_eq!(wide.fanout_bits, 6);
        assert_eq!(wide.level_start, [2, 1]);
    }

    #[test]
    fn the_deepest_tree_still_lays_out() {
        let deepest = params(HashAlgorithm::Sha512, 512, u64::MAX);
        let l = TreeLayout::new(&deepest).unwrap();
        assert_eq!(l.fanout_bits, 3);
        assert_eq!(l.level_start.len(), 22);
    }

    #[test]
    fn a_tree_that_overflows_is_refused() {
        let mut p = params(HashAlgorithm::Sha512, 512, u64::MAX);
        p.hash_start = u64::MAX - 3;
        assert!(matches!(TreeLayout::new(&p), Err(FoldError::Corrupt(_))));
    }
}
