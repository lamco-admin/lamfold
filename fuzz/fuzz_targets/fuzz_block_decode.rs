// Copyright 2026 Lamco Development LLC
//
// Licensed under the MIT license <LICENSE-MIT or
// https://opensource.org/licenses/MIT> or the Apache License, Version 2.0.

//! Every block codec with an arbitrary declared output size.
//!
//! Byte 0 picks the codec, byte 1 bit 0 scales the declared size so the 16 MiB
//! decompression-bomb cap is reached as often as a small, plausible size.

#![no_main]

use lamfold::Codec;
use libfuzzer_sys::fuzz_target;

const CODECS: [Codec; 6] = [
    Codec::Deflate,
    Codec::Zlib,
    Codec::Lz4,
    Codec::Xz,
    Codec::Zstd,
    Codec::Lzo,
];

fuzz_target!(|data: &[u8]| {
    let Some((header, input)) = data.split_first_chunk::<4>() else {
        return;
    };
    let codec = CODECS[usize::from(header[0]) % CODECS.len()];
    let declared = usize::from(u16::from_le_bytes([header[2], header[3]]));
    let expected_len = if header[1] & 1 == 1 { declared << 10 } else { declared };
    let _ = lamfold::decode(codec, input, expected_len);
});
