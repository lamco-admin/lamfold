//! `fsverity_digest` against the digests the real `fsverity digest` tool (fsverity-utils
//! 1.6) printed, for SHA-256 and SHA-512, every block size from 1 KiB to 64 KiB, three
//! salts, and files of 0 bytes, 1 byte, one block, one block plus one, three
//! blocks and a bit, a large file (a tree of three levels at 1 KiB blocks) and a
//! sparse one.
//!
//! `fixtures/gen-fsverity-oracle.py` writes the table; `pattern` here must stay
//! in step with it.
#![cfg(feature = "verify")]

use lamfold::{fsverity_digest, FoldError, HashAlgorithm, MerkleVerifier, Verifier, VerityDigest};

const ORACLE: &str = include_str!("fixtures/fsverity-oracle.txt");

fn pattern(kind: &str, bs: usize) -> Vec<u8> {
    let ramp = |n: usize| -> Vec<u8> { (0..n).map(|i| ((i * 7 + 3) & 0xff) as u8).collect() };
    match kind {
        "empty" => Vec::new(),
        "one" => vec![0x5a],
        "block" => ramp(bs),
        "blockplus1" => ramp(bs + 1),
        "three" => ramp(3 * bs + 17),
        "large" => {
            let mut x: u32 = 12345;
            (0..300_001)
                .map(|_| {
                    x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                    ((x >> 16) & 0xff) as u8
                })
                .collect()
        }
        "sparse" => {
            let mut v = vec![0u8; 262_145];
            for pos in [0, 1023, 1024, 4095, 4096, 65535, 65536, 262_144] {
                v[pos] = 0xa5;
            }
            v
        }
        other => panic!("unknown kind {other}"),
    }
}

fn parse_salt(hex: &str) -> Vec<u8> {
    if hex == "-" {
        return Vec::new();
    }
    (0..hex.len() / 2)
        .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap())
        .collect()
}

struct Case {
    algorithm: HashAlgorithm,
    block_size: usize,
    kind: &'static str,
    salt: Vec<u8>,
    want: VerityDigest,
}

fn cases() -> Vec<Case> {
    ORACLE
        .lines()
        .map(|line| {
            let f: Vec<&str> = line.split(' ').collect();
            let algorithm = match f[0] {
                "sha256" => HashAlgorithm::Sha256,
                "sha512" => HashAlgorithm::Sha512,
                other => panic!("algorithm {other}"),
            };
            let kind = [
                "empty",
                "one",
                "block",
                "blockplus1",
                "three",
                "large",
                "sparse",
            ]
            .into_iter()
            .find(|k| *k == f[2])
            .unwrap();
            Case {
                algorithm,
                block_size: f[1].parse().unwrap(),
                kind,
                salt: parse_salt(f[3]),
                want: VerityDigest::from_hex(algorithm, f[4]).unwrap(),
            }
        })
        .collect()
}

#[test]
fn the_table_covers_what_it_claims() {
    let all = cases();
    assert_eq!(all.len(), 2 * 7 * 7 * 3);
    assert!(all
        .iter()
        .any(|c| c.algorithm == HashAlgorithm::Sha512 && c.block_size == 1024));
}

#[test]
fn every_digest_matches_the_fsverity_tool() {
    for c in cases() {
        let data = pattern(c.kind, c.block_size);
        let block_log = c.block_size.trailing_zeros() as u8;
        let got = fsverity_digest(&data, c.algorithm, block_log, &c.salt).unwrap();
        assert_eq!(
            got, c.want,
            "{:?} bs {} {} salt {:02x?}",
            c.algorithm, c.block_size, c.kind, c.salt
        );
    }
}

/// The verifier's measurement is the digest, and every block of the genuine
/// file verifies under both algorithms while a flipped bit in any block fails.
#[test]
fn the_verifier_agrees_with_the_digest_and_catches_a_flipped_bit() {
    for algorithm in [HashAlgorithm::Sha256, HashAlgorithm::Sha512] {
        for (kind, block_log) in [("three", 10u8), ("large", 12), ("sparse", 16)] {
            let bs = 1usize << block_log;
            let data = pattern(kind, bs);
            let v = MerkleVerifier::over(&data, algorithm, block_log, b"salt").unwrap();
            assert_eq!(v.algorithm(), algorithm);
            assert_eq!(
                v.measurement(),
                fsverity_digest(&data, algorithm, block_log, b"salt").unwrap()
            );
            for (i, block) in data.chunks(bs).enumerate() {
                let offset = (i * bs) as u64;
                v.verify_block(0, offset, block).unwrap();
                let mut bad = block.to_vec();
                bad[block.len() / 2] ^= 0x04;
                assert!(
                    matches!(
                        v.verify_block(0, offset, &bad),
                        Err(FoldError::VerifyFailed(_))
                    ),
                    "{algorithm:?} {kind} block {i}"
                );
            }
        }
    }
}

#[test]
fn the_algorithm_is_part_of_the_digest() {
    let data = pattern("three", 4096);
    let a = fsverity_digest(&data, HashAlgorithm::Sha256, 12, b"").unwrap();
    let b = fsverity_digest(&data, HashAlgorithm::Sha512, 12, b"").unwrap();
    assert_ne!(a, b);
    assert_eq!(a.as_bytes().len(), 32);
    assert_eq!(b.as_bytes().len(), 64);
    assert_eq!(a.algorithm(), HashAlgorithm::Sha256);
}
