// Copyright 2026 Lamco Development LLC
//
// Licensed under the MIT license <LICENSE-MIT or
// https://opensource.org/licenses/MIT> or the Apache License, Version 2.0.

//! Reads the zstd corpus fixtures. Each record: name_len u8, name, kind u8,
//! plain_len u32 LE, frame_len u32 LE, frame. The plaintext is never stored: `plain`
//! makes it again from (kind, plain_len), and must stay in step with `plain` in
//! gen-zstd-corpus.py.

pub struct Frame {
    pub name: String,
    pub kind: u8,
    pub plain_len: usize,
    pub bytes: Vec<u8>,
}

fn lcg(x: u32) -> u32 {
    x.wrapping_mul(1_103_515_245).wrapping_add(12_345)
}

pub fn plain(kind: u8, n: usize) -> Vec<u8> {
    const WORDS: [&[u8]; 8] = [
        b"lamfold",
        b"boot",
        b"kernel",
        b"initrd",
        b"squashfs",
        b"erofs",
        b"verity",
        b"zstd",
    ];
    let mut out = Vec::with_capacity(n + 16);
    let mut x = 4242u32;
    match kind {
        0 => {
            while out.len() < n {
                x = lcg(x);
                out.extend_from_slice(WORDS[((x >> 16) as usize) % WORDS.len()]);
                out.push(b' ');
            }
            out.truncate(n);
        }
        1 => {
            for _ in 0..n {
                x = lcg(x);
                out.push(((x >> 16) & 0xff) as u8);
            }
        }
        2 => out.resize(n, 0),
        3 => {
            let mut i = 0usize;
            while out.len() < n {
                out.extend_from_slice(&plain((i % 3) as u8, 1000));
                i += 1;
            }
            out.truncate(n);
        }
        other => panic!("kind {other}"),
    }
    out
}

pub fn load(file: &str) -> Vec<Frame> {
    let raw = std::fs::read(format!("tests/fixtures/{file}")).unwrap();
    let mut frames = Vec::new();
    let mut at = 0;
    while at < raw.len() {
        let name_len = raw[at] as usize;
        let name = String::from_utf8(raw[at + 1..at + 1 + name_len].to_vec()).unwrap();
        at += 1 + name_len;
        let kind = raw[at];
        let plain_len = u32::from_le_bytes(raw[at + 1..at + 5].try_into().unwrap()) as usize;
        let frame_len = u32::from_le_bytes(raw[at + 5..at + 9].try_into().unwrap()) as usize;
        at += 9;
        frames.push(Frame {
            name,
            kind,
            plain_len,
            bytes: raw[at..at + frame_len].to_vec(),
        });
        at += frame_len;
    }
    frames
}
