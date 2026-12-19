// Copyright 2026 Lamco Development LLC
//
// Licensed under the MIT license <LICENSE-MIT or
// https://opensource.org/licenses/MIT> or the Apache License, Version 2.0.

//! Whole-stream decoding, the path a compressed initramfs member takes.
//!
//! The codec is chosen by the first byte, not by sniffing, so a stream whose
//! magic doesn't match its decoder is exercised too; sniffing is run on the
//! same bytes separately.

#![no_main]

use lamfold::StreamCodec;
use libfuzzer_sys::fuzz_target;

const CODECS: [StreamCodec; 5] = [
    StreamCodec::Gzip,
    StreamCodec::Zstd,
    StreamCodec::Xz,
    StreamCodec::Lzma,
    StreamCodec::Lz4Legacy,
];

const MAX_OUT: usize = 1 << 20;

fuzz_target!(|data: &[u8]| {
    let Some((&selector, input)) = data.split_first() else {
        return;
    };
    let _ = StreamCodec::sniff(input);
    let codec = CODECS[usize::from(selector) % CODECS.len()];
    let _ = lamfold::decode_stream(codec, input, MAX_OUT);
});
