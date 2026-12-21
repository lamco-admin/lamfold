//! A `MerkleVerifier` is built only for content that matches a digest the
//! caller already trusts.

#![cfg(feature = "verify")]

use lamfold::{fsverity_digest, FoldError, HashAlgorithm, MerkleVerifier, Verifier, VerityDigest};

/// `fsverity digest` (SHA-256, 4 KiB blocks, no salt) of `ramp(4097)`.
const TOOL_DIGEST: &str = "eaf219cbd8f40c7424e41b1034906a8d70b7a9ae42f0eca54393b965866f5932";

fn ramp(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i % 256) as u8).collect()
}

fn trusted() -> VerityDigest {
    VerityDigest::from_hex(HashAlgorithm::Sha256, TOOL_DIGEST).unwrap()
}

fn refused(data: &[u8], block_log: u8, salt: &[u8], digest: VerityDigest) -> bool {
    matches!(
        MerkleVerifier::over(data, HashAlgorithm::Sha256, block_log, salt, digest),
        Err(FoldError::VerifyFailed("fs-verity measurement mismatch"))
    )
}

#[test]
fn the_trusted_digest_builds_a_verifier_that_checks_blocks() {
    let data = ramp(4097);
    let v = MerkleVerifier::over(&data, HashAlgorithm::Sha256, 12, b"", trusted()).unwrap();
    assert_eq!(v.measurement(), trusted());
    v.verify_block(0, 0, &data[..4096]).unwrap();
    v.verify_block(0, 4096, &data[4096..]).unwrap();
    let mut bad = data[..4096].to_vec();
    bad[10] ^= 1;
    assert!(v.verify_block(0, 0, &bad).is_err());
}

#[test]
fn a_tampered_copy_is_refused_at_construction() {
    let data = ramp(4097);
    for at in [0, 10, 4095, 4096] {
        let mut bad = data.clone();
        bad[at] ^= 1;
        assert!(refused(&bad, 12, b"", trusted()), "flip at {at}");
    }
    assert!(refused(&data[..4096], 12, b"", trusted()), "cut short");
    let mut longer = data.clone();
    longer.push(0);
    assert!(refused(&longer, 12, b"", trusted()), "a zero appended");
    assert!(refused(&[], 12, b"", trusted()), "emptied");
}

#[test]
fn a_digest_made_any_other_way_is_refused() {
    let data = ramp(4097);
    // Another algorithm's digest of the very same bytes.
    let sha512 = fsverity_digest(&data, HashAlgorithm::Sha512, 12, b"").unwrap();
    assert!(refused(&data, 12, b"", sha512));
    // Another block size, another salt.
    assert!(refused(&data, 10, b"", trusted()));
    assert!(refused(&data, 12, b"salt", trusted()));
    // A digest of the wrong length can't be made at all, so none reaches the
    // verifier: Cut short, or a SHA-512 one labeled SHA-256.
    let bytes = trusted();
    assert!(VerityDigest::new(HashAlgorithm::Sha256, &bytes.as_bytes()[..31]).is_none());
    assert!(VerityDigest::new(HashAlgorithm::Sha256, sha512.as_bytes()).is_none());
    assert!(VerityDigest::from_hex(HashAlgorithm::Sha256, &TOOL_DIGEST[..62]).is_none());
    // One bit off in the digest itself.
    let mut off = bytes.as_bytes().to_vec();
    off[31] ^= 1;
    let off = VerityDigest::new(HashAlgorithm::Sha256, &off).unwrap();
    assert!(refused(&data, 12, b"", off));
}
