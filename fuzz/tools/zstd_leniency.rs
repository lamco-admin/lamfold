// Copyright 2026 Lamco Development LLC
//
// Licensed under the MIT license <LICENSE-MIT or
// https://opensource.org/licenses/MIT> or the Apache License, Version 2.0.

//! Which corrupted zstd frames does each decoder accept?
//!
//! Takes frames from the corpus fixture, damages them (cut at an offset, flip
//! one bit, append bytes) and runs ruzstd, zrip, C zstd (the arbiter) and
//! lamfold's own decode path on each. Prints, per damaged region, how many cases
//! each decoder accepts where C zstd refuses. `--emit-fixture PATH` writes the
//! cases C zstd refuses and ruzstd accepts, with lamfold's verdict, for the test
//! in crates/lamfold/tests/zstd_frame_checks.rs.
//!
//!   zstd_leniency CORPUS.bin [--emit-fixture PATH] [--all-cuts] [--exhaustive]

use std::collections::BTreeMap;
use std::io::Write as _;

use lamfold::{decode_into, decode_stream, Codec, StreamCodec};
use ruzstd::io::Read as _;

#[path = "../../crates/lamfold/tests/fixtures/zstd_handmade.rs"]
mod handmade;

const CAP: usize = 1 << 20;

type Verdict = Result<Vec<u8>, String>;

fn with_ruzstd(input: &[u8]) -> Verdict {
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

fn with_zrip(input: &[u8]) -> Verdict {
    let mut out = Vec::new();
    zrip::decompress_frame_into(input, &mut out, CAP)
        .map(|_| out)
        .map_err(|e| format!("{e:?}"))
}

fn with_c_first(input: &[u8]) -> Verdict {
    let n = zstd::zstd_safe::find_frame_compressed_size(input)
        .map_err(|c| format!("find: {}", zstd::zstd_safe::get_error_name(c)))?;
    zstd::bulk::decompress(&input[..n.min(input.len())], CAP).map_err(|e| e.to_string())
}

fn with_c_whole(input: &[u8]) -> Verdict {
    zstd::bulk::decompress(input, CAP).map_err(|e| e.to_string())
}

fn with_lamfold(input: &[u8], buf: &mut [u8]) -> Verdict {
    decode_into(Codec::Zstd, input, buf)
        .map(|n| buf[..n].to_vec())
        .map_err(|e| e.to_string())
}

fn with_lamfold_stream(input: &[u8]) -> Verdict {
    match decode_stream(StreamCodec::Zstd, input, CAP) {
        Ok((out, used)) if used == input.len() => Ok(out),
        Ok((_, used)) => Err(format!("stream stopped at {used} of {}", input.len())),
        Err(e) => Err(e.to_string()),
    }
}

fn le(b: &[u8]) -> u64 {
    b.iter().rev().fold(0, |a, &x| (a << 8) | x as u64)
}

/// (start, end, label) for each part of one frame, by a plain reading of RFC 8878.
fn regions(f: &[u8], base: usize, tag: &str) -> Vec<(usize, usize, String)> {
    let mut r = Vec::new();
    let mut add = |s: usize, e: usize, l: &str| {
        if e > s && e <= base + f.len() {
            r.push((s, e, format!("{tag}{l}")));
        }
    };
    let at = |i: usize| f.get(i).copied().unwrap_or(0);
    if f.len() >= 8 && f[0] & 0xf0 == 0x50 && f[1..4] == [0x2a, 0x4d, 0x18] {
        add(base, base + 4, "skip_magic");
        add(base + 4, base + 8, "skip_size");
        add(base + 8, base + f.len(), "skip_payload");
        return r;
    }
    add(base, base + 4, "magic");
    let d = at(4);
    add(base + 4, base + 5, "descriptor");
    let single = d & 0x20 != 0;
    let fcs_flag = d >> 6;
    let dict = [0usize, 1, 2, 4][(d & 3) as usize];
    let checksum = d & 4 != 0;
    let mut p = 5;
    if !single {
        add(base + p, base + p + 1, "window_desc");
        p += 1;
    }
    add(base + p, base + p + dict, "dict_id");
    p += dict;
    let fcs = match fcs_flag {
        0 => usize::from(single),
        1 => 2,
        2 => 4,
        _ => 8,
    };
    add(base + p, base + p + fcs, "content_size");
    p += fcs;
    loop {
        if p + 3 > f.len() {
            break;
        }
        let h = le(&f[p..p + 3]);
        let (last, ty, size) = (h & 1 != 0, (h >> 1) & 3, (h >> 3) as usize);
        add(base + p, base + p + 3, "block_header");
        p += 3;
        let body = match ty {
            0 => size,
            1 => 1,
            _ => size,
        };
        match ty {
            0 => add(base + p, base + p + body, "raw_block_data"),
            1 => add(base + p, base + p + body, "rle_block_byte"),
            2 => {
                let b0 = at(p);
                let lt = b0 & 3;
                let sf = (b0 >> 2) & 3;
                let (hl, regen, comp) = match (lt, sf) {
                    (0 | 1, 0 | 2) => (1, (b0 >> 3) as usize, 0),
                    (0 | 1, 1) => (2, (le(&f[p..(p + 2).min(f.len())]) >> 4) as usize, 0),
                    (0 | 1, _) => (3, (le(&f[p..(p + 3).min(f.len())]) >> 4) as usize, 0),
                    (_, 0 | 1) => {
                        let v = le(&f[p..(p + 3).min(f.len())]);
                        (3, ((v >> 4) & 0x3ff) as usize, ((v >> 14) & 0x3ff) as usize)
                    }
                    (_, 2) => {
                        let v = le(&f[p..(p + 4).min(f.len())]);
                        (
                            4,
                            ((v >> 4) & 0x3fff) as usize,
                            ((v >> 18) & 0x3fff) as usize,
                        )
                    }
                    _ => {
                        let v = le(&f[p..(p + 5).min(f.len())]);
                        (
                            5,
                            ((v >> 4) & 0x3ffff) as usize,
                            ((v >> 22) & 0x3ffff) as usize,
                        )
                    }
                };
                add(base + p, base + p + hl, "literals_header");
                let body_len = match lt {
                    0 => regen,
                    1 => 1,
                    _ => comp,
                };
                let ls = p + hl;
                match lt {
                    0 => add(base + ls, base + ls + body_len, "literals_raw"),
                    1 => add(base + ls, base + ls + body_len, "literals_rle"),
                    t => {
                        let mut tree = 0;
                        if t == 2 {
                            let hb = at(ls) as usize;
                            tree = if hb < 128 {
                                1 + hb
                            } else {
                                1 + (hb - 127).div_ceil(2)
                            };
                            add(base + ls, base + ls + tree, "huffman_tree");
                        }
                        add(base + ls + tree, base + ls + body_len, "literals_streams");
                    }
                }
                let ss = ls + body_len;
                let n0 = at(ss) as usize;
                let (nl, count) = match n0 {
                    0 => (1, 0),
                    1..=127 => (1, n0),
                    128..=254 => (2, ((n0 - 128) << 8) + at(ss + 1) as usize),
                    _ => (
                        3,
                        at(ss + 1) as usize + ((at(ss + 2) as usize) << 8) + 0x7f00,
                    ),
                };
                let hl2 = if count == 0 { nl } else { nl + 1 };
                add(base + ss, base + ss + hl2, "sequences_header");
                let end = p + body;
                let head = (ss + hl2 + 16).min(end);
                add(base + ss + hl2, base + head, "sequence_tables_start");
                add(base + head, base + end, "sequence_bitstream");
            }
            _ => add(base + p, base + p + body, "reserved_block_body"),
        }
        p += body;
        if last {
            break;
        }
    }
    if checksum {
        add(base + p, base + p + 4, "checksum");
        p += 4;
    }
    add(base + p, base + f.len(), "after_frame");
    r
}

struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
}

#[derive(Clone)]
enum Op {
    Cut(usize),
    Flip(usize, u8),
    Append(&'static str),
}

fn appendix(kind: &str) -> Vec<u8> {
    match kind {
        "one_zero" => vec![0],
        "four_zeros" => vec![0; 4],
        "text" => b"trailing text".to_vec(),
        "magic_only" => vec![0x28, 0xb5, 0x2f, 0xfd],
        "partial_magic" => vec![0x28, 0xb5, 0x2f],
        "skippable_empty" => vec![0x50, 0x2a, 0x4d, 0x18, 0, 0, 0, 0],
        "skippable_cut" => vec![0x50, 0x2a, 0x4d, 0x18, 9, 0, 0, 0, 1],
        "zeros_100" => vec![0; 100],
        _ => unreachable!(),
    }
}
const APPENDS: [&str; 8] = [
    "one_zero",
    "four_zeros",
    "text",
    "magic_only",
    "partial_magic",
    "skippable_empty",
    "skippable_cut",
    "zeros_100",
];

fn apply(frame: &[u8], op: &Op) -> Vec<u8> {
    match op {
        Op::Cut(n) => frame[..(*n).min(frame.len())].to_vec(),
        Op::Flip(at, m) => {
            let mut v = frame.to_vec();
            v[*at] ^= m;
            v
        }
        Op::Append(k) => {
            let mut v = frame.to_vec();
            v.extend(appendix(k));
            v
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let corpus = std::fs::read(&args[1]).unwrap();
    let fixture_path = args
        .iter()
        .position(|a| a == "--emit-fixture")
        .map(|i| args[i + 1].clone());
    let all_cuts = args.iter().any(|a| a == "--all-cuts");
    let exhaustive = args.iter().any(|a| a == "--exhaustive");

    let mut frames: Vec<(String, Vec<u8>)> = Vec::new();
    let mut at = 0;
    while at < corpus.len() {
        let nl = corpus[at] as usize;
        let name = String::from_utf8(corpus[at + 1..at + 1 + nl].to_vec()).unwrap();
        let flen = le(&corpus[at + 1 + nl + 5..at + 1 + nl + 9]) as usize;
        at += 1 + nl + 9;
        frames.push((name, corpus[at..at + flen].to_vec()));
        at += flen;
    }
    const BASES: &[&str] = &[
        "k0-n4096-3--check-file",
        "k0-n4096-3--no-check-file",
        "k0-n4096-3--check-pipe",
        "k0-n4096-3--no-check-pipe",
        "k1-n4096-3--check-file",
        "k2-n4096-3--check-file",
        "k3-n4096-19--check-file",
        "k0-n100-9--check-file",
        "k1-n100-9--check-file",
        "k2-n100-3--no-check-file",
        "k0-n400000-3--check-file",
        "k0-n131073-19--check-file",
        "k1-n131073-3-check-file",
        "k0-n0-3--check-file",
        "k0-n1-3--check-file",
        "k0-n400000-blocks16k",
        "k1-n4096-3--no-check-pipe",
        "k2-n4096-3--no-check-pipe",
        "k3-n4096-3--no-check-pipe",
        "k3-n4096-3--no-check-file",
    ];
    let mut buf = vec![0u8; CAP];
    // (mode, region, op kind) -> counters
    #[derive(Default)]
    struct Row {
        n: usize,
        r_lenient: usize,
        z_lenient: usize,
        l_lenient: usize,
        ls_lenient: usize,
        r_strict: usize,
        z_strict: usize,
        l_strict: usize,
        differ: usize,
    }
    let mut rows: BTreeMap<(String, String), Row> = BTreeMap::new();
    let mut c_msgs: BTreeMap<(String, String), usize> = BTreeMap::new();
    let mut fixture = String::new();
    let mut fixture_kept: BTreeMap<String, usize> = BTreeMap::new();
    let mut seen_bases = 0;
    for (name, frame) in frames.iter().filter(|(n, _)| {
        BASES.contains(&n.as_str())
            || (n.contains("-n4096-")
                && (n.contains("no-check") || n.contains("fast5") || n.contains("ultra22")))
    }) {
        seen_bases += 1;
        let regs = regions(frame, 0, "");
        let original = with_c_first(frame).unwrap();
        let mut rng = Lcg(0x5eed ^ frame.len() as u64);
        let mut ops: Vec<(String, Op)> = Vec::new();
        let cuts: Vec<usize> = if all_cuts || frame.len() <= 6000 {
            (0..frame.len()).collect()
        } else {
            let mut v: Vec<usize> = (0..64).collect();
            v.extend((frame.len() - 64)..frame.len());
            v.extend((0..400).map(|_| rng.next() as usize % frame.len()));
            v
        };
        for c in cuts {
            let label = regs
                .iter()
                .find(|(s, e, _)| c >= *s && c < *e)
                .map(|x| x.2.clone())
                .unwrap_or_else(|| "?".into());
            ops.push((format!("cut in {label}"), Op::Cut(c)));
        }
        for (s, e, label) in &regs {
            let len = e - s;
            let mut pos: Vec<usize> = Vec::new();
            if len <= 24 || (exhaustive && len <= 3000) {
                pos.extend(*s..*e);
            } else {
                pos.extend(*s..*s + 6);
                pos.extend(*e - 6..*e);
                pos.extend((0..12).map(|_| s + rng.next() as usize % len));
            }
            for p in pos {
                for bit in 0..8 {
                    ops.push((format!("flip in {label}"), Op::Flip(p, 1 << bit)));
                }
            }
        }
        for k in APPENDS {
            ops.push(("append".to_string(), Op::Append(k)));
        }
        for (label, op) in ops {
            let input = apply(frame, &op);
            let c = with_c_first(&input);
            let (r, z) = (with_ruzstd(&input), with_zrip(&input));
            let l = with_lamfold(&input, &mut buf);
            let ls = with_lamfold_stream(&input);
            let cw = with_c_whole(&input);
            let row = rows.entry(("first".into(), label.clone())).or_default();
            row.n += 1;
            let c_ok = c.is_ok();
            let bump = |ok: bool, lenient: &mut usize, strict: &mut usize| {
                if ok && !c_ok {
                    *lenient += 1;
                }
                if !ok && c_ok {
                    *strict += 1;
                }
            };
            let mut dummy = 0;
            bump(r.is_ok(), &mut row.r_lenient, &mut row.r_strict);
            bump(z.is_ok(), &mut row.z_lenient, &mut row.z_strict);
            bump(l.is_ok(), &mut row.l_lenient, &mut row.l_strict);
            bump(ls.is_ok(), &mut row.ls_lenient, &mut dummy);
            if let (Ok(out), Err(e)) = (&l, &c) {
                println!(
                    "RESIDUAL {name} {} lamfold accepts, C refuses ({e}); output {} the original",
                    fmt_op(&op),
                    if *out == original {
                        "equals"
                    } else {
                        "DIFFERS FROM"
                    }
                );
            }
            for (o, who) in [(&r, "ruzstd"), (&z, "zrip"), (&l, "lamfold")] {
                if let (Ok(a), Ok(b)) = (o, &c) {
                    if a != b {
                        row.differ += 1;
                        println!("BYTES DIFFER {who} {name} {label} {op:?}", op = fmt_op(&op));
                    }
                }
            }
            // The whole-input mode: C zstd refuses trailing bytes; lamfold's stream
            // path leaves them for the caller, so only a stream that consumed the
            // whole input counts as accepting.
            let rw = rows.entry(("whole".into(), label.clone())).or_default();
            rw.n += 1;
            if ls.is_ok() && cw.is_err() {
                rw.ls_lenient += 1;
            }
            if ls.is_err() && cw.is_ok() {
                rw.l_strict += 1;
            }
            if let (Ok(a), Err(e)) = (&r, &c) {
                let _ = a;
                let key = (label.clone(), e.chars().take(60).collect::<String>());
                *c_msgs.entry(key).or_default() += 1;
                let kept = fixture_kept.entry(label.clone()).or_default();
                *kept += 1;
                if fixture_path.is_some() && (*kept <= 40 || l.is_ok()) {
                    fixture.push_str(&format!(
                        "{name}\t{}\t{}\t{}\t{}\n",
                        fmt_op(&op),
                        if l.is_ok() { "lenient" } else { "refused" },
                        z.is_ok() as u8,
                        e.replace(['\t', '\n'], " ")
                    ));
                }
            }
        }
    }
    println!("bases used: {seen_bases}");
    println!("{:<7} {:<34} {:>6} | accepts what C zstd refuses: ruzstd zrip lamfold lamfold-stream | refuses what C accepts: ruzstd zrip lamfold | differ",
        "mode", "damage", "cases");
    for ((mode, label), r) in &rows {
        if r.r_lenient
            + r.z_lenient
            + r.l_lenient
            + r.ls_lenient
            + r.r_strict
            + r.z_strict
            + r.l_strict
            + r.differ
            == 0
        {
            continue;
        }
        println!(
            "{mode:<7} {label:<34} {:>6} | {:>6} {:>6} {:>6} {:>6} | {:>6} {:>6} {:>6} | {}",
            r.n,
            r.r_lenient,
            r.z_lenient,
            r.l_lenient,
            r.ls_lenient,
            r.r_strict,
            r.z_strict,
            r.l_strict,
            r.differ
        );
    }
    println!("\nruzstd accepts, C zstd refuses: by damage and C's message");
    for ((label, msg), n) in &c_msgs {
        println!("{n:>6} {label:<34} {msg}");
    }

    println!("\nhand-made frames (first frame; ok/ERR). C message when C refuses");
    println!(
        "{:<44} {:>6} {:>6} {:>6} {:>8}",
        "frame", "C", "ruzstd", "zrip", "lamfold"
    );
    for (name, bytes, pinned_c, pinned_l) in handmade::handmade() {
        let (c, r, z) = (with_c_first(&bytes), with_ruzstd(&bytes), with_zrip(&bytes));
        let l = with_lamfold(&bytes, &mut buf);
        let t = |v: &Verdict| if v.is_ok() { "ok" } else { "ERR" };
        let stale = if c.is_ok() != pinned_c || l.is_ok() != pinned_l {
            "  PINNED VERDICT STALE"
        } else {
            ""
        };
        println!(
            "{name:<44} {:>6} {:>6} {:>6} {:>8}  {}{stale}",
            t(&c),
            t(&r),
            t(&z),
            t(&l),
            c.err().unwrap_or_default()
        );
    }
    if let Some(p) = fixture_path {
        std::fs::File::create(p)
            .unwrap()
            .write_all(fixture.as_bytes())
            .unwrap();
    }
}

fn fmt_op(op: &Op) -> String {
    match op {
        Op::Cut(n) => format!("cut {n}"),
        Op::Flip(a, m) => format!("flip {a} {m}"),
        Op::Append(k) => format!("append {k}"),
    }
}
