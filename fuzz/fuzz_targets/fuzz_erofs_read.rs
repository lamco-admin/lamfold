// Copyright 2026 Lamco Development LLC
//
// Licensed under the MIT license <LICENSE-MIT or
// https://opensource.org/licenses/MIT> or the Apache License, Version 2.0.

//! Reads file contents at arbitrary offsets and lengths, with a cache small enough to evict.
//!
//! Input: a 4-byte image length, the image, then 12 bytes per read (file pick,
//! offset kind, offset, length). The same reads twice must agree.

#![no_main]

use lamfold_erofs::ReadPolicy;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((image, ops)) = lamfold_fuzz::split_image_and_ops(data) else {
        return;
    };
    let small = || ReadPolicy::default().with_cache_bytes(4096);
    let first = lamfold_fuzz::erofs_read_results(image, ops, small());
    let second = lamfold_fuzz::erofs_read_results(image, ops, small());
    assert_eq!(first, second, "the same reads gave different results");
});
