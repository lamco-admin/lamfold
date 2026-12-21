// Copyright 2026 Lamco Development LLC
//
// Licensed under the MIT license <LICENSE-MIT or
// https://opensource.org/licenses/MIT> or the Apache License, Version 2.0.

//! Zstd frames written byte by byte, shared by the zstd_leniency fuzz tool and
//! the zstd_frame_checks test (each includes this file with `#[path]`).

const MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];

fn block(last: bool, ty: u32, size: usize) -> Vec<u8> {
    let h = (size as u32) << 3 | ty << 1 | u32::from(last);
    h.to_le_bytes()[..3].to_vec()
}

fn assemble(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

/// Frames made by hand to probe one rule of RFC 8878 each: (name, bytes, C zstd
/// 1.5.7 decodes it, lamfold decodes it). The two verdicts are pinned here; the
/// zstd_leniency tool checks the first against the C library and
/// zstd_frame_checks.rs checks the second against lamfold.
pub fn handmade() -> Vec<(&'static str, Vec<u8>, bool, bool)> {
    let m = &MAGIC[..];
    let raw = |n: usize, last: bool| assemble(&[&block(last, 0, n), &vec![7u8; n]]);
    let rle = |n: usize, last: bool| assemble(&[&block(last, 1, n), &[9]]);
    let empty = raw(0, true);
    vec![
        (
            "empty frame, single segment, fcs 0",
            assemble(&[m, &[0x20, 0], &empty]),
            true,
            true,
        ),
        (
            "unused descriptor bit 4 set",
            assemble(&[m, &[0x30, 0], &empty]),
            true,
            true,
        ),
        (
            "reserved descriptor bit 3 set",
            assemble(&[m, &[0x28, 0], &empty]),
            false,
            false,
        ),
        (
            "reserved block type 3",
            assemble(&[m, &[0x20, 0], &block(true, 3, 0)]),
            false,
            false,
        ),
        (
            "raw block 128 KiB + 1, window 2 MiB",
            assemble(&[m, &[0x00, 0x58], &raw(131_073, true)]),
            false,
            false,
        ),
        (
            "raw block 128 KiB, window 2 MiB",
            assemble(&[m, &[0x00, 0x58], &raw(131_072, true)]),
            true,
            true,
        ),
        (
            "raw block 2000, window 1 KiB",
            assemble(&[m, &[0x00, 0x00], &raw(2000, true)]),
            false,
            false,
        ),
        (
            "raw block 1024, window 1 KiB",
            assemble(&[m, &[0x00, 0x00], &raw(1024, true)]),
            true,
            true,
        ),
        (
            "rle block 128 KiB + 1, window 2 MiB",
            assemble(&[m, &[0x00, 0x58], &rle(131_073, true)]),
            false,
            false,
        ),
        (
            "rle block 128 KiB, window 2 MiB",
            assemble(&[m, &[0x00, 0x58], &rle(131_072, true)]),
            true,
            true,
        ),
        (
            "rle block 2000, window 1 KiB",
            assemble(&[m, &[0x00, 0x00], &rle(2000, true)]),
            false,
            false,
        ),
        (
            "rle block of size 0",
            assemble(&[m, &[0x00, 0x58], &rle(0, true)]),
            true,
            true,
        ),
        (
            "compressed block of 2 bytes",
            assemble(&[m, &[0x00, 0x58], &block(true, 2, 2), &[0, 0]]),
            true,
            true,
        ),
        (
            "compressed block of 3 zero bytes",
            assemble(&[m, &[0x00, 0x58], &block(true, 2, 3), &[0, 0, 0]]),
            false,
            false,
        ),
        (
            "dictionary id 5, 1-byte field",
            assemble(&[m, &[0x01, 0x58, 5], &empty]),
            false,
            false,
        ),
        (
            "dictionary id 0 in a 1-byte field",
            assemble(&[m, &[0x01, 0x58, 0], &empty]),
            true,
            true,
        ),
        (
            "window 2^28 (256 MiB)",
            assemble(&[m, &[0x00, 0x90], &empty]),
            true,
            false,
        ),
        (
            "window 2^27 (128 MiB)",
            assemble(&[m, &[0x00, 0x88], &empty]),
            true,
            true,
        ),
        (
            "window 2^41 (descriptor 0xff)",
            assemble(&[m, &[0x00, 0xff], &empty]),
            false,
            false,
        ),
        (
            "fcs 5, content 4",
            assemble(&[m, &[0x20, 5], &raw(4, true)]),
            false,
            false,
        ),
        (
            "fcs 4, content 4",
            assemble(&[m, &[0x20, 4], &raw(4, true)]),
            true,
            true,
        ),
        (
            "fcs 3, content 4",
            assemble(&[m, &[0x20, 3], &raw(4, true)]),
            false,
            false,
        ),
        (
            "2-byte fcs 256, content 256",
            assemble(&[m, &[0x60, 0, 0], &raw(256, true)]),
            true,
            true,
        ),
        (
            "2-byte fcs 65791, content 0",
            assemble(&[m, &[0x60, 0xff, 0xff], &empty]),
            false,
            false,
        ),
        (
            "8-byte fcs 2^40",
            assemble(&[m, &[0xe0, 0, 0, 0, 0, 0, 1, 0, 0], &raw(4, true)]),
            false,
            false,
        ),
        (
            "8-byte fcs 2^63",
            assemble(&[m, &[0xe0, 0, 0, 0, 0, 0, 0, 0, 0x80], &raw(4, true)]),
            false,
            false,
        ),
        (
            "two non-last empty raw blocks then last",
            assemble(&[m, &[0x20, 3], &raw(0, false), &raw(0, false), &raw(3, true)]),
            true,
            true,
        ),
        (
            "block after the last block",
            assemble(&[m, &[0x20, 0], &raw(0, true), &raw(0, true)]),
            true,
            true,
        ),
        (
            "checksum flag, checksum absent",
            assemble(&[m, &[0x24, 0], &empty]),
            false,
            false,
        ),
        (
            "checksum flag, correct checksum of empty",
            assemble(&[m, &[0x24, 0], &empty, &[0x99, 0xe9, 0xd8, 0x51]]),
            true,
            true,
        ),
        (
            "checksum flag, wrong checksum of empty",
            assemble(&[m, &[0x24, 0], &empty, &[0x99, 0xe9, 0xd8, 0x50]]),
            false,
            false,
        ),
        (
            "skippable frame alone",
            vec![0x50, 0x2a, 0x4d, 0x18, 2, 0, 0, 0, 1, 2],
            true,
            false,
        ),
        (
            "skippable frame then empty frame",
            assemble(&[
                &[0x5f, 0x2a, 0x4d, 0x18, 1, 0, 0, 0, 1],
                m,
                &[0x20, 0],
                &empty,
            ]),
            true,
            true,
        ),
        (
            "empty frame then skippable",
            assemble(&[m, &[0x20, 0], &empty, &[0x50, 0x2a, 0x4d, 0x18, 0, 0, 0, 0]]),
            true,
            true,
        ),
        (
            "empty frame then truncated skippable",
            assemble(&[
                m,
                &[0x20, 0],
                &empty,
                &[0x50, 0x2a, 0x4d, 0x18, 9, 0, 0, 0, 1],
            ]),
            true,
            true,
        ),
        (
            "skippable frame with size over input",
            vec![0x50, 0x2a, 0x4d, 0x18, 0xff, 0xff, 0xff, 0xff],
            false,
            false,
        ),
        (
            "old magic 0xFD2FB527 (v0.7)",
            vec![0x27, 0xb5, 0x2f, 0xfd, 0x20, 0, 1, 0, 0],
            false,
            false,
        ),
    ]
}
