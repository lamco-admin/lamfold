// Copyright 2026 Lamco Development LLC
//
// Licensed under the MIT license <LICENSE-MIT or
// https://opensource.org/licenses/MIT> or the Apache License, Version 2.0.

//! LZ4 with an external dictionary, the form EROFS compressed clusters use.

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((header, rest)) = data.split_first_chunk::<4>() else {
        return;
    };
    let expected_len = usize::from(u16::from_le_bytes([header[0], header[1]]));
    let dict_len = usize::from(u16::from_le_bytes([header[2], header[3]])).min(rest.len());
    let (dict, input) = rest.split_at(dict_len);
    let _ = lamfold::lz4_block_with_dict(input, expected_len, dict);
});
