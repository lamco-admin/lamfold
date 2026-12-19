// Copyright 2026 Lamco Development LLC
//
// Licensed under the MIT license <LICENSE-MIT or
// https://opensource.org/licenses/MIT> or the Apache License, Version 2.0.

//! Mounts arbitrary bytes as iso and walks the volume.

#![no_main]

use lamfold::SliceSource;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    lamfold_fuzz::mount_and_walk::<lamfold_iso::Iso9660<SliceSource<'_>>>(data);
});
