// Copyright 2026 Lamco Development LLC
//
// Licensed under the MIT license <LICENSE-MIT or
// https://opensource.org/licenses/MIT> or the Apache License, Version 2.0.

//! Mounts arbitrary bytes as udf and walks the volume.

#![no_main]

use lamfold::SliceSource;
use libfuzzer_sys::fuzz_target;

fn crc(data: &[u8]) -> u16 {
    data.iter().fold(0u16, |mut c, &b| {
        c ^= u16::from(b) << 8;
        for _ in 0..8 {
            c = if c & 0x8000 != 0 {
                (c << 1) ^ 0x1021
            } else {
                c << 1
            };
        }
        c
    })
}

/// Recompute the CRC and checksum of everything that looks like a descriptor
/// tag. Without this almost every mutation stops at tag verification.
fn reseal(image: &mut [u8]) {
    for at in (0..image.len().saturating_sub(16)).step_by(4) {
        let id = u16::from_le_bytes([image[at], image[at + 1]]);
        let version = u16::from_le_bytes([image[at + 2], image[at + 3]]);
        if !matches!(id, 2 | 5 | 6 | 8 | 256..=258 | 261 | 266) || !matches!(version, 2 | 3) {
            continue;
        }
        let len = usize::from(u16::from_le_bytes([image[at + 10], image[at + 11]]));
        if let Some(body) = image.get(at + 16..at + 16 + len) {
            let c = crc(body).to_le_bytes();
            image[at + 8..at + 10].copy_from_slice(&c);
        }
        let sum = (0..16)
            .filter(|&i| i != 4)
            .fold(0u8, |a, i| a.wrapping_add(image[at + i]));
        image[at + 4] = sum;
    }
}

fuzz_target!(|data: &[u8]| {
    let mut image = data.to_vec();
    // Half the inputs keep their tags as they are, to fuzz the checks too.
    if data.last().is_some_and(|b| b & 1 == 1) {
        reseal(&mut image);
    }
    lamfold_fuzz::mount_and_walk::<lamfold_udf::Udf<SliceSource<'_>>>(&image);
});
