// Copyright 2026 Lamco Development LLC
//
// Licensed under the MIT license <LICENSE-MIT or
// https://opensource.org/licenses/MIT> or the Apache License, Version 2.0.

//! EROFS MicroLZMA, which takes the LZMA properties byte and window size from
//! the volume and so needs its own entry point.

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((header, span)) = data.split_first_chunk::<7>() else {
        return;
    };
    let props = header[0];
    let dict_size = u32::from_le_bytes([header[1], header[2], header[3], header[4]]);
    let expected_len = usize::from(u16::from_le_bytes([header[5], header[6]]));
    let _ = lamfold::microlzma_block_decode(span, props, dict_size, expected_len);
    // A span whose first byte disagrees with `props` is refused at once, so give
    // the decoder one that agrees, or it's hardly ever reached.
    let mut agreeing = span.to_vec();
    if let Some(first) = agreeing.first_mut() {
        *first = !props;
    }
    let _ = lamfold::microlzma_block_decode(&agreeing, props, dict_size, expected_len);
});
