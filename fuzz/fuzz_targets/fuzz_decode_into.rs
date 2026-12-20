// Copyright 2026 Lamco Development LLC
//
// Licensed under the MIT license <LICENSE-MIT or
// https://opensource.org/licenses/MIT> or the Apache License, Version 2.0.

//! `decode_into` against `decode` for every block codec.
//!
//! Byte 0 picks the codec, bytes 1 and 2 give the buffer length (scaled up for
//! bit 0 of byte 3). `decode_into` into a buffer of that length must agree with
//! `decode` asked for that many bytes: whatever `decode_into` writes is what
//! `decode` returns when `decode` succeeds, and a buffer that is too short is
//! the output-cap error, never a different failure for data `decode` accepts in
//! full.

#![no_main]

use lamfold::{Codec, FoldError};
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
    let declared = usize::from(u16::from_le_bytes([header[1], header[2]]));
    let len = if header[3] & 1 == 1 { declared << 6 } else { declared };
    let mut out = vec![0xa5u8; len];
    let into = lamfold::decode_into(codec, input, &mut out);
    let by_vec = lamfold::decode(codec, input, len);
    match (&into, &by_vec) {
        (Ok(n), Ok(v)) => {
            assert!(*n <= len);
            // `decode` stops quietly at `len` where `decode_into` reports a
            // longer stream, so a success here is the same bytes.
            assert_eq!(&out[..*n], &v[..], "{codec:?}: decode_into and decode differ");
        }
        (Ok(_), Err(e)) => panic!("{codec:?}: decode_into accepts what decode refuses ({e})"),
        (Err(FoldError::FileTooLarge { max, .. }), Ok(v)) => {
            // The buffer was too short for the stream; `decode` cut it at `len`.
            assert_eq!(*max, len as u64);
            assert_eq!(v.len(), len, "{codec:?}: too-small error, but decode was short");
        }
        _ => {}
    }
});
