// Copyright 2026 Lamco Development LLC
//
// Licensed under the MIT license <LICENSE-MIT or
// https://opensource.org/licenses/MIT> or the Apache License, Version 2.0.

//! The verity measurement and the block verifier, over an arbitrary
//! `block_log`, salt, file and block.
//!
//! The first two bytes are the `block_log` and the salt length (its top bit
//! picks SHA-512), the next two
//! are the file length, then come the salt and the file. Whatever follows is
//! offered to the verifier as a block, at every block-aligned offset, and to
//! `over` as the digest it's told to trust.

#![no_main]

use lamfold::{fsverity_digest, HashAlgorithm, MerkleVerifier, Verifier, VerityDigest};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((head, rest)) = data.split_first_chunk::<4>() else {
        return;
    };
    // The top bit of the second byte picks the algorithm; the rest is the salt
    // length, so it still reaches past the 32 bytes fs-verity allows.
    let algorithm = if head[1] & 0x80 == 0 {
        HashAlgorithm::Sha256
    } else {
        HashAlgorithm::Sha512
    };
    let (block_log, salt_len) = (head[0], usize::from(head[1] & 0x7f));
    let file_len = usize::from(u16::from_le_bytes([head[2], head[3]]));
    if rest.len() < salt_len + file_len {
        return;
    }
    let (salt, rest) = rest.split_at(salt_len);
    let (file, block) = rest.split_at(file_len);
    let digest = fsverity_digest(file, algorithm, block_log, salt);
    // A digest from the input builds a verifier only when it's the file's own.
    let claimed = block
        .get(..algorithm.digest_len())
        .and_then(|bytes| VerityDigest::new(algorithm, bytes));
    if let Some(claimed) = claimed {
        let built = MerkleVerifier::over(file, algorithm, block_log, salt, claimed).is_ok();
        assert_eq!(built, digest.as_ref().is_ok_and(|real| *real == claimed));
    }
    let Ok(digest) = digest else {
        return;
    };
    let verifier = MerkleVerifier::over(file, algorithm, block_log, salt, digest).unwrap();
    // One changed byte and the digest no longer covers the file.
    if let Some(at) = file.len().checked_sub(1) {
        let mut tampered = file.to_vec();
        tampered[at / 2] ^= 1;
        assert!(MerkleVerifier::over(&tampered, algorithm, block_log, salt, digest).is_err());
    }
    let block_size = verifier.block_size() as u64;
    for offset in [0, block_size, 2 * block_size, 1, u64::MAX] {
        let _ = verifier.verify_block(0, offset, block);
    }
    // The genuine file verifies block by block.
    for (i, chunk) in file.chunks(verifier.block_size()).enumerate() {
        assert!(verifier
            .verify_block(0, i as u64 * block_size, chunk)
            .is_ok());
    }
});
