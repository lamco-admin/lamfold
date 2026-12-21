// Copyright 2026 Lamco Development LLC
//
// Licensed under the MIT license <LICENSE-MIT or
// https://opensource.org/licenses/MIT> or the Apache License, Version 2.0.

//! lamfold's zstd decode against C zstd, with C zstd as the arbiter.
//!
//! The first frame of the input goes to `decode_into` (and `decode`,
//! `decode_stream`), and to C zstd with the same 1 MiB cap. Where C zstd accepts,
//! lamfold must accept with the same bytes, except for the three documented
//! refusals below. Where C zstd refuses, lamfold must refuse, except for the one
//! documented class below. Anything else is a finding: it means a check above
//! the decoder is missing, or one refuses a frame the format allows.
//!
//! Documented, and the only ones the harness lets through (an input of nothing
//! but skippable frames, which C decodes to no bytes and lamfold refuses, is
//! counted as refused on both sides):
//!   * lamfold refuses a window over 128 MiB (C's one-shot API takes it, its
//!     command line refuses it), and the legacy formats
//!     v0.2 to v0.7 (magic 0xFD2FB522 to 0xFD2FB527), which C zstd builds with
//!     legacy support still read and ruzstd and zrip don't.
//!   * lamfold refuses a declared content size of 2^64-1. C zstd uses that
//!     value for "no size declared" (ZSTD_CONTENTSIZE_UNKNOWN), so it can't
//!     tell the two apart and decodes the frame. RFC 8878 makes the field the
//!     decoded size, which such a frame doesn't have.
//!   * lamfold accepts what C zstd refuses only when C's reason is corrupt data
//!     ("Data corruption detected") inside a compressed block: a Huffman or FSE
//!     table or bitstream that ruzstd decodes and C's stricter end-of-stream and
//!     table checks refuse. Nothing above the decoder can see that without
//!     decoding. With the `zrip-backend` feature zrip's decoder refuses these,
//!     and the harness holds it to refusing all of them.

#![no_main]

use lamfold::{decode, decode_into, decode_stream, Codec, FoldError, StreamCodec};
use libfuzzer_sys::fuzz_target;

const CAP: usize = 1 << 20;

/// Skips the skippable frames at the start of `input`, as C zstd does between
/// frames. Returns what follows them, or None if one is cut short.
fn past_skippable_frames(mut input: &[u8]) -> Option<&[u8]> {
    while let Some(&[first, 0x2a, 0x4d, 0x18, a, b, c, d]) = input.first_chunk::<8>() {
        if first & 0xf0 != 0x50 {
            break;
        }
        let size = u32::from_le_bytes([a, b, c, d]) as usize;
        input = input.get(8 + size..)?;
    }
    Some(input)
}

/// C zstd on the first real frame. An input with nothing but skippable frames
/// is reported as refused: C decodes it to no bytes, and lamfold wants a frame.
fn with_c_first(input: &[u8]) -> Result<Vec<u8>, String> {
    let frame = past_skippable_frames(input).ok_or("truncated skippable frame")?;
    if frame.is_empty() && !input.is_empty() {
        return Err("only skippable frames".into());
    }
    let n = zstd::zstd_safe::find_frame_compressed_size(frame)
        .map_err(|c| format!("find: {}", zstd::zstd_safe::get_error_name(c)))?;
    zstd::bulk::decompress(&frame[..n.min(frame.len())], CAP).map_err(|e| e.to_string())
}

/// Walks the frame's blocks as RFC 8878 lays them out and says whether one is a
/// compressed block, with the window and the content size the header declares.
fn frame_shape(input: &[u8]) -> Option<(bool, u64, Option<u64>)> {
    let mut rest = input;
    while rest.len() >= 8 && rest[0] & 0xf0 == 0x50 && rest[1..4] == [0x2a, 0x4d, 0x18] {
        let size = u32::from_le_bytes(rest[4..8].try_into().ok()?) as usize;
        rest = rest.get(8 + size..)?;
    }
    if rest.get(..4)? != [0x28, 0xb5, 0x2f, 0xfd] {
        return None;
    }
    let d = *rest.get(4)?;
    let single = d & 0x20 != 0;
    let mut p = 5usize;
    let window_byte = if single {
        None
    } else {
        p += 1;
        Some(*rest.get(p - 1)?)
    };
    p += [0usize, 1, 2, 4][(d & 3) as usize];
    let fcs_len = match (d >> 6, single) {
        (0, false) => 0,
        (0, true) => 1,
        (1, _) => 2,
        (2, _) => 4,
        _ => 8,
    };
    let fcs_bytes = rest.get(p..p + fcs_len)?;
    p += fcs_len;
    let fcs = fcs_bytes
        .iter()
        .rev()
        .fold(0u64, |a, &b| (a << 8) | u64::from(b))
        + if fcs_len == 2 { 256 } else { 0 };
    let window = match window_byte {
        Some(b) => {
            let base = 1u64 << (10 + (b >> 3));
            base + (base >> 3) * u64::from(b & 7)
        }
        None => fcs,
    };
    let mut compressed = false;
    loop {
        let h = rest.get(p..p + 3)?;
        let h = u32::from(h[0]) | u32::from(h[1]) << 8 | u32::from(h[2]) << 16;
        let (last, ty, size) = (h & 1 != 0, (h >> 1) & 3, (h >> 3) as usize);
        compressed |= ty == 2;
        p += 3 + if ty == 1 { 1 } else { size };
        if last || p > rest.len() {
            return Some((compressed, window, (fcs_len > 0).then_some(fcs)));
        }
    }
}

fuzz_target!(|data: &[u8]| {
    let mut buf = vec![0u8; CAP];
    let ours = decode_into(Codec::Zstd, data, &mut buf);
    let c = with_c_first(data);

    match (&ours, &c) {
        (Ok(n), Ok(want)) => {
            assert_eq!(&buf[..*n], &want[..], "both accept, bytes differ");
        }
        (Ok(n), Err(why)) => {
            // A frame that declares its size must have produced exactly that, or
            // the size check missed it and the class isn't the decoder-level one.
            let known = !cfg!(feature = "zrip-backend")
                && why.contains("Data corruption detected")
                && frame_shape(data).is_some_and(|(compressed, _, declared)| {
                    compressed && declared.is_none_or(|size| size == *n as u64)
                });
            assert!(known, "lamfold accepts a frame C zstd refuses: {why}");
        }
        (Err(e), Ok(_)) => {
            let window_over = frame_shape(data).is_some_and(|(_, w, _)| w > 1 << 27);
            let legacy = matches!(e, FoldError::Corrupt("zstd_magic"))
                && matches!(data.first_chunk::<4>(), Some(&[m @ 0x22..=0x27, 0xb5, 0x2f, 0xfd]) if m != 0x28);
            let all_ones_size = matches!(e, FoldError::FileTooLarge { .. })
                && frame_shape(data).is_some_and(|(_, _, size)| size == Some(u64::MAX));
            let allowed = matches!(e, FoldError::Decompress("zstd_window_too_large"))
                && window_over
                || legacy
                || all_ones_size;
            assert!(allowed, "lamfold refuses ({e}) a frame C zstd accepts");
        }
        (Err(_), Err(_)) => {}
    }

    if let Ok(n) = &ours {
        let by_vec = decode(Codec::Zstd, data, CAP).expect("decode_into accepted, decode refused");
        assert_eq!(&buf[..*n], &by_vec[..], "decode and decode_into differ");
    }
    if let Ok((out, used)) = decode_stream(StreamCodec::Zstd, data, CAP) {
        assert!(used <= data.len());
        if let Ok(n) = &ours {
            assert!(
                out.starts_with(&buf[..*n]),
                "stream output doesn't start with the block output"
            );
        }
    }
});
