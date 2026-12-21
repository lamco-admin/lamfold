//! The shepherd, end to end: read EROFS file data through the frontend with a
//! `MerkleVerifier` in the `SubstrateCtx`. Genuine media verifies; a single
//! flipped byte on the medium is refused with `VerifyFailed` before any data is
//! surfaced. This is the integrity differentiator (`the lamfold design spec` §7) exercised
//! across the real L2↔L3 seam.

#![cfg(feature = "verity")]

#[macro_use]
#[path = "support/fixture.rs"]
mod fixture;

use lamfold::{
    fsverity_digest, FoldError, FoldFrontend, HashAlgorithm, MerkleVerifier, SliceSource,
    SubstrateCtx, DEFAULT_BLOCK_LOG,
};
use lamfold_erofs::Erofs;

fn img() -> &'static [u8] {
    fixture!("erofs.img")
}

fn big_content() -> Vec<u8> {
    (0..300_000).map(|i| (i % 256) as u8).collect()
}

#[test]
fn shepherd_passes_genuine_and_refuses_tampered() {
    let genuine = big_content();
    // In a boot chain the digest comes from a signed source, never from the
    // image it checks; here it's computed from content the test made itself.
    let trusted = fsverity_digest(&genuine, HashAlgorithm::Sha256, DEFAULT_BLOCK_LOG, b"").unwrap();
    let verifier = MerkleVerifier::over(
        &genuine,
        HashAlgorithm::Sha256,
        DEFAULT_BLOCK_LOG,
        b"",
        trusted,
    )
    .unwrap();
    assert_ne!(verifier.measurement().as_bytes(), [0u8; 32]);

    // Genuine image: every one of big.dat's 74 blocks verifies as it is read.
    let mut cx = SubstrateCtx {
        verifier: &verifier,
    };
    let mut fs = Erofs::open(SliceSource::new(img()), &mut cx).unwrap();
    let root = fs.root();
    let big = fs.lookup(root, "big.dat", &mut cx).unwrap().unwrap();
    let mut buf = vec![0u8; 300_000];
    assert_eq!(fs.read_at(big, 0, &mut buf, &mut cx).unwrap(), 300_000);
    assert_eq!(buf, genuine);

    // Tamper the medium: flip one byte inside big.dat's first full data block
    // (full blocks live at byte 4096 — raw_blkaddr 1).
    let mut tampered = img().to_vec();
    tampered[4096 + 100] ^= 0x01;

    let mut cx2 = SubstrateCtx {
        verifier: &verifier,
    };
    let mut fs2 = Erofs::open(SliceSource::new(&tampered), &mut cx2).unwrap();
    let root2 = fs2.root();
    let big2 = fs2.lookup(root2, "big.dat", &mut cx2).unwrap().unwrap();
    let mut buf2 = vec![0u8; 300_000];
    let err = fs2.read_at(big2, 0, &mut buf2, &mut cx2).unwrap_err();
    assert!(matches!(err, FoldError::VerifyFailed(_)), "got {err:?}");
}
