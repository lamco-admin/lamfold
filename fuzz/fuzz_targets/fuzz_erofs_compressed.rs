// Copyright 2026 Lamco Development LLC
//
// Licensed under the MIT license <LICENSE-MIT or
// https://opensource.org/licenses/MIT> or the Apache License, Version 2.0.

//! Compares the same reads under three cache sizes. Decoding is deterministic, so a cache
//! that evicts, one that keeps everything and one that keeps only the newest
//! pcluster must return the same bytes. Seeds are the real compressed images.
//!
//! Input: as for `fuzz_erofs_read`.

#![no_main]

use lamfold_erofs::ReadPolicy;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((image, ops)) = lamfold_fuzz::split_image_and_ops(data) else {
        return;
    };
    let none =
        lamfold_fuzz::erofs_read_results(image, ops, ReadPolicy::default().with_cache_bytes(0));
    let some =
        lamfold_fuzz::erofs_read_results(image, ops, ReadPolicy::default().with_cache_bytes(8192));
    let all = lamfold_fuzz::erofs_read_results(
        image,
        ops,
        ReadPolicy::default().with_cache_bytes(64 << 20),
    );
    assert_eq!(none, some, "cache of 0 and of 8 KiB disagree");
    assert_eq!(none, all, "cache of 0 and of 64 MiB disagree");
});
