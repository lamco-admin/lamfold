//! The verity API validates every parameter up front, and a block verifies
//! only at the length the file gives it.
//!
//! The oracle digests come from `fsverity digest --hash-alg=sha256
//! --block-size=N` (fsverity-utils) over a ramp file (byte `i` is `i % 256`).

#![cfg(feature = "verify")]

use lamfold::{
    fsverity_digest, FoldError, HashAlgorithm, MerkleVerifier, Verifier, VerityDigest,
    DEFAULT_BLOCK_LOG, MAX_BLOCK_LOG, MAX_SALT_LEN, MIN_BLOCK_LOG,
};

fn ramp(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i % 256) as u8).collect()
}

fn hex(d: &lamfold::VerityDigest) -> String {
    format!("{d:x}")
}

fn is_unsupported<T>(r: Result<T, FoldError>) -> bool {
    matches!(r, Err(FoldError::Unsupported(_)))
}

#[test]
fn the_bounds_are_the_kernels() {
    assert_eq!((MIN_BLOCK_LOG, MAX_BLOCK_LOG, MAX_SALT_LEN), (10, 16, 32));
    assert!((MIN_BLOCK_LOG..=MAX_BLOCK_LOG).contains(&DEFAULT_BLOCK_LOG));
}

#[test]
fn every_block_log_boundary_value() {
    let data = ramp(5000);
    for block_log in 0..=255u8 {
        let want_ok = (10..=16).contains(&block_log);
        let digest = fsverity_digest(&data, HashAlgorithm::Sha256, block_log, b"");
        let verifier = verifier_for(&data, block_log, b"");
        assert_eq!(digest.is_ok(), want_ok, "digest at block_log {block_log}");
        assert_eq!(
            verifier.is_ok(),
            want_ok,
            "verifier at block_log {block_log}"
        );
        if !want_ok {
            assert!(is_unsupported(digest), "block_log {block_log}");
            assert!(is_unsupported(verifier), "block_log {block_log}");
        }
    }
    // The values that used to hang, abort or panic.
    for block_log in [0u8, 1, 5, 6, 9, 17, 63, 64, 65, 255] {
        assert!(fsverity_digest(&[1u8; 100], HashAlgorithm::Sha256, block_log, b"").is_err());
        assert!(verifier_for(&[], block_log, b"").is_err());
    }
}

#[test]
fn every_salt_length_boundary_value() {
    let data = ramp(5000);
    for len in [0, 1, 31, 32] {
        let salt = vec![0xab; len];
        assert!(
            fsverity_digest(&data, HashAlgorithm::Sha256, 12, &salt).is_ok(),
            "salt {len}"
        );
        assert!(verifier_for(&data, 12, &salt).is_ok(), "salt {len}");
    }
    for len in [33, 64, 255, 256, 300] {
        let salt = vec![0xab; len];
        assert!(
            is_unsupported(fsverity_digest(&data, HashAlgorithm::Sha256, 12, &salt)),
            "salt {len}"
        );
        assert!(is_unsupported(verifier_for(&data, 12, &salt)), "salt {len}");
    }
}

#[test]
fn matches_the_fsverity_tool_at_every_allowed_block_size() {
    let cases: [(u8, &str, &str); 7] = [
        (
            10,
            "f1eb179ad99d4cee50a672ecf1b118b617c55a124aa217de55cd042e5102b591",
            "1485e2002352cb0b5de7eff1a8cad9f75e822ff93fcfe33b1052edf7c3271361",
        ),
        (
            11,
            "c98aae4cdab8a1de40b45284433f0a35ba2ac1d3b4da26683f98e6d913ecc3a5",
            "6c290a11f17b0390baaef69e37b38e1df9cfe9da109ae3b7779e5bcfe65ec546",
        ),
        (
            12,
            "c618e9f29a00583f67043799d7ff594d53820a4ab41e5975e9de621ad9c3bf01",
            "ad278174378b226ac9840988b67c2bb8dd00486be8c322528e8e70037918bb51",
        ),
        (
            13,
            "7a833320b627bbc48a40243b01ea02c0e65e64825d521c2ffac02318a6999bfc",
            "8926767cc2075e06b804055f8b2f4112ff63ccccef3443ba613142463491f60a",
        ),
        (
            14,
            "ae6bc7b8dd2b092c87530397a7453d57073a83ebf44d1566af34e0a0d9184e56",
            "86b7d824ed57faefd1feb15a5e66fe105c4d648c1043710ea489109a7bb79321",
        ),
        (
            15,
            "e22de490b428325da48e1b7a90d45266ebadff08c516dfafba8ee6c35608d8bc",
            "050bd142ceff623973b8f97b1956c62d4585dcc512e004a0c735b9748ee7c236",
        ),
        (
            16,
            "4275ce01dd49df187b2fb5e1098ac7880480db406f8c3ebe5d52bea1c1a4d947",
            "6e3776ea99581669395d1c432ea528df560cb7c5056f10f0ab13b1d86fe8ee62",
        ),
    ];
    for (block_log, want5000, want70000) in cases {
        let got = fsverity_digest(&ramp(5000), HashAlgorithm::Sha256, block_log, b"").unwrap();
        assert_eq!(hex(&got), want5000, "5000 bytes at block_log {block_log}");
        let got = fsverity_digest(&ramp(70000), HashAlgorithm::Sha256, block_log, b"").unwrap();
        assert_eq!(hex(&got), want70000, "70000 bytes at block_log {block_log}");
    }
    // `--salt=70657070657200` (7 bytes) and a 32-byte `ab` salt, the longest.
    let salted = fsverity_digest(&ramp(5000), HashAlgorithm::Sha256, 12, b"pepper\0").unwrap();
    assert_eq!(
        hex(&salted),
        "4bc47ce5a188f0a3c18cb21b6ba99614e3bf1019843ba90096429ffca96116d3"
    );
    let longest = fsverity_digest(&ramp(70000), HashAlgorithm::Sha256, 10, &[0xab; 32]).unwrap();
    assert_eq!(
        hex(&longest),
        "fb6a2e08d866a8b696ec952f8ecd97d10ee07d4f100d0c52eeaa01829e125a11"
    );
}

fn verifier(data: &[u8]) -> MerkleVerifier {
    verifier_for(data, 12, b"").unwrap()
}

/// A SHA-256 verifier over `data`, anchored to its own digest. Where the
/// parameters are refused there's no digest, and they have to be refused before
/// the one passed here is looked at.
fn verifier_for(data: &[u8], block_log: u8, salt: &[u8]) -> Result<MerkleVerifier, FoldError> {
    let digest = fsverity_digest(data, HashAlgorithm::Sha256, block_log, salt)
        .unwrap_or_else(|_| VerityDigest::new(HashAlgorithm::Sha256, &[0; 32]).unwrap());
    MerkleVerifier::over(data, HashAlgorithm::Sha256, block_log, salt, digest)
}

fn mismatch(r: Result<(), FoldError>) -> bool {
    matches!(r, Err(FoldError::VerifyFailed("block length mismatch")))
}

#[test]
fn a_block_longer_than_the_block_size_is_refused() {
    let data = ramp(3 * 4096);
    let v = verifier(&data);
    for len in [4097, 8192, 1 << 20] {
        assert!(mismatch(v.verify_block(0, 0, &ramp(len))), "{len} bytes");
    }
    // The tail block too: the file ends there.
    assert!(mismatch(v.verify_block(0, 8192, &ramp(4097))));
}

#[test]
fn a_short_block_verifies_only_at_the_end_of_the_file() {
    // 4097 bytes whose last byte is zero: The tail hashes the same zero-padded
    // whether or not the byte is present, which is the gap this closes.
    let mut data = ramp(4097);
    data[4096] = 0;
    let v = verifier(&data);
    assert!(v.verify_block(0, 0, &data[..4096]).is_ok());
    assert!(v.verify_block(0, 4096, &data[4096..]).is_ok());
    assert!(mismatch(v.verify_block(0, 4096, &[])));
    assert!(mismatch(v.verify_block(0, 4096, &[0u8; 2])));
    assert!(mismatch(v.verify_block(0, 4096, &[0u8; 4096])));
    // A short or empty first block is never valid when the file goes on.
    assert!(mismatch(v.verify_block(0, 0, &data[..4095])));
    assert!(mismatch(v.verify_block(0, 0, &[])));

    // 8192 bytes whose second block is zeros after offset 100.
    let mut data = ramp(8192);
    data[4096 + 100..].fill(0);
    let v = verifier(&data);
    assert!(v.verify_block(0, 4096, &data[4096..]).is_ok());
    assert!(mismatch(v.verify_block(0, 4096, &data[4096..4096 + 100])));
    assert!(mismatch(v.verify_block(0, 4096, &[])));
}

#[test]
fn the_last_block_of_an_exact_multiple_is_a_full_block() {
    let data = ramp(2 * 4096);
    let v = verifier(&data);
    assert!(v.verify_block(0, 4096, &data[4096..]).is_ok());
    assert!(mismatch(v.verify_block(0, 4096, &data[4096..8191])));
    assert!(v.verify_block(0, 8192, &[]).is_err());
}

#[test]
fn an_empty_block_is_never_valid_and_an_empty_file_has_no_blocks() {
    let v = verifier(&[]);
    assert_eq!(v.file_len(), 0);
    for offset in [0u64, 4096, 1 << 40] {
        assert!(v.verify_block(0, offset, &[]).is_err(), "offset {offset}");
    }
    let data = ramp(100);
    let v = verifier(&data);
    assert!(v.verify_block(0, 0, &data).is_ok());
    assert!(mismatch(v.verify_block(0, 0, &[])));
    assert!(matches!(
        v.verify_block(0, 4096, &[]),
        Err(FoldError::VerifyFailed("block past Merkle tree"))
    ));
    assert!(matches!(
        v.verify_block(0, u64::MAX - 4095, &[]),
        Err(FoldError::VerifyFailed("block past Merkle tree"))
    ));
}

#[test]
fn every_length_at_every_block_of_a_small_file_is_decided_by_the_rule() {
    // 2.5 blocks of 1 KiB: A block verifies only at its exact genuine length.
    let data = ramp(2560);
    let v = verifier_for(&data, 10, b"").unwrap();
    for (idx, want_len) in [(0usize, 1024usize), (1, 1024), (2, 512)] {
        let offset = (idx * 1024) as u64;
        for len in 0..=2048 {
            let block = &ramp(4096)[..len];
            let genuine = &data[idx * 1024..idx * 1024 + want_len];
            let result = v.verify_block(0, offset, if len == want_len { genuine } else { block });
            assert_eq!(result.is_ok(), len == want_len, "block {idx}, {len} bytes");
        }
    }
}
