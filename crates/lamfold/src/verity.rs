//! The shepherd's native fs-verity Merkle (SHA-256 and SHA-512) — `no_std` +
//! `alloc`.
//!
//! This is the integrity differentiator (`the lamfold design spec` §7): turn a read-only
//! reader into a *trusted* one. fs-verity is the per-file Merkle measurement
//! that composefs uses to content-address blobs and that dm-verity generalises
//! to a whole image. Rather than depend on the `fs-verity` crate (only partial
//! `no_std`), the shepherd carries a thin native Merkle over RustCrypto `sha2`
//! — the open question (`the lamfold design spec` §11 #5), resolved toward
//! native so it builds in the UEFI target unchanged.
//!
//! Two primitives:
//!
//! * [`fsverity_digest`] — the file *measurement*: byte-identical to
//!   `fsverity digest` (validated against the real tool as an oracle, for both
//!   algorithms and every block size). This is the trust anchor composefs/bootc
//!   sign.
//! * [`MerkleVerifier`] — a [`Verifier`] built over content that matches a
//!   digest the caller trusts; its [`Verifier::verify_block`] checks each
//!   materialised data block against that content's leaf layer as a frontend
//!   reads, refusing tampered media.
//!
//! The fs-verity Merkle algorithm is the published format (kernel
//! `Documentation/filesystems/fsverity.rst`, "File digest computation"), not GPL
//! driver code — implemented from the spec and confirmed against the userspace
//! tool's output. dm-verity's tree, which differs in its salt and padding rules,
//! is in the `dm_verity` module.

use alloc::vec::Vec;

use crate::error::{FoldError, Result};
use crate::frontend::NodeId;
use crate::hash_algorithm::{ct_eq, HashAlgorithm, Hasher, VerityDigest};
use crate::verify::Verifier;

/// fs-verity's default block size is 4 KiB (`log2 = 12`).
pub const DEFAULT_BLOCK_LOG: u8 = 12;

/// The least `block_log` accepted: 1 KiB blocks. The kernel rejects a Merkle
/// tree block size under 1024 bytes (`log_blocksize < 10` in
/// `fs/verity/open.c`), and a measurement over smaller blocks isn't an
/// fs-verity measurement. (dm-verity takes blocks down to the device's logical
/// block size, 512 bytes, and has its own range.)
pub const MIN_BLOCK_LOG: u8 = 10;

/// The most `block_log` accepted: 64 KiB blocks. The kernel limits the block
/// size to the page size (`log_blocksize > PAGE_SHIFT`), and 64 KiB is the
/// largest page size Linux supports.
pub const MAX_BLOCK_LOG: u8 = 16;

/// The longest salt fs-verity takes (`FS_VERITY_MAX_SALT_SIZE`); the
/// descriptor's salt field is 32 bytes.
pub const MAX_SALT_LEN: usize = 32;

/// Refuse a `block_log` outside [`MIN_BLOCK_LOG`]..=[`MAX_BLOCK_LOG`] and a salt
/// over [`MAX_SALT_LEN`] bytes, returning the block size.
fn checked_params(block_log: u8, salt: &[u8]) -> Result<usize> {
    if !(MIN_BLOCK_LOG..=MAX_BLOCK_LOG).contains(&block_log) {
        return Err(FoldError::Unsupported("verity block_log out of range"));
    }
    if salt.len() > MAX_SALT_LEN {
        return Err(FoldError::Unsupported("verity salt over 32 bytes"));
    }
    Ok(1usize << block_log)
}

/// Compute the fs-verity file digest ("measurement") of `data` with `algorithm`,
/// the given `block_log` (log2 of the block size, e.g. 12 for 4 KiB), and an
/// optional `salt`. Byte-identical to
/// `fsverity digest --hash-alg=<algorithm> --block-size=<1 << block_log>`.
///
/// The digest is the hash of the fs-verity descriptor, which holds the
/// algorithm's id, the block size, the file size, the Merkle root and the salt,
/// so the same data under two algorithms or block sizes has unrelated digests.
///
/// `block_log` must be in [`MIN_BLOCK_LOG`]..=[`MAX_BLOCK_LOG`] and `salt` at
/// most [`MAX_SALT_LEN`] bytes; anything else is [`FoldError::Unsupported`]
/// rather than a hang, an abort or a measurement the kernel would refuse.
pub fn fsverity_digest(
    data: &[u8],
    algorithm: HashAlgorithm,
    block_log: u8,
    salt: &[u8],
) -> Result<VerityDigest> {
    let bs = checked_params(block_log, salt)?;
    let root = merkle_root(data, algorithm, bs, &padded_salt(algorithm, salt));

    // struct fsverity_descriptor (256 bytes), then the hash over it.
    let mut desc = [0u8; 256];
    desc[0] = 1; // version
    desc[1] = algorithm.fsverity_id();
    desc[2] = block_log;
    desc[3] = salt.len() as u8; // at most 32, checked above
                                // [4..8] reserved (was sig_size) = 0
    desc[8..16].copy_from_slice(&(data.len() as u64).to_le_bytes());
    // root_hash is a 64-byte field; a SHA-256 root leaves the high 32 zero.
    desc[16..16 + root.as_bytes().len()].copy_from_slice(root.as_bytes());
    desc[80..80 + salt.len()].copy_from_slice(salt); // salt field (32 B)
                                                     // [112..256] reserved = 0
    let mut hasher = Hasher::new(algorithm);
    hasher.update(&desc);
    Ok(hasher.finalize())
}

/// fs-verity pads the salt to a multiple of the hash's input block (64 B for
/// SHA-256, 128 B for SHA-512) and prepends it to every hashed block. No salt ⇒
/// no prefix. (`fsverity.rst`, "Merkle tree".)
fn padded_salt(algorithm: HashAlgorithm, salt: &[u8]) -> Vec<u8> {
    if salt.is_empty() {
        return Vec::new();
    }
    let mut v = salt.to_vec();
    let rem = v.len() % algorithm.input_block_len();
    if rem != 0 {
        v.resize(v.len() + (algorithm.input_block_len() - rem), 0);
    }
    v
}

/// Hash one block: `salt_prefix || block`, zero-padded up to the block size.
fn hash_block(
    algorithm: HashAlgorithm,
    salt_prefix: &[u8],
    block: &[u8],
    bs: usize,
) -> VerityDigest {
    let mut h = Hasher::new(algorithm);
    h.update(salt_prefix);
    h.update(block);
    let mut pad = bs.saturating_sub(block.len());
    let zeros = [0u8; 64];
    while pad > 0 {
        let n = core::cmp::min(pad, zeros.len());
        h.update(&zeros[..n]);
        pad -= n;
    }
    h.finalize()
}

/// One Merkle level: the digests of `data`'s blocks, side by side.
fn hash_level(algorithm: HashAlgorithm, salt_prefix: &[u8], data: &[u8], bs: usize) -> Vec<u8> {
    let mut next = Vec::with_capacity(data.len().div_ceil(bs) * algorithm.digest_len());
    for block in data.chunks(bs) {
        next.extend_from_slice(hash_block(algorithm, salt_prefix, block, bs).as_bytes());
    }
    next
}

/// The fs-verity Merkle root: hash the data into block digests, pack them into
/// blocks, and hash level-by-level until a single block remains. An empty file
/// has an all-zero root by definition.
fn merkle_root(
    data: &[u8],
    algorithm: HashAlgorithm,
    bs: usize,
    salt_prefix: &[u8],
) -> VerityDigest {
    if data.is_empty() {
        return VerityDigest::zero(algorithm);
    }
    if data.len() <= bs {
        return hash_block(algorithm, salt_prefix, data, bs);
    }
    let mut level = hash_level(algorithm, salt_prefix, data, bs);
    while level.len() > bs {
        level = hash_level(algorithm, salt_prefix, &level, bs);
    }
    hash_block(algorithm, salt_prefix, &level, bs)
}

/// A [`Verifier`] over a single file's content (the dm-verity/composefs
/// block-level model). Holds the leaf-hash layer of content that matched a
/// trusted digest, the file's length and the fs-verity measurement;
/// [`Verifier::verify_block`] recomputes each block's hash as it is read and
/// refuses any mismatch, so tampered media fails the read instead of being
/// trusted.
///
/// The verifier is for one file: The `node` a frontend passes to `verify_block`
/// is ignored, so a shared verifier checks every node against this file's
/// leaves.
pub struct MerkleVerifier {
    algorithm: HashAlgorithm,
    block_size: usize,
    salt_prefix: Vec<u8>,
    /// The leaf digests, `algorithm.digest_len()` bytes each, in file order.
    leaves: Vec<u8>,
    file_len: u64,
    measurement: VerityDigest,
}

impl MerkleVerifier {
    /// Build a verifier over `data`, if its fs-verity measurement under
    /// `algorithm`, `block_log` and `salt` is `trusted`. Anything else is
    /// [`FoldError::VerifyFailed`] (`"fs-verity measurement mismatch"`), so
    /// content that was never genuine can't become the reference.
    /// `block_log` and `salt` are bounded as for [`fsverity_digest`].
    ///
    /// `trusted` is the whole of the trust. It has to come from somewhere an
    /// attacker who can write the medium can't: A signed kernel command line, a
    /// signed manifest or image whose signature the caller has checked, or a
    /// constant in the caller's own signed binary. A digest read from the same
    /// disk as `data` anchors nothing, since whoever changes one changes both.
    /// [`VerityDigest::from_hex`] parses the form `fsverity digest` prints.
    pub fn over(
        data: &[u8],
        algorithm: HashAlgorithm,
        block_log: u8,
        salt: &[u8],
        trusted: VerityDigest,
    ) -> Result<Self> {
        let block_size = checked_params(block_log, salt)?;
        let measurement = fsverity_digest(data, algorithm, block_log, salt)?;
        // Equality of two digests takes the same time whatever their bytes are.
        if measurement != trusted {
            return Err(FoldError::VerifyFailed("fs-verity measurement mismatch"));
        }
        let salt_prefix = padded_salt(algorithm, salt);
        let leaves = hash_level(algorithm, &salt_prefix, data, block_size);
        Ok(Self {
            algorithm,
            block_size,
            salt_prefix,
            leaves,
            file_len: data.len() as u64,
            measurement,
        })
    }

    /// The fs-verity measurement, equal to the digest the verifier was built
    /// with.
    pub fn measurement(&self) -> VerityDigest {
        self.measurement
    }

    /// The hash algorithm the verifier uses.
    pub fn algorithm(&self) -> HashAlgorithm {
        self.algorithm
    }

    /// The Merkle block size this verifier checks against.
    pub fn block_size(&self) -> usize {
        self.block_size
    }

    /// The length of the file the verifier was built over.
    pub fn file_len(&self) -> u64 {
        self.file_len
    }
}

impl Verifier for MerkleVerifier {
    /// `data` is the block at `offset`, which must be block-aligned. Its length
    /// must be exactly the file's: a full block, or, only for the last block of
    /// the file, the bytes up to the end of the file. fs-verity hashes that last
    /// block zero-padded, so a shorter or empty block would otherwise verify
    /// whenever the missing tail was zeros.
    fn verify_block(&self, _node: NodeId, offset: u64, data: &[u8]) -> Result<()> {
        if !offset.is_multiple_of(self.block_size as u64) {
            return Err(FoldError::VerifyFailed("unaligned verify offset"));
        }
        let dlen = self.algorithm.digest_len();
        let want = usize::try_from(offset / self.block_size as u64)
            .ok()
            .and_then(|idx| idx.checked_mul(dlen))
            .and_then(|start| self.leaves.get(start..start.checked_add(dlen)?))
            .ok_or(FoldError::VerifyFailed("block past Merkle tree"))?;
        // A leaf exists, so `offset` is inside the file and `left` is at least 1.
        let left = self.file_len - offset;
        if data.len() as u64 != left.min(self.block_size as u64) {
            return Err(FoldError::VerifyFailed("block length mismatch"));
        }
        let got = hash_block(self.algorithm, &self.salt_prefix, data, self.block_size);
        if ct_eq(got.as_bytes(), want) {
            Ok(())
        } else {
            Err(FoldError::VerifyFailed("block hash mismatch"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i % 256) as u8).collect()
    }

    /// Oracle values captured from the real `fsverity digest` tool (SHA-256,
    /// 4 KiB blocks, no salt) — see lamfold-erofs fixture generation.
    #[test]
    fn matches_fsverity_oracle() {
        let cases: [(usize, &str); 5] = [
            (
                0,
                "3d248ca542a24fc62d1c43b916eae5016878e2533c88238480b26128a1f1af95",
            ),
            (
                100,
                "9f37bd4e8c0d50d81d76ec71e6cccc6696f4a196e730c8b2019deaa103a6350a",
            ),
            (
                4096,
                "15a0095100272ab90a2209e97f8a2c54dff6f84d2b29524f95d92fe23b6ef25b",
            ),
            (
                4097,
                "eaf219cbd8f40c7424e41b1034906a8d70b7a9ae42f0eca54393b965866f5932",
            ),
            (
                528384,
                "c9263d6ca4271250c808937ec888e17b08546dc97634f6e98f30b3436ac2e3da",
            ),
        ];
        for (n, want) in cases {
            let got =
                fsverity_digest(&ramp(n), HashAlgorithm::Sha256, DEFAULT_BLOCK_LOG, b"").unwrap();
            assert_eq!(alloc::format!("{got:x}"), want, "size {n}");
        }
    }

    #[test]
    fn verifier_accepts_good_blocks_and_rejects_tampered() {
        let data = ramp(4097); // two blocks: a full block + a 1-byte tail
        let digest = fsverity_digest(&data, HashAlgorithm::Sha256, DEFAULT_BLOCK_LOG, b"").unwrap();
        let v = MerkleVerifier::over(&data, HashAlgorithm::Sha256, DEFAULT_BLOCK_LOG, b"", digest)
            .unwrap();
        assert_eq!(v.measurement(), digest);
        // Genuine blocks verify.
        assert!(v.verify_block(7, 0, &data[..4096]).is_ok());
        assert!(v.verify_block(7, 4096, &data[4096..]).is_ok());
        // A flipped byte is refused.
        let mut bad = data[..4096].to_vec();
        bad[10] ^= 0x01;
        assert!(matches!(
            v.verify_block(7, 0, &bad),
            Err(FoldError::VerifyFailed(_))
        ));
        // Unaligned / out-of-range offsets are refused.
        assert!(v.verify_block(7, 1, &data[..10]).is_err());
        assert!(v.verify_block(7, 8192, &[0u8; 1]).is_err());
    }

    #[test]
    fn salt_changes_the_measurement() {
        let data = ramp(5000);
        let plain = fsverity_digest(&data, HashAlgorithm::Sha256, DEFAULT_BLOCK_LOG, b"").unwrap();
        let salted =
            fsverity_digest(&data, HashAlgorithm::Sha256, DEFAULT_BLOCK_LOG, b"pepper").unwrap();
        assert_ne!(plain, salted);
    }
}
