//! `decode_into` and the other `_into` entry points against their `Vec`
//! counterparts: the same bytes on a buffer that fits, and an error (never a
//! panic, never a silent cut) on one that doesn't.

use lamfold::{decode_into, Codec, FoldError};

// `xz --format=raw --lzma1=preset=6,dict=1MiB,lc=3,lp=0,pb=2` of PAYLOAD. The raw
// stream's first byte is the 0x00 the MicroLZMA span replaces with its discard
// slot.
#[cfg(feature = "codec-xz")]
const MICROLZMA_RAW: &[u8] = &[
    0x00, 0x36, 0x9a, 0x48, 0x8e, 0x63, 0xfd, 0x31, 0xda, 0x65, 0xd4, 0x7a, 0x14, 0x84, 0x27, 0xca,
    0xae, 0xa6, 0xa7, 0xc1, 0x4e, 0x69, 0x75, 0x92, 0x90, 0x09, 0x94, 0x79, 0x55, 0xfe, 0x5e, 0x52,
    0xe9, 0xc7, 0xd1, 0x98, 0x89, 0xf0, 0x7f, 0xc1, 0xf2, 0xef, 0x34, 0xf2, 0x41, 0xcb, 0xc5, 0x52,
    0x74, 0x2d, 0x03, 0xb0, 0xf1, 0x84, 0xc0, 0x6f, 0xa1, 0xc4, 0xc6, 0x0b, 0x3d, 0xc2, 0x0f, 0xc6,
    0xaa, 0x7f, 0x7f, 0xc7, 0xdd, 0xbb, 0xd6, 0x59, 0x63, 0xff, 0xff, 0x63, 0x2c, 0x00, 0x00,
];

#[cfg(feature = "codec-xz")]
const XZ_PAYLOAD: &[u8] = &[
    0xfd, 0x37, 0x7a, 0x58, 0x5a, 0x00, 0x00, 0x04, 0xe6, 0xd6, 0xb4, 0x46, 0x04, 0xc0, 0x50, 0x80,
    0x0a, 0x21, 0x01, 0x16, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x2d, 0x8a, 0xaa, 0xa6,
    0xe0, 0x04, 0xff, 0x00, 0x48, 0x5d, 0x00, 0x36, 0x9a, 0x48, 0x8e, 0x63, 0xfd, 0x31, 0xda, 0x65,
    0xd4, 0x7a, 0x14, 0x84, 0x27, 0xca, 0xae, 0xa6, 0xa7, 0xc1, 0x4e, 0x69, 0x75, 0x92, 0x90, 0x09,
    0x94, 0x79, 0x55, 0xfe, 0x5e, 0x52, 0xe9, 0xc7, 0xd1, 0x98, 0x89, 0xf0, 0x7f, 0xc1, 0xf2, 0xef,
    0x34, 0xf2, 0x41, 0xcb, 0xc5, 0x52, 0x74, 0x2d, 0x03, 0xb0, 0xf1, 0x84, 0xc0, 0x6f, 0xa1, 0xc4,
    0xc6, 0x0b, 0x3d, 0xc2, 0x0f, 0xc6, 0xaa, 0x7f, 0x7f, 0xc7, 0xdd, 0xba, 0x88, 0x2b, 0x00, 0x00,
    0x35, 0xf8, 0xad, 0x9c, 0x45, 0xbe, 0xc8, 0x7b, 0x00, 0x01, 0x6c, 0x80, 0x0a, 0x00, 0x00, 0x00,
    0x0a, 0x4b, 0x38, 0x62, 0xb1, 0xc4, 0x67, 0xfb, 0x02, 0x00, 0x00, 0x00, 0x00, 0x04, 0x59, 0x5a,
];

#[cfg(feature = "codec-xz")]
fn payload() -> Vec<u8> {
    b"microlzma payload: the quick brown fox jumps over the lazy dog. ".repeat(20)
}

#[cfg(any(
    feature = "codec-deflate",
    feature = "codec-lz4",
    feature = "codec-lzo",
    feature = "codec-zstd",
    feature = "codec-zstd-zrip"
))]
fn sample(len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| {
            if i % 7 < 4 {
                b'a' + (i % 13) as u8
            } else {
                (i * 31 % 251) as u8
            }
        })
        .collect()
}

#[cfg(any(
    feature = "codec-deflate",
    feature = "codec-lz4",
    feature = "codec-lzo",
    feature = "codec-xz",
    feature = "codec-zstd",
    feature = "codec-zstd-zrip"
))]
fn is_too_small(e: &FoldError, capacity: usize) -> bool {
    matches!(e, FoldError::FileTooLarge { size, max }
        if *max == capacity as u64 && *size == capacity as u64 + 1)
}

/// Every way a buffer can relate to the data: exact, roomy, one short, empty.
#[cfg(any(
    feature = "codec-deflate",
    feature = "codec-lz4",
    feature = "codec-lzo",
    feature = "codec-xz",
    feature = "codec-zstd",
    feature = "codec-zstd-zrip"
))]
fn check(codec: Codec, comp: &[u8], plain: &[u8]) {
    use lamfold::decode;

    let by_vec = decode(codec, comp, plain.len()).unwrap();
    assert_eq!(by_vec, plain, "{codec:?}: decode baseline");

    let mut exact = vec![0xaa; plain.len()];
    let n = decode_into(codec, comp, &mut exact).unwrap();
    assert_eq!(&exact[..n], plain, "{codec:?}: exact buffer");
    assert_eq!(n, plain.len());

    let mut roomy = vec![0xaa; plain.len() + 1000];
    let n = decode_into(codec, comp, &mut roomy).unwrap();
    assert_eq!(&roomy[..n], plain, "{codec:?}: roomy buffer");

    if !plain.is_empty() {
        let mut short = vec![0u8; plain.len() - 1];
        let e = decode_into(codec, comp, &mut short).unwrap_err();
        assert!(
            is_too_small(&e, short.len()),
            "{codec:?}: one short gave {e:?}"
        );

        let e = decode_into(codec, comp, &mut []).unwrap_err();
        assert!(is_too_small(&e, 0), "{codec:?}: empty buffer gave {e:?}");
    }
}

#[cfg(feature = "codec-deflate")]
#[test]
fn deflate_and_zlib_match_decode() {
    for len in [0, 1, 100, 4096, 100_000] {
        let plain = sample(len);
        check(
            Codec::Zlib,
            &miniz_oxide::deflate::compress_to_vec_zlib(&plain, 6),
            &plain,
        );
        check(
            Codec::Deflate,
            &miniz_oxide::deflate::compress_to_vec(&plain, 6),
            &plain,
        );
    }
}

#[cfg(feature = "codec-lz4")]
#[test]
fn lz4_matches_decode() {
    for len in [1, 100, 4096, 100_000] {
        let plain = sample(len);
        check(Codec::Lz4, &lz4_flex::block::compress(&plain), &plain);
    }
}

#[cfg(any(feature = "codec-zstd", feature = "codec-zstd-zrip"))]
#[test]
fn zstd_matches_decode() {
    use ruzstd::encoding::{compress_to_vec, CompressionLevel};
    for len in [0, 1, 100, 4096, 100_000] {
        let plain = sample(len);
        check(
            Codec::Zstd,
            &compress_to_vec(&plain[..], CompressionLevel::Fastest),
            &plain,
        );
    }
}

#[cfg(feature = "codec-lzo")]
#[test]
fn lzo_matches_decode() {
    for len in [1, 100, 4096, 100_000] {
        let plain = sample(len);
        check(
            Codec::Lzo,
            &lzokay::compress::compress(&plain).unwrap(),
            &plain,
        );
    }
}

#[cfg(feature = "codec-xz")]
#[test]
fn xz_matches_decode_and_refuses_a_short_buffer() {
    use lamfold::decode_into_with_dict_limit;
    check(Codec::Xz, XZ_PAYLOAD, &payload());
    // The dictionary cap still applies on this path.
    let mut out = vec![0u8; payload().len()];
    let e = decode_into_with_dict_limit(Codec::Xz, XZ_PAYLOAD, &mut out, 1024).unwrap_err();
    assert!(matches!(e, FoldError::Decompress(_)), "{e:?}");
}

#[cfg(feature = "codec-xz")]
#[test]
fn xz_garbage_and_truncation_are_errors_not_panics() {
    let mut out = vec![0u8; 4096];
    for cut in 0..XZ_PAYLOAD.len() {
        let _ = decode_into(Codec::Xz, &XZ_PAYLOAD[..cut], &mut out);
    }
    assert!(decode_into(Codec::Xz, b"not xz at all", &mut out).is_err());
}

#[cfg(feature = "codec-lz4")]
#[test]
fn lz4_dictionary_variant_matches() {
    use lamfold::{lz4_block_with_dict, lz4_block_with_dict_into};
    let dict = sample(2000);
    let plain: Vec<u8> = [&dict[500..1500], &sample(3000)[..]].concat();
    let comp = lz4_flex::block::compress_with_dict(&plain, &dict);
    let by_vec = lz4_block_with_dict(&comp, plain.len(), &dict).unwrap();
    assert_eq!(by_vec, plain);
    let mut out = vec![0u8; plain.len()];
    lz4_block_with_dict_into(&comp, &dict, &mut out).unwrap();
    assert_eq!(out, plain);
    // One byte short is the too-small error; one byte long is a short stream.
    let mut short = vec![0u8; plain.len() - 1];
    let e = lz4_block_with_dict_into(&comp, &dict, &mut short).unwrap_err();
    assert!(is_too_small(&e, short.len()), "{e:?}");
    let mut long = vec![0u8; plain.len() + 1];
    let e = lz4_block_with_dict_into(&comp, &dict, &mut long).unwrap_err();
    assert!(matches!(e, FoldError::Decompress(_)), "{e:?}");
}

#[cfg(feature = "codec-xz")]
#[test]
fn microlzma_variant_matches() {
    use lamfold::{microlzma_block_decode, microlzma_block_decode_into};
    let plain = payload();
    let mut span = MICROLZMA_RAW.to_vec();
    span[0] = 0xa2;
    let by_vec = microlzma_block_decode(&span, 0x5d, 1 << 20, plain.len()).unwrap();
    assert_eq!(by_vec, plain);
    let mut out = vec![0u8; plain.len()];
    microlzma_block_decode_into(&span, 0x5d, 1 << 20, &mut out).unwrap();
    assert_eq!(out, plain);
    // A stream that ends before the buffer is full is an error.
    let mut long = vec![0u8; plain.len() + 5000];
    assert!(microlzma_block_decode_into(&span[..40], 0x5d, 1 << 20, &mut long).is_err());
    assert!(microlzma_block_decode_into(&[], 0x5d, 1 << 20, &mut out).is_err());
}

#[test]
fn a_buffer_over_the_block_cap_is_refused_before_any_work() {
    let mut huge = vec![0u8; (lamfold::MAX_DECOMPRESSED_BLOCK_BYTES + 1) as usize];
    let e = decode_into(Codec::Zlib, &[0u8; 8], &mut huge).unwrap_err();
    assert!(matches!(e, FoldError::FileTooLarge { .. }), "{e:?}");
}

#[test]
fn garbage_never_panics_for_any_codec() {
    let garbage = [0xffu8, 0x00, 0x13, 0x37, 0x42, 0x99, 0x01, 0x80];
    let mut out = [0u8; 64];
    for c in [
        Codec::Deflate,
        Codec::Zlib,
        Codec::Lz4,
        Codec::Xz,
        Codec::Zstd,
        Codec::Lzo,
    ] {
        let _ = decode_into(c, &garbage, &mut out);
        let _ = decode_into(c, &[], &mut out);
    }
}
