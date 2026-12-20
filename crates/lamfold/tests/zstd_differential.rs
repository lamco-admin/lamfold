//! zstd frames made by the system `zstd` tool (1.5.7), decoded through every
//! lamfold entry point, and, with the opt-in `codec-zstd-zrip` feature, ruzstd
//! and zrip run side by side on the same bytes.
//!
//! `fixtures/gen-zstd-corpus.py` writes `fixtures/zstd-corpus.bin`. The
//! plaintext is made here by `plain`, which must stay in step with the
//! generator's function of the same name.
#![cfg(any(feature = "codec-zstd", feature = "codec-zstd-zrip"))]

use lamfold::{decode, decode_into, decode_stream, Codec, FoldError, StreamCodec};

struct Frame {
    name: String,
    kind: u8,
    plain_len: usize,
    bytes: Vec<u8>,
}

fn lcg(x: u32) -> u32 {
    x.wrapping_mul(1_103_515_245).wrapping_add(12_345)
}

fn plain(kind: u8, n: usize) -> Vec<u8> {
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
            let mut i = 0u8;
            while out.len() < n {
                out.extend_from_slice(&plain(i % 3, 1000));
                i += 1;
            }
            out.truncate(n);
        }
        other => panic!("kind {other}"),
    }
    out
}

fn corpus() -> Vec<Frame> {
    let raw = std::fs::read("tests/fixtures/zstd-corpus.bin").unwrap();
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

/// A frame header that asks for a 256 MiB window (a window descriptor of
/// exponent 18, mantissa 0) and holds one empty raw block. The `zstd` tool
/// can't make one for a small input, because it shrinks the window to the
/// content, so it's written out by hand.
const WIDE_WINDOW_FRAME: [u8; 9] = [0x28, 0xb5, 0x2f, 0xfd, 0x00, 0x90, 0x01, 0x00, 0x00];

#[test]
fn the_corpus_covers_what_it_claims() {
    let all = corpus();
    assert!(all.len() > 250, "{} frames", all.len());
    for needle in [
        "-1--check",
        "-3--no-check",
        "-9",
        "-19",
        "fast5",
        "ultra22",
        "long27",
        "blocks16k",
        "-file",
        "-pipe",
    ] {
        assert!(
            all.iter().any(|f| f.name.contains(needle)),
            "no frame {needle}"
        );
    }
    for kind in 0..4 {
        assert!(all.iter().any(|f| f.kind == kind));
    }
    assert!(all.iter().any(|f| f.plain_len == 0));
    assert!(all.iter().any(|f| f.plain_len > 131_072));
}

/// Every frame the tool made decodes to its plaintext through `decode`,
/// `decode_into` (exact buffer, roomy buffer, one byte short) and
/// `decode_stream`, with whichever zstd decoder is on.
#[test]
fn every_entry_point_decodes_the_corpus() {
    for f in corpus() {
        let want = plain(f.kind, f.plain_len);
        let by_vec = decode(Codec::Zstd, &f.bytes, f.plain_len);
        assert_eq!(by_vec.unwrap(), want, "decode {}", f.name);

        let mut exact = vec![0xaau8; f.plain_len];
        assert_eq!(
            decode_into(Codec::Zstd, &f.bytes, &mut exact).unwrap(),
            f.plain_len
        );
        assert_eq!(exact, want, "decode_into {}", f.name);

        let mut roomy = vec![0xaau8; f.plain_len + 77];
        let n = decode_into(Codec::Zstd, &f.bytes, &mut roomy).unwrap();
        assert_eq!(&roomy[..n], &want[..], "roomy {}", f.name);

        if f.plain_len > 0 {
            let mut short = vec![0u8; f.plain_len - 1];
            let e = decode_into(Codec::Zstd, &f.bytes, &mut short).unwrap_err();
            assert!(
                matches!(e, FoldError::FileTooLarge { max, .. } if max == short.len() as u64),
                "short {}: {e:?}",
                f.name
            );
        }

        let (out, used) = decode_stream(StreamCodec::Zstd, &f.bytes, 1 << 22).unwrap();
        assert_eq!((out, used), (want, f.bytes.len()), "stream {}", f.name);
    }
}

/// A frame that declares a 256 MiB window, which the zstd format allows. The
/// two decoders differ here, on purpose of their own: ruzstd refuses a window
/// over 128 MiB (C zstd's default limit too), and zrip accepts one up to 2 GiB
/// because it decodes into the caller's buffer and never allocates the window
/// (probed: 68 KiB of extra resident memory at any declared size).
#[test]
fn a_window_past_128_mib_depends_on_the_decoder() {
    let refused = cfg!(not(feature = "codec-zstd-zrip"));
    assert_eq!(
        decode(Codec::Zstd, &WIDE_WINDOW_FRAME, 16).is_err(),
        refused
    );
    let into = decode_into(Codec::Zstd, &WIDE_WINDOW_FRAME, &mut [0u8; 16]);
    assert_eq!(into.is_err(), refused);
    let streamed = decode_stream(StreamCodec::Zstd, &WIDE_WINDOW_FRAME, 1 << 20);
    assert_eq!(streamed.is_err(), refused);
}

/// Two more places the decoders differ for a single block: a frame longer than
/// `expected_len` (ruzstd stops there without a word, zrip reports it) and a
/// skippable frame ahead of the frame (ruzstd refuses the block, zrip skips it).
#[test]
fn block_edge_behavior_depends_on_the_decoder() {
    let all = corpus();
    let f = all
        .iter()
        .find(|f| f.name == "k0-n4096-3--check-file")
        .unwrap();
    let zrip = cfg!(feature = "codec-zstd-zrip");
    let cut = decode(Codec::Zstd, &f.bytes, 100);
    assert_eq!(cut.is_err(), zrip);
    if let Ok(prefix) = cut {
        assert_eq!(prefix, plain(f.kind, 100));
    }
    let mut with_skippable = vec![0x50, 0x2a, 0x4d, 0x18, 2, 0, 0, 0, 7, 7];
    with_skippable.extend_from_slice(&f.bytes);
    assert_eq!(
        decode(Codec::Zstd, &with_skippable, f.plain_len).is_ok(),
        zrip
    );
}

/// ruzstd's streaming decoder doesn't enforce a frame's content checksum, where
/// zrip (and C zstd) do: A flipped bit in the last byte, the checksum itself, is
/// accepted by one and refused by the other.
#[test]
fn a_wrong_content_checksum_is_refused_only_by_zrip() {
    let all = corpus();
    let f = all
        .iter()
        .find(|f| f.name == "k0-n4096-3--check-file")
        .unwrap();
    let mut bad = f.bytes.clone();
    *bad.last_mut().unwrap() ^= 0x01;
    assert_eq!(
        decode(Codec::Zstd, &bad, f.plain_len).is_err(),
        cfg!(feature = "codec-zstd-zrip")
    );
    assert!(decode(Codec::Zstd, &f.bytes, f.plain_len).is_ok());
}

#[test]
fn streams_of_several_frames_and_skippable_frames() {
    let all = corpus();
    let pick = |name: &str| all.iter().find(|f| f.name == name).unwrap();
    let a = pick("k0-n4096-3--check-file");
    let b = pick("k2-n100-3--no-check-file");
    let c = pick("k3-n4096-19--check-file");
    let skippable = |magic_low: u8, payload: &[u8]| {
        let mut v = vec![0x50 | magic_low, 0x2a, 0x4d, 0x18];
        v.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        v.extend_from_slice(payload);
        v
    };

    let mut joined = Vec::new();
    let mut want = Vec::new();
    for (f, skip) in [
        (a, None),
        (b, Some(skippable(0, b"meta"))),
        (c, Some(skippable(15, b""))),
    ] {
        if let Some(s) = skip {
            joined.extend_from_slice(&s);
        }
        joined.extend_from_slice(&f.bytes);
        want.extend_from_slice(&plain(f.kind, f.plain_len));
    }
    let end = joined.len();
    let (out, used) = decode_stream(StreamCodec::Zstd, &joined, 1 << 22).unwrap();
    assert!(out == want && used == end, "three frames");

    // Bytes after the last frame are left for the caller, not an error.
    let mut trailing = joined.clone();
    trailing.extend_from_slice(b"TRAILER");
    let (out, used) = decode_stream(StreamCodec::Zstd, &trailing, 1 << 22).unwrap();
    assert!(out == want && used == end, "trailing bytes");

    // A skippable frame alone is not a stream.
    assert!(decode_stream(StreamCodec::Zstd, &skippable(3, b"x"), 1 << 20).is_err());
    // A cap below the output is the output-cap error.
    let e = decode_stream(StreamCodec::Zstd, &joined, want.len() - 1).unwrap_err();
    assert!(matches!(e, FoldError::FileTooLarge { .. }), "{e:?}");
    // A truncated skippable frame and a truncated frame are errors.
    assert!(decode_stream(StreamCodec::Zstd, &joined[..6], 1 << 20).is_err());
    assert!(decode_stream(StreamCodec::Zstd, &a.bytes[..a.bytes.len() - 1], 1 << 20).is_err());
}

#[test]
fn hostile_frames_are_errors_not_panics() {
    let all = corpus();
    let f = all
        .iter()
        .find(|f| f.name == "k0-n4096-3--check-file")
        .unwrap();
    let mut out = vec![0u8; 8192];
    for cut in 0..f.bytes.len() {
        let _ = decode(Codec::Zstd, &f.bytes[..cut], 8192);
        let _ = decode_into(Codec::Zstd, &f.bytes[..cut], &mut out);
        let _ = decode_stream(StreamCodec::Zstd, &f.bytes[..cut], 1 << 16);
    }
    for at in 0..f.bytes.len() {
        for flip in [0x01u8, 0x80] {
            let mut bad = f.bytes.clone();
            bad[at] ^= flip;
            let _ = decode(Codec::Zstd, &bad, 8192);
            let _ = decode_into(Codec::Zstd, &bad, &mut out);
            let _ = decode_stream(StreamCodec::Zstd, &bad, 1 << 16);
        }
    }
    // A frame header that declares 2^60 bytes of content must not allocate it.
    let mut huge = vec![
        0x28,
        0xb5,
        0x2f,
        0xfd,
        0xe0 | 0x20,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0x10,
    ];
    huge.extend_from_slice(&[1, 0, 0]);
    assert!(decode(Codec::Zstd, &huge, 1 << 20).is_err());
    let _ = decode_stream(StreamCodec::Zstd, &huge, 1 << 20);
}

#[cfg(feature = "codec-zstd-zrip")]
mod ruzstd_against_zrip {
    use super::*;
    use ruzstd::io::Read as _;

    const CAP: usize = 1 << 21;

    fn with_ruzstd(input: &[u8]) -> Result<Vec<u8>, String> {
        let mut dec = ruzstd::decoding::StreamingDecoder::new(input).map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        let mut chunk = vec![0u8; 1 << 16];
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

    #[test]
    fn both_decoders_agree_on_the_whole_corpus() {
        for f in corpus().into_iter().filter(|f| f.plain_len <= CAP) {
            let want = plain(f.kind, f.plain_len);
            let (r, z) = (with_ruzstd(&f.bytes), with_zrip(&f.bytes));
            assert_eq!(r.as_deref(), Ok(&want[..]), "ruzstd {}", f.name);
            assert_eq!(z.as_deref(), Ok(&want[..]), "zrip {}", f.name);
        }
    }

    /// Cut a frame at every byte and flip bits in it: each decoder gets the same
    /// input, and whenever both accept it they must produce the same bytes. A
    /// frame one accepts and the other refuses is a difference the report
    /// lists; this test pins the set so a change in either decoder shows up.
    #[test]
    fn the_window_limits_differ_as_documented() {
        let (r, z) = (
            with_ruzstd(&WIDE_WINDOW_FRAME),
            with_zrip(&WIDE_WINDOW_FRAME),
        );
        assert!(r.is_err() && z.is_ok(), "{r:?} {z:?}");
        // zrip's own limit is 2 GiB.
        let mut huge = WIDE_WINDOW_FRAME;
        huge[5] = 21 << 3;
        assert!(with_zrip(&huge).is_ok());
        huge[5] = 22 << 3;
        assert!(with_zrip(&huge).is_err());
    }

    #[test]
    fn corrupted_frames_never_give_different_bytes() {
        let all = corpus();
        let mut one_sided: Vec<String> = Vec::new();
        for name in [
            "k0-n4096-3--check-file",
            "k0-n4096-3--no-check-file",
            "k3-n4096-19--check-file",
            "k0-n4096-3--no-check-pipe",
            "k2-n4096-1--check-file",
            "k1-n100-9--check-file",
        ] {
            let f = all.iter().find(|f| f.name == name).unwrap();
            let mut inputs: Vec<(String, Vec<u8>)> = Vec::new();
            for cut in 0..f.bytes.len() {
                inputs.push((format!("cut {cut}"), f.bytes[..cut].to_vec()));
            }
            for at in 0..f.bytes.len() {
                for flip in [0x01u8, 0x10, 0x80] {
                    let mut bad = f.bytes.clone();
                    bad[at] ^= flip;
                    inputs.push((format!("flip {at} {flip:#x}"), bad));
                }
            }
            for (what, input) in inputs {
                match (with_ruzstd(&input), with_zrip(&input)) {
                    (Ok(r), Ok(z)) => assert_eq!(r, z, "{name} {what}: both accept, bytes differ"),
                    (Ok(_), Err(e)) => {
                        one_sided.push(format!("{name} {what}: ruzstd ok, zrip {e}"))
                    }
                    (Err(e), Ok(_)) => {
                        one_sided.push(format!("{name} {what}: zrip ok, ruzstd {e}"))
                    }
                    (Err(_), Err(_)) => {}
                }
            }
        }
        // The only one-sided outcome is ruzstd accepting what zrip refuses, for
        // three reasons that C zstd (`zstd -dc`, checked by hand on a sample of
        // 175 of these inputs) refuses as well: a content checksum that doesn't
        // match, a content size the frame doesn't produce, and corrupt
        // sequences. None has zrip accepting a frame ruzstd refuses.
        let known = ["ChecksumMismatch", "FrameSizeMismatch", "CorruptSequences"];
        for line in &one_sided {
            assert!(
                line.contains("ruzstd ok, zrip") && known.iter().any(|k| line.contains(k)),
                "unexpected difference: {line}"
            );
        }
        assert!(!one_sided.is_empty(), "the differences this pins are gone");
    }
}
