// Copyright 2026 Lamco Development LLC
//
// Licensed under the MIT license <LICENSE-MIT or
// https://opensource.org/licenses/MIT> or the Apache License, Version 2.0.

//! Mounts an image in place and embedded at an offset, with pattern devices for
//! any extra device it lists, and requires identical reads. Covers the offset
//! window, the device table and the 48-bit, metabox and hole paths.
//!
//! Input: 2 bytes of offset (taken modulo 70000), then as for `fuzz_erofs_read`.

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((head, rest)) = data.split_at_checked(2) else {
        return;
    };
    let Some((image, ops)) = lamfold_fuzz::split_image_and_ops(rest) else {
        return;
    };
    let offset = usize::from(u16::from_le_bytes([head[0], head[1]])) % 70_000;
    lamfold_fuzz::erofs_offset_invariance(image, offset, ops);
});
