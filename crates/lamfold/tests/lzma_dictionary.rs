//! The dictionary an LZMA stream declares is bounded on its own terms, and
//! every dictionary the real tools write is accepted whatever the output cap.
//!
//! The fixtures are tiny inputs compressed by `xz` 5.8.1 (`xz --format=lzma
//! -N` and, through a pipe so the encoder can't shrink the dictionary to the
//! input, `xz -N`).

#![cfg(feature = "codec-xz")]

use lamfold::{
    decode_stream, decode_stream_with_dict_limit, FoldError, StreamCodec,
    DEFAULT_MAX_LZMA_DICT_BYTES,
};

const PLAIN: &[u8] =
    b"lamfold dictionary fixture\nlamfold dictionary fixture\nlamfold dictionary fixture\n";

/// `xz --format=lzma -N`: The preset, its dictionary in bytes, the file.
const LZMA_PRESETS: &[(u32, usize, &[u8])] = &[
    (0, 256 << 10, include_bytes!("fixtures/preset0.lzma")),
    (1, 1 << 20, include_bytes!("fixtures/preset1.lzma")),
    (2, 2 << 20, include_bytes!("fixtures/preset2.lzma")),
    (3, 4 << 20, include_bytes!("fixtures/preset3.lzma")),
    (5, 8 << 20, include_bytes!("fixtures/preset5.lzma")),
    (7, 16 << 20, include_bytes!("fixtures/preset7.lzma")),
    (8, 32 << 20, include_bytes!("fixtures/preset8.lzma")),
    (9, 64 << 20, include_bytes!("fixtures/preset9.lzma")),
];

fn declared_dict(lzma_alone: &[u8]) -> usize {
    u32::from_le_bytes([lzma_alone[1], lzma_alone[2], lzma_alone[3], lzma_alone[4]]) as usize
}

#[test]
fn fixtures_declare_the_dictionary_of_their_preset() {
    for &(preset, dict, file) in LZMA_PRESETS {
        assert_eq!(declared_dict(file), dict, "preset {preset}");
    }
}

#[test]
fn every_real_tool_dictionary_decodes_at_a_small_output_cap() {
    for &(preset, _, file) in LZMA_PRESETS {
        for cap in [PLAIN.len(), 4096, 1 << 20] {
            let (out, used) = decode_stream(StreamCodec::Lzma, file, cap)
                .unwrap_or_else(|e| panic!("preset {preset} at cap {cap}: {e}"));
            assert_eq!(out, PLAIN, "preset {preset}");
            assert_eq!(used, file.len(), "preset {preset}");
        }
    }
}

#[test]
fn the_default_covers_the_highest_preset() {
    assert_eq!(DEFAULT_MAX_LZMA_DICT_BYTES, 64 << 20);
}

#[test]
fn the_dictionary_cap_is_independent_of_the_output_cap() {
    let preset9 = LZMA_PRESETS[7].2;
    let huge_cap = 512 << 20;
    assert!(matches!(
        decode_stream_with_dict_limit(StreamCodec::Lzma, preset9, huge_cap, 32 << 20),
        Err(FoldError::Decompress(_))
    ));
    assert!(decode_stream_with_dict_limit(StreamCodec::Lzma, preset9, 4096, 64 << 20).is_ok());
}

#[test]
fn the_dictionary_cap_is_exact_at_its_boundary() {
    let preset9 = LZMA_PRESETS[7].2;
    let dict = declared_dict(preset9);
    assert!(decode_stream_with_dict_limit(StreamCodec::Lzma, preset9, 4096, dict).is_ok());
    assert!(matches!(
        decode_stream_with_dict_limit(StreamCodec::Lzma, preset9, 4096, dict - 1),
        Err(FoldError::Decompress(_))
    ));
}

#[test]
fn a_four_gigabyte_dictionary_is_refused_at_any_output_cap() {
    // props 0x5d, dictionary 0xfd2f2828 (about 4.2 GB), unknown size.
    let header = [
        0x5d, 0x28, 0x28, 0x2f, 0xfd, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0, 0, 0,
    ];
    for cap in [4096, 1 << 29] {
        assert!(decode_stream(StreamCodec::Lzma, &header, cap).is_err());
    }
}
