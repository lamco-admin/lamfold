// Copyright 2026 Lamco Development LLC
//
// Licensed under the MIT license <LICENSE-MIT or
// https://opensource.org/licenses/MIT> or the Apache License, Version 2.0.

//! Runs the policy switches. A tighter policy may refuse a read the default policy
//! allows, but must never change what a read returns: Whatever it does return
//! equals the default policy's bytes.
//!
//! Input: 7 bytes of policy (flags, cache bytes, decode budget, directory
//! cap), then as for `fuzz_erofs_read`.

#![no_main]

use lamfold_erofs::ReadPolicy;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((head, rest)) = data.split_at_checked(7) else {
        return;
    };
    let Some((image, ops)) = lamfold_fuzz::split_image_and_ops(rest) else {
        return;
    };
    let flags = head[0];
    let mut algorithms = lamfold_erofs::AlgorithmSet::none();
    for (bit, alg) in [
        lamfold_erofs::CompressionAlgorithm::Lz4,
        lamfold_erofs::CompressionAlgorithm::Lzma,
        lamfold_erofs::CompressionAlgorithm::Deflate,
        lamfold_erofs::CompressionAlgorithm::Zstd,
    ]
    .into_iter()
    .enumerate()
    {
        if flags >> (bit + 1) & 1 != 0 {
            algorithms = algorithms.with(alg);
        }
    }
    let tight = ReadPolicy::default()
        .with_allow_compressed(flags & 1 != 0)
        .with_allowed_algorithms(algorithms)
        .with_cache_bytes(usize::from(u16::from_le_bytes([head[1], head[2]])))
        .with_max_decoded_bytes_per_call(u64::from(u16::from_le_bytes([head[3], head[4]])) * 64)
        .with_max_dir_entries(usize::from(u16::from_le_bytes([head[5], head[6]])));
    let tight = lamfold_fuzz::erofs_read_results(image, ops, tight);
    let loose = lamfold_fuzz::erofs_read_results(image, ops, ReadPolicy::default());
    // A tighter directory cap can hide files, so compare only the reads that
    // landed on the same node and offset in both runs.
    for (t, l) in tight.iter().zip(&loose) {
        if let (Some(tb), Some(lb)) = (&t.2, &l.2) {
            if t.0 == l.0 && t.1 == l.1 {
                assert_eq!(tb, lb, "a policy changed the bytes of a read");
            }
        }
    }
});
