//! The dictionary an xz stream declares is bounded on every xz entry point,
//! and every dictionary the real tools write is accepted.
//!
//! `preset*.xz` are tiny inputs piped through `xz -N` (a pipe, so the encoder
//! can't shrink the dictionary to the input) by xz 5.8.1. The `xz-dict-*` files
//! declare a 1 GiB and a 4 GiB dictionary (the largest the format can name) in
//! 96 bytes.

#![cfg(feature = "codec-xz")]

use lamfold::{
    decode, decode_stream, decode_stream_with_dict_limit, decode_with_dict_limit,
    microlzma_block_decode, microlzma_block_decode_with_dict_limit, Codec, FoldError, StreamCodec,
    DEFAULT_MAX_LZMA_DICT_BYTES,
};

const PLAIN: &[u8] =
    b"lamfold dictionary fixture\nlamfold dictionary fixture\nlamfold dictionary fixture\n";

/// `xz -N`: The preset, its dictionary in bytes, the file.
const XZ_PRESETS: &[(u32, usize, &[u8])] = &[
    (0, 256 << 10, include_bytes!("fixtures/preset0.xz")),
    (3, 4 << 20, include_bytes!("fixtures/preset3.xz")),
    (6, 8 << 20, include_bytes!("fixtures/preset6.xz")),
    (9, 64 << 20, include_bytes!("fixtures/preset9.xz")),
];
const ONE_GIB: &[u8] = include_bytes!("fixtures/xz-dict-1gib.xz");
const FOUR_GIB: &[u8] = include_bytes!("fixtures/xz-dict-4gib.xz");

fn is_dictionary_refusal<T: core::fmt::Debug>(r: Result<T, FoldError>) -> bool {
    matches!(
        r,
        Err(FoldError::Decompress("lzma dictionary over the limit"))
    )
}

#[test]
fn every_real_tool_dictionary_decodes_by_stream_and_by_block() {
    for &(preset, _, file) in XZ_PRESETS {
        let (out, used) = decode_stream(StreamCodec::Xz, file, 4096)
            .unwrap_or_else(|e| panic!("preset {preset} stream: {e}"));
        assert_eq!(out, PLAIN, "preset {preset}");
        assert_eq!(used, file.len(), "preset {preset}");
        let out = decode(Codec::Xz, file, PLAIN.len())
            .unwrap_or_else(|e| panic!("preset {preset} block: {e}"));
        assert_eq!(out, PLAIN, "preset {preset}");
    }
}

#[test]
fn a_dictionary_over_the_cap_is_refused_whatever_the_output_cap() {
    for huge in [ONE_GIB, FOUR_GIB] {
        for cap in [4096, 16 << 20] {
            assert!(is_dictionary_refusal(decode_stream(
                StreamCodec::Xz,
                huge,
                cap
            )));
            assert!(is_dictionary_refusal(decode(Codec::Xz, huge, cap)));
        }
        assert!(is_dictionary_refusal(decode_stream(
            StreamCodec::Xz,
            huge,
            usize::MAX
        )));
    }
}

#[test]
fn the_cap_is_configurable_and_independent_of_the_output_cap() {
    let (_, _, preset9) = XZ_PRESETS[3];
    assert!(is_dictionary_refusal(decode_stream_with_dict_limit(
        StreamCodec::Xz,
        preset9,
        512 << 20,
        32 << 20
    )));
    assert!(is_dictionary_refusal(decode_with_dict_limit(
        Codec::Xz,
        preset9,
        PLAIN.len(),
        32 << 20
    )));
    assert!(decode_stream_with_dict_limit(StreamCodec::Xz, preset9, 4096, 64 << 20).is_ok());
    assert!(decode_with_dict_limit(Codec::Xz, preset9, PLAIN.len(), 64 << 20).is_ok());
    let raised = decode_stream_with_dict_limit(StreamCodec::Xz, ONE_GIB, 4096, 1 << 30);
    assert_eq!(raised.unwrap().0, PLAIN);
}

#[test]
fn the_cap_accepts_a_dictionary_equal_to_it() {
    for &(preset, dict, file) in XZ_PRESETS {
        assert!(
            decode_stream_with_dict_limit(StreamCodec::Xz, file, 4096, dict).is_ok(),
            "preset {preset} at its own dictionary"
        );
        assert!(
            is_dictionary_refusal(decode_stream_with_dict_limit(
                StreamCodec::Xz,
                file,
                4096,
                dict / 2
            )),
            "preset {preset} under half its dictionary"
        );
    }
}

#[test]
fn the_default_cap_is_the_highest_preset() {
    assert_eq!(DEFAULT_MAX_LZMA_DICT_BYTES, XZ_PRESETS[3].1);
}

#[test]
fn trailing_bytes_are_not_counted_as_the_stream() {
    for &(preset, _, file) in XZ_PRESETS {
        let mut padded = file.to_vec();
        padded.extend_from_slice(b"07070100");
        let (out, used) = decode_stream(StreamCodec::Xz, &padded, 4096).unwrap();
        assert_eq!(out, PLAIN, "preset {preset}");
        assert_eq!(used, file.len(), "preset {preset}");
    }
}

#[test]
fn a_truncated_stream_is_an_error() {
    let (_, _, file) = XZ_PRESETS[0];
    assert!(decode_stream(StreamCodec::Xz, &file[..file.len() - 20], 4096).is_err());
    assert!(decode_stream(StreamCodec::Xz, &file[..10], 4096).is_err());
}

#[test]
fn microlzma_refuses_a_window_over_the_cap() {
    // props 0x5d (lc 3, lp 0, pb 2); the content is irrelevant, because the
    // window is refused before any of it is read.
    let span = [0xa2, 0, 0, 0, 0, 0, 0];
    assert!(is_dictionary_refusal(microlzma_block_decode(
        &span,
        0x5d,
        1 << 30,
        64
    )));
    assert!(is_dictionary_refusal(microlzma_block_decode(
        &span,
        0x5d,
        u32::MAX,
        64
    )));
    assert!(is_dictionary_refusal(
        microlzma_block_decode_with_dict_limit(&span, 0x5d, 8 << 20, 64, 4 << 20)
    ));
    assert!(!is_dictionary_refusal(
        microlzma_block_decode_with_dict_limit(&span, 0x5d, 8 << 20, 64, 8 << 20)
    ));
}
