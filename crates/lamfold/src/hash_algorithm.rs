//! The hash algorithms the verity code speaks, the digest they produce, and the
//! comparison used on digests. Shared by the fs-verity and dm-verity halves.

use core::fmt;

use sha2::{Digest as _, Sha256, Sha512};

/// The longest digest any [`HashAlgorithm`] produces (SHA-512).
pub const MAX_DIGEST_LEN: usize = 64;

/// A hash algorithm for a verity Merkle tree. fs-verity and dm-verity both
/// support these two for a boot-time reader; the kernel's other algorithms
/// (SHA-1, SHA-384, SM3 and so on) are not provided.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum HashAlgorithm {
    /// SHA-256: 32-byte digests, `FS_VERITY_HASH_ALG_SHA256` (1).
    Sha256,
    /// SHA-512: 64-byte digests, `FS_VERITY_HASH_ALG_SHA512` (2).
    Sha512,
}

impl HashAlgorithm {
    /// The digest length in bytes.
    pub const fn digest_len(self) -> usize {
        match self {
            HashAlgorithm::Sha256 => 32,
            HashAlgorithm::Sha512 => 64,
        }
    }

    /// The input block of the hash's compression function, which fs-verity pads
    /// a salt to a multiple of (64 bytes for SHA-256, 128 for SHA-512).
    pub(crate) const fn input_block_len(self) -> usize {
        match self {
            HashAlgorithm::Sha256 => 64,
            HashAlgorithm::Sha512 => 128,
        }
    }

    /// The identifier fs-verity stores in its descriptor
    /// (`include/uapi/linux/fsverity.h`).
    pub(crate) const fn fsverity_id(self) -> u8 {
        match self {
            HashAlgorithm::Sha256 => 1,
            HashAlgorithm::Sha512 => 2,
        }
    }

    /// The name dm-verity and the kernel crypto API use: `"sha256"` or
    /// `"sha512"`.
    pub const fn name(self) -> &'static str {
        match self {
            HashAlgorithm::Sha256 => "sha256",
            HashAlgorithm::Sha512 => "sha512",
        }
    }

    /// The algorithm named `name` (`"sha256"` or `"sha512"`, lowercase, as the
    /// dm-verity superblock and table spell them), or `None` for any other.
    pub fn from_name(name: &[u8]) -> Option<HashAlgorithm> {
        match name {
            b"sha256" => Some(HashAlgorithm::Sha256),
            b"sha512" => Some(HashAlgorithm::Sha512),
            _ => None,
        }
    }
}

/// An incremental hash of either algorithm.
pub(crate) enum Hasher {
    Sha256(Sha256),
    Sha512(Sha512),
}

impl Hasher {
    pub(crate) fn new(algorithm: HashAlgorithm) -> Self {
        match algorithm {
            HashAlgorithm::Sha256 => Hasher::Sha256(Sha256::new()),
            HashAlgorithm::Sha512 => Hasher::Sha512(Sha512::new()),
        }
    }

    pub(crate) fn update(&mut self, data: &[u8]) {
        match self {
            Hasher::Sha256(h) => h.update(data),
            Hasher::Sha512(h) => h.update(data),
        }
    }

    pub(crate) fn finalize(self) -> VerityDigest {
        match self {
            Hasher::Sha256(h) => VerityDigest::from_slice(HashAlgorithm::Sha256, &h.finalize()),
            Hasher::Sha512(h) => VerityDigest::from_slice(HashAlgorithm::Sha512, &h.finalize()),
        }
    }
}

/// A digest and the algorithm that made it: an fs-verity file digest, a Merkle
/// root or one block's hash. Comparing two digests (`==`) takes the same time
/// whatever the bytes are, and digests of different algorithms are never equal.
#[derive(Clone, Copy)]
pub struct VerityDigest {
    algorithm: HashAlgorithm,
    bytes: [u8; MAX_DIGEST_LEN],
}

impl VerityDigest {
    /// A digest from `bytes`, which must be exactly `algorithm.digest_len()`
    /// long: for a trusted root hash that arrived as bytes. Any other length is
    /// `None`.
    pub fn new(algorithm: HashAlgorithm, bytes: &[u8]) -> Option<VerityDigest> {
        (bytes.len() == algorithm.digest_len()).then(|| Self::from_slice(algorithm, bytes))
    }

    /// A digest from lowercase or uppercase hex (`2f1c...`), the form
    /// `veritysetup` and `fsverity` print. `None` for the wrong length or a
    /// character that isn't a hex digit.
    pub fn from_hex(algorithm: HashAlgorithm, hex: &str) -> Option<VerityDigest> {
        let hex = hex.as_bytes();
        if hex.len() != algorithm.digest_len() * 2 {
            return None;
        }
        let mut bytes = [0u8; MAX_DIGEST_LEN];
        let (pairs, _) = hex.as_chunks::<2>();
        for (out, &[hi, lo]) in bytes.iter_mut().zip(pairs) {
            *out = (nibble(hi)? << 4) | nibble(lo)?;
        }
        Some(VerityDigest { algorithm, bytes })
    }

    /// Lengths are checked by the callers; a longer slice is cut.
    pub(crate) fn from_slice(algorithm: HashAlgorithm, bytes: &[u8]) -> Self {
        let mut digest = Self::zero(algorithm);
        for (to, from) in digest.bytes.iter_mut().zip(bytes) {
            *to = *from;
        }
        digest
    }

    /// The all-zero digest, the Merkle root of an empty file.
    pub(crate) fn zero(algorithm: HashAlgorithm) -> Self {
        VerityDigest {
            algorithm,
            bytes: [0; MAX_DIGEST_LEN],
        }
    }

    /// The algorithm that produced the digest.
    pub fn algorithm(&self) -> HashAlgorithm {
        self.algorithm
    }

    /// The digest bytes, `algorithm().digest_len()` of them.
    pub fn as_bytes(&self) -> &[u8] {
        self.bytes
            .get(..self.algorithm.digest_len())
            .unwrap_or_default()
    }
}

fn nibble(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

/// Compare two byte strings in time that depends on their length and not on
/// where they differ. The lengths aren't secret, and neither are the digests
/// this crate compares (hashes of public media against a trusted root), so this
/// is a precaution and a habit more than a defense: `black_box` keeps the
/// compiler from turning the loop back into an early exit.
pub(crate) fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let diff = a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y));
    core::hint::black_box(diff) == 0
}

impl PartialEq for VerityDigest {
    fn eq(&self, other: &Self) -> bool {
        self.algorithm == other.algorithm && ct_eq(self.as_bytes(), other.as_bytes())
    }
}

impl Eq for VerityDigest {}

impl AsRef<[u8]> for VerityDigest {
    fn as_ref(&self) -> &[u8] {
        self.as_bytes()
    }
}

impl fmt::LowerHex for VerityDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.as_bytes()
            .iter()
            .try_for_each(|b| write!(f, "{b:02x}"))
    }
}

impl fmt::Debug for VerityDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "VerityDigest({}:{:x})", self.algorithm.name(), self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ct_eq_agrees_with_eq() {
        assert!(ct_eq(b"", b""));
        assert!(ct_eq(b"abc", b"abc"));
        assert!(!ct_eq(b"abc", b"abd"));
        assert!(!ct_eq(b"abc", b"abcd"));
        assert!(!ct_eq(b"\x01abc", b"abc"));
        for i in 0..32 {
            let mut other = [7u8; 32];
            other[i] ^= 0x80;
            assert!(!ct_eq(&[7u8; 32], &other), "byte {i}");
        }
    }

    #[test]
    fn hex_round_trips_and_refuses_bad_input() {
        let hex = "00ff10abcdef0123456789ABCDEF00ff10abcdef0123456789abcdef00112233";
        let d = VerityDigest::from_hex(HashAlgorithm::Sha256, hex).unwrap();
        assert_eq!(alloc::format!("{d:x}"), hex.to_ascii_lowercase());
        assert!(VerityDigest::from_hex(HashAlgorithm::Sha512, hex).is_none());
        assert!(VerityDigest::from_hex(HashAlgorithm::Sha256, &hex[1..]).is_none());
        assert!(VerityDigest::from_hex(HashAlgorithm::Sha256, &hex.replace('f', "g")).is_none());
        assert!(VerityDigest::new(HashAlgorithm::Sha256, &[0u8; 31]).is_none());
        assert!(VerityDigest::new(HashAlgorithm::Sha512, &[0u8; 64]).is_some());
    }

    #[test]
    fn digests_of_different_algorithms_differ() {
        let a = VerityDigest::zero(HashAlgorithm::Sha256);
        let b = VerityDigest::zero(HashAlgorithm::Sha512);
        assert_ne!(a, b);
        assert_eq!(a, VerityDigest::zero(HashAlgorithm::Sha256));
        assert_eq!(a.as_bytes().len(), 32);
        assert_eq!(b.as_bytes().len(), 64);
    }
}
