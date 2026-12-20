// Copyright 2026 Lamco Development LLC
//
// Licensed under the MIT license <LICENSE-MIT or
// https://opensource.org/licenses/MIT> or the Apache License, Version 2.0.

//! ruzstd against zrip on the same bytes, with C zstd as the arbiter.
//!
//! The first frame of the input is decoded by both pure-Rust decoders, output
//! capped at 1 MiB. When both accept it they must produce the same bytes. When
//! exactly one accepts it, the disagreement must be one of the documented kinds:
//! ruzstd accepting what C zstd refuses (it doesn't enforce the content
//! checksum or content size), or ruzstd refusing a window over 128 MiB that zrip
//! takes. Any other disagreement, in either direction, is a finding. A crash in
//! either decoder is one too.

#![no_main]

use libfuzzer_sys::fuzz_target;
use ruzstd::io::Read as _;

const CAP: usize = 1 << 20;

fn with_ruzstd(input: &[u8]) -> Result<Vec<u8>, String> {
    let mut rest = input;
    let mut dec = ruzstd::decoding::StreamingDecoder::new(&mut rest).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    let mut chunk = vec![0u8; 1 << 15];
    loop {
        let n = dec.read(&mut chunk).map_err(|e| e.to_string())?;
        if n == 0 {
            return Ok(out);
        }
        out.extend_from_slice(&chunk[..n]);
        if out.len() > CAP {
            return Err("over the cap".into());
        }
    }
}

fn with_zrip(input: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    zrip::decompress_frame_into(input, &mut out, CAP)
        .map(|_| out)
        .map_err(|e| format!("{e:?}"))
}

fn with_c_zstd(input: &[u8]) -> Result<Vec<u8>, String> {
    let size = zrip::frame::find_frame_compressed_size(input).unwrap_or(input.len());
    zstd::bulk::decompress(&input[..size.min(input.len())], CAP).map_err(|e| e.to_string())
}

fn starts_with_skippable(input: &[u8]) -> bool {
    matches!(input.first_chunk::<4>(), Some(&[first, 0x2a, 0x4d, 0x18]) if first & 0xf0 == 0x50)
}

fuzz_target!(|data: &[u8]| {
    // ruzstd refuses a leading skippable frame that zrip skips; compare frames.
    if starts_with_skippable(data) {
        return;
    }
    let (r, z) = (with_ruzstd(data), with_zrip(data));
    match (&r, &z) {
        (Ok(a), Ok(b)) => assert_eq!(a, b, "both accept, bytes differ"),
        (Ok(_), Err(e)) => {
            // ruzstd is lax. C zstd must agree that the frame is bad.
            assert!(
                with_c_zstd(data).is_err(),
                "zrip refuses ({e}) a frame ruzstd and C zstd accept"
            );
        }
        (Err(e), Ok(_)) => {
            assert!(
                e.contains("window_size is too big") || e == "over the cap",
                "ruzstd refuses ({e}) a frame zrip accepts"
            );
        }
        (Err(_), Err(_)) => {}
    }
});
