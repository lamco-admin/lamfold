//! The zstd frame checks lamfold makes itself: frames C zstd 1.5.7 refuses and
//! ruzstd accepts must be refused through every entry point, and frames the
//! `zstd` tool wrote must still decode byte for byte.
//!
//! `fixtures/zstd-lenient-cases.txt` holds damaged frames (a bit flipped in a
//! frame of `zstd-corpus.bin`) that ruzstd decodes and C zstd refuses, written by
//! the `zstd_leniency` tool in the fuzz crate. Its third column says whether
//! lamfold with ruzstd still accepts the case: Those are the damage no check
//! above the decoder can see (see the README), and they are pinned so a change
//! in either direction shows up.
#![cfg(any(feature = "codec-zstd", feature = "codec-zstd-zrip"))]

use lamfold::{decode, decode_into, decode_stream, Codec, FoldError, StreamCodec};

#[path = "fixtures/zstd_corpus_reader.rs"]
mod corpus_reader;
use corpus_reader::{load, plain, Frame};

#[path = "fixtures/zstd_handmade.rs"]
mod handmade;

const ZRIP: bool = cfg!(feature = "codec-zstd-zrip");

/// True if any lamfold entry point takes `input` whole as a valid zstd input.
fn accepted(input: &[u8], buf: &mut [u8]) -> bool {
    let block = decode_into(Codec::Zstd, input, buf).is_ok();
    let vec = decode(Codec::Zstd, input, buf.len()).is_ok();
    let stream = matches!(
        decode_stream(StreamCodec::Zstd, input, buf.len()),
        Ok((_, used)) if used == input.len()
    );
    assert!(
        block == vec,
        "decode_into ({block}) and decode ({vec}) disagree"
    );
    block || stream
}

#[test]
fn damaged_frames_c_zstd_refuses_are_refused() {
    let corpus = load("zstd-corpus.bin");
    let cases = std::fs::read_to_string("tests/fixtures/zstd-lenient-cases.txt").unwrap();
    let mut buf = vec![0u8; 1 << 20];
    let (mut refused, mut residual) = (0, 0);
    for line in cases.lines().filter(|l| !l.starts_with('#')) {
        let col: Vec<&str> = line.split('\t').collect();
        let frame = corpus.iter().find(|f| f.name == col[0]).unwrap();
        let op: Vec<&str> = col[1].split(' ').collect();
        assert_eq!(op[0], "flip", "{line}");
        let mut bad = frame.bytes.clone();
        bad[op[1].parse::<usize>().unwrap()] ^= op[2].parse::<u8>().unwrap();
        let still_lenient = col[2] == "lenient";

        let ok = accepted(&bad, &mut buf);
        if ZRIP || !still_lenient {
            assert!(!ok, "accepted: {line}");
            refused += 1;
        } else {
            assert!(
                ok,
                "the residual case is refused now, update the fixture: {line}"
            );
            residual += 1;
        }
    }
    assert!(refused > 300, "{refused} refused cases");
    assert!(ZRIP || residual > 0, "no residual cases pinned");
}

#[test]
fn every_kind_of_damage_the_cases_cover_is_there() {
    let cases = std::fs::read_to_string("tests/fixtures/zstd-lenient-cases.txt").unwrap();
    let corpus = load("zstd-corpus.bin");
    let mut kinds = std::collections::BTreeSet::new();
    for line in cases.lines() {
        let col: Vec<&str> = line.split('\t').collect();
        let frame = corpus.iter().find(|f| f.name == col[0]).unwrap();
        let pos: usize = col[1].split(' ').nth(1).unwrap().parse().unwrap();
        let from_end = frame.bytes.len() - pos;
        kinds.insert(match pos {
            0..=3 => "magic",
            4 => "descriptor",
            _ if from_end <= 4 && col[4].contains("checksum") => "checksum",
            _ => "body",
        });
    }
    assert!(kinds.contains("descriptor") && kinds.contains("checksum") && kinds.contains("body"));
}

#[test]
fn frames_written_by_hand_get_the_pinned_verdicts() {
    let mut buf = vec![0u8; 1 << 20];
    for (name, bytes, c_zstd_accepts, lamfold_accepts) in handmade::handmade() {
        let got = decode_into(Codec::Zstd, &bytes, &mut buf).is_ok();
        assert_eq!(
            got, lamfold_accepts,
            "{name} (C zstd accepts: {c_zstd_accepts})"
        );
        // Whatever lamfold accepts C zstd accepts too, except nothing: the
        // only frames C accepts and lamfold refuses are the ones with a window
        // past the limit and the ones holding no frame at all.
        if got {
            assert!(c_zstd_accepts, "{name}");
        }
    }
}

#[test]
fn what_lamfold_refuses_that_c_zstd_accepts_is_the_documented_pair() {
    let differ: Vec<&str> = handmade::handmade()
        .into_iter()
        .filter(|(_, _, c, l)| c != l)
        .map(|(name, ..)| name)
        .collect();
    assert_eq!(differ, ["window 2^28 (256 MiB)", "skippable frame alone",]);
}

#[test]
fn error_reasons_name_the_check_that_fired() {
    let reason = |bytes: &[u8]| match decode_into(Codec::Zstd, bytes, &mut vec![0u8; 1 << 20])
        .unwrap_err()
    {
        FoldError::Corrupt(r) | FoldError::Decompress(r) | FoldError::Unsupported(r) => r,
        other => panic!("{other:?}"),
    };
    let all = handmade::handmade();
    let get = |name: &str| all.iter().find(|h| h.0 == name).unwrap().1.clone();
    assert_eq!(
        reason(&get("reserved descriptor bit 3 set")),
        "zstd_reserved_bit"
    );
    assert_eq!(reason(&get("reserved block type 3")), "zstd_block_type");
    assert_eq!(
        reason(&get("raw block 2000, window 1 KiB")),
        "zstd_block_size"
    );
    assert_eq!(
        reason(&get("dictionary id 5, 1-byte field")),
        "zstd_dictionary_required"
    );
    assert_eq!(
        reason(&get("window 2^28 (256 MiB)")),
        "zstd_window_too_large"
    );
    // zrip's own checks fire before lamfold's, with its own error.
    let after_decode = |ours: &'static str| if ZRIP { "zstd read failed" } else { ours };
    assert_eq!(
        reason(&get("fcs 5, content 4")),
        after_decode("zstd_content_size")
    );
    assert_eq!(
        reason(&get("2-byte fcs 65791, content 0")),
        after_decode("zstd_content_size")
    );
    assert_eq!(
        reason(&get("checksum flag, checksum absent")),
        "zstd_truncated"
    );
    assert_eq!(
        reason(&get("checksum flag, wrong checksum of empty")),
        after_decode("zstd_checksum")
    );
    assert_eq!(reason(&get("old magic 0xFD2FB527 (v0.7)")), "zstd_magic");
}

fn check_valid(frames: &[Frame], what: &str) {
    let mut cache: Option<(u8, usize, Vec<u8>)> = None;
    for f in frames {
        let want = match &cache {
            Some((k, n, p)) if *k == f.kind && *n == f.plain_len => p.clone(),
            _ => {
                let p = plain(f.kind, f.plain_len);
                cache = Some((f.kind, f.plain_len, p.clone()));
                p
            }
        };
        assert_eq!(
            decode(Codec::Zstd, &f.bytes, f.plain_len).unwrap(),
            want,
            "{what} {}",
            f.name
        );
        let mut out = vec![0xaau8; f.plain_len + 5];
        let n = decode_into(Codec::Zstd, &f.bytes, &mut out).unwrap();
        assert_eq!(&out[..n], &want[..], "{what} into {}", f.name);
        let (streamed, used) =
            decode_stream(StreamCodec::Zstd, &f.bytes, f.plain_len.max(1)).unwrap();
        assert_eq!(
            (streamed, used),
            (want, f.bytes.len()),
            "{what} stream {}",
            f.name
        );
    }
}

#[test]
fn the_phase_two_corpus_still_decodes() {
    let frames = load("zstd-corpus.bin");
    assert_eq!(frames.len(), 294);
    check_valid(&frames, "corpus");
}

#[test]
fn every_level_with_and_without_checksum_and_size_up_to_five_mib() {
    let frames = load("zstd-corpus-extra.bin");
    assert!(frames.len() > 1800, "{}", frames.len());
    for needle in [
        "-L1--check-file",
        "-L19--no-check-pipe",
        "n5000000",
        "n2097152",
        "-n0-",
        "-n1-",
    ] {
        assert!(
            frames.iter().any(|f| f.name.contains(needle)),
            "no {needle}"
        );
    }
    check_valid(&frames, "extra");
}

fn skippable(low_nibble: u8, payload: &[u8]) -> Vec<u8> {
    let mut v = vec![0x50 | low_nibble, 0x2a, 0x4d, 0x18];
    v.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    v.extend_from_slice(payload);
    v
}

#[test]
fn several_frames_with_skippable_frames_between_them() {
    let all = load("zstd-corpus-extra.bin");
    let pick = |n: &str| all.iter().find(|f| f.name == n).unwrap();
    let parts = [
        pick("k0-n3000-L3--check-file"),
        pick("k2-n0-L1--no-check-pipe"),
        pick("k3-n100-L19--check-pipe"),
        pick("k1-n1-L7--no-check-file"),
    ];
    let mut joined = skippable(9, b"before");
    let mut want = Vec::new();
    for (i, f) in parts.iter().enumerate() {
        joined.extend_from_slice(&f.bytes);
        if i % 2 == 0 {
            joined.extend(skippable(i as u8, &vec![0xee; i * 40]));
        }
        want.extend(plain(f.kind, f.plain_len));
    }
    let (out, used) = decode_stream(StreamCodec::Zstd, &joined, 1 << 20).unwrap();
    assert!(out == want && used == joined.len());

    // The block path takes the first frame past the skippable one, and what
    // follows it is none of its business.
    let first = decode(Codec::Zstd, &joined, 3000).unwrap();
    assert_eq!(first, plain(parts[0].kind, parts[0].plain_len));

    // A bad checksum in the third frame fails the stream.
    let mut bad = joined.clone();
    let third_checksum = joined.len() - parts[3].bytes.len() - skippable(2, &[0xee; 80]).len() - 1;
    bad[third_checksum] ^= 1;
    assert!(decode_stream(StreamCodec::Zstd, &bad, 1 << 20).is_err());
}

#[test]
fn bytes_after_the_frame_are_left_alone() {
    let all = load("zstd-corpus.bin");
    let f = all
        .iter()
        .find(|f| f.name == "k0-n4096-3--check-file")
        .unwrap();
    let mut padded = f.bytes.clone();
    padded.extend_from_slice(&[0u8; 100]);
    // A filesystem pads a compressed block to its own boundary, so the block
    // decoders ignore what follows the frame, and the stream decoder reports
    // how many bytes the frames took (C zstd's command line refuses such input).
    assert_eq!(
        decode(Codec::Zstd, &padded, 4096).unwrap(),
        plain(f.kind, 4096)
    );
    let (_, used) = decode_stream(StreamCodec::Zstd, &padded, 1 << 16).unwrap();
    assert_eq!(used, f.bytes.len());
}

#[test]
fn a_frame_that_declares_more_than_the_caller_allows_fails_before_decoding() {
    // An 8-byte content size of 2^40 followed by one tiny raw block.
    let mut huge = vec![0x28, 0xb5, 0x2f, 0xfd, 0xe0, 0, 0, 0, 0, 0, 1, 0, 0];
    huge.extend_from_slice(&[0x09, 0, 0, 1]);
    let e = decode_into(Codec::Zstd, &huge, &mut [0u8; 16]).unwrap_err();
    assert!(!matches!(e, FoldError::Io(_)), "{e:?}");
    assert!(decode(Codec::Zstd, &huge, 16).is_err());
    assert!(decode_stream(StreamCodec::Zstd, &huge, 1 << 20).is_err());

    // A frame that declares 100 bytes but whose buffer holds 99 is the buffer
    // error, not a decode.
    let all = load("zstd-corpus.bin");
    let f = all
        .iter()
        .find(|f| f.name == "k0-n100-3--check-file")
        .unwrap();
    let e = decode_into(Codec::Zstd, &f.bytes, &mut [0u8; 99]).unwrap_err();
    assert!(
        matches!(e, FoldError::FileTooLarge { max: 99, .. }),
        "{e:?}"
    );
}

#[test]
fn a_frame_whose_size_field_lies_is_refused_when_it_would_fit() {
    let all = load("zstd-corpus.bin");
    let f = all
        .iter()
        .find(|f| f.name == "k0-n100-3--no-check-file")
        .unwrap();
    // Single-segment frame: descriptor 0x20 plus fcs flag, size byte at index 5.
    assert_eq!(f.bytes[4] & 0xc0, 0);
    let mut lie = f.bytes.clone();
    lie[5] = 99;
    let mut buf = vec![0u8; 4096];
    assert!(decode_into(Codec::Zstd, &lie, &mut buf).is_err());
    assert!(decode(Codec::Zstd, &lie, 4096).is_err());
    assert!(decode_stream(StreamCodec::Zstd, &lie, 4096).is_err());
}

/// Frames that declare a content size of 2^64-1 and hold one byte or 82,432: Raw
/// and run-length blocks, no checksum. C zstd takes that size to mean none is
/// declared and decodes all three. `fuzz_zstd_frame_checks` found them.
const ALL_ONES_SIZE: &[(&[u8], usize)] = &[
    (
        &[
            0x28, 0xb5, 0x2f, 0xfd, 0xd0, 0x3b, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            0x09, 0x00, 0x00, 0x00,
        ],
        1,
    ),
    (
        &[
            0x28, 0xb5, 0x2f, 0xfd, 0xd0, 0x44, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            0x09, 0x00, 0x00, 0x13,
        ],
        1,
    ),
    (
        &[
            0x28, 0xb5, 0x2f, 0xfd, 0xd0, 0x52, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            0x03, 0x10, 0x0a, 0x32,
        ],
        82_432,
    ),
];

#[test]
fn a_declared_size_of_all_ones_is_a_size_the_frame_does_not_have() {
    for &(frame, holds) in ALL_ONES_SIZE {
        let mut buf = vec![0u8; 1 << 20];
        for refused in [
            decode_into(Codec::Zstd, frame, &mut buf).map(drop),
            decode(Codec::Zstd, frame, 1 << 20).map(drop),
            decode_stream(StreamCodec::Zstd, frame, 1 << 20).map(drop),
        ] {
            assert!(
                matches!(refused, Err(FoldError::FileTooLarge { .. })),
                "{refused:?}"
            );
        }
        // With no cap to be over, the decoded size is what gives it away.
        #[cfg(target_pointer_width = "64")]
        {
            let e = decode_stream(StreamCodec::Zstd, frame, usize::MAX).unwrap_err();
            assert!(
                matches!(e, FoldError::Corrupt("zstd_content_size")),
                "{e:?}"
            );
        }
        // Only the size field is at fault: The true size there decodes.
        let mut honest = frame.to_vec();
        honest[6..14].copy_from_slice(&(holds as u64).to_le_bytes());
        assert_eq!(decode_into(Codec::Zstd, &honest, &mut buf).unwrap(), holds);
    }
}

/// Damaged frames with a run-length literals section and one sequence coded
/// with the predefined tables, carrying neither a checksum nor a content size.
/// C zstd 1.5.7 refuses all five ("Data corruption detected"), ruzstd decodes
/// them, and nothing above the decoder has anything to hold them against (see
/// the README). Accepting them is pinned so that a change shows up.
const UNCHECKABLE_RLE_LITERALS: &[&[u8]] = &[
    &[
        0x28, 0xb5, 0x2f, 0xfd, 0x00, 0x48, 0x54, 0x00, 0x00, 0xe5, 0x00, 0x00, 0x01, 0x00, 0xfb,
        0xff, 0x39, 0xc0, 0x02, 0x02, 0x00, 0x10, 0x00, 0x03, 0x9f, 0x04, 0x00,
    ],
    &[
        0x28, 0xb5, 0x2f, 0xfd, 0x00, 0x48, 0x4c, 0x00, 0x00, 0x69, 0x00, 0x01, 0x00, 0xfc, 0xff,
        0x39, 0x10, 0x02, 0x02, 0x00, 0x10, 0x00, 0x03, 0x9f, 0x04, 0x00,
    ],
    &[
        0x28, 0xb5, 0x2f, 0xfd, 0x00, 0x48, 0x4c, 0x00, 0x00, 0x21, 0x00, 0x01, 0x00, 0xfc, 0xff,
        0x39, 0x10, 0x02, 0x02, 0x00, 0x10, 0x00, 0x03, 0x9f, 0x04, 0x00,
    ],
    &[
        0x28, 0xb5, 0x2f, 0xfd, 0x00, 0x48, 0x54, 0x00, 0x00, 0x95, 0x00, 0x00, 0x01, 0x00, 0xfb,
        0xff, 0x39, 0xc0, 0x02, 0x02, 0x00, 0x10, 0x00, 0x03, 0x9f, 0x04, 0x00,
    ],
    &[
        0x28, 0xb5, 0x2f, 0xfd, 0x00, 0x48, 0x4c, 0x00, 0x00, 0xa1, 0x00, 0x01, 0x00, 0xfc, 0xff,
        0x39, 0x10, 0x02, 0x02, 0x00, 0x10, 0x00, 0x03, 0x9f, 0x04, 0x00,
    ],
];

#[test]
fn corrupt_rle_literal_frames_with_nothing_to_check_are_still_accepted_by_ruzstd() {
    let mut buf = vec![0u8; 1 << 20];
    for (i, frame) in UNCHECKABLE_RLE_LITERALS.iter().enumerate() {
        assert_eq!(accepted(frame, &mut buf), !ZRIP, "frame {i}");
    }
}
