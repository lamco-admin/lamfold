//! `decode` treats `expected_len` alike for every codec: The data may be
//! shorter, and comes back at its own length, but never longer.

#![cfg(all(
    feature = "codec-deflate",
    feature = "codec-lz4",
    feature = "codec-xz",
    feature = "codec-lzo",
    any(feature = "codec-zstd", feature = "codec-zstd-zrip")
))]

use lamfold::{decode, decode_into, Codec};

/// Each codec's encoding of the same plain bytes.
fn encodings() -> (Vec<u8>, Vec<(Codec, Vec<u8>)>) {
    let xz = std::fs::read("tests/fixtures/preset0.xz").unwrap();
    let plain = decode(Codec::Xz, &xz, 1 << 20).unwrap();
    let all = vec![
        (
            Codec::Deflate,
            miniz_oxide::deflate::compress_to_vec(&plain, 6),
        ),
        (
            Codec::Zlib,
            miniz_oxide::deflate::compress_to_vec_zlib(&plain, 6),
        ),
        (Codec::Lz4, lz4_flex::block::compress(&plain)),
        (
            Codec::Zstd,
            ruzstd::encoding::compress_to_vec(
                &plain[..],
                ruzstd::encoding::CompressionLevel::Fastest,
            ),
        ),
        (Codec::Lzo, lzokay::compress::compress(&plain).unwrap()),
        (Codec::Xz, xz),
    ];
    (plain, all)
}

#[test]
fn shorter_than_expected_is_returned_and_longer_is_refused() {
    let (plain, all) = encodings();
    let len = plain.len();
    assert!(len > 1);
    for (codec, input) in all {
        assert_eq!(decode(codec, &input, len).unwrap(), plain, "{codec:?}");
        // A squashfs metadata block or a file's last data block is shorter
        // than the bound the frontend passes.
        assert_eq!(
            decode(codec, &input, len + 100).unwrap(),
            plain,
            "{codec:?}"
        );
        for short in [len - 1, len / 2, 0] {
            let got = decode(codec, &input, short);
            assert!(
                got.is_err(),
                "{codec:?} cut to {short}: {:?}",
                got.map(|v| v.len())
            );
        }
    }
}

#[test]
fn a_cut_xz_stream_is_not_its_prefix() {
    let xz = std::fs::read("tests/fixtures/preset0.xz").unwrap();
    let len = decode(Codec::Xz, &xz, 1 << 20).unwrap().len();
    for keep in 0..xz.len() {
        for expected in [len, len + 100] {
            let got = decode(Codec::Xz, &xz[..keep], expected);
            assert!(
                got.is_err(),
                "cut to {keep} bytes, expected_len {expected}: {:?}",
                got.map(|v| v.len())
            );
        }
    }
}

/// The empty LZO1X stream is the end marker alone. `11 11 00 00`, which
/// lzokay's compressor writes for no input, isn't one: liblzo2 refuses it too.
#[test]
fn the_empty_lzo_stream_is_the_end_marker() {
    assert_eq!(decode(Codec::Lzo, &[0x11, 0, 0], 0).unwrap(), b"");
    assert_eq!(decode_into(Codec::Lzo, &[0x11, 0, 0], &mut []).unwrap(), 0);
    assert!(decode(Codec::Lzo, &[0x11, 0x11, 0, 0], 0).is_err());
}
