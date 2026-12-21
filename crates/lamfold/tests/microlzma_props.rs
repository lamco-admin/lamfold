//! The first byte of a MicroLZMA span holds the stream's LZMA properties,
//! inverted. A caller's `props` that says otherwise is refused, since decoding
//! with it gives wrong bytes.

#![cfg(feature = "codec-xz")]

use lamfold::{
    microlzma_block_decode, microlzma_block_decode_into,
    microlzma_block_decode_prefix_into_with_dict_limit, FoldError,
};

/// Raw LZMA1 with lc=4, lp=0, pb=0 (properties byte 4) from Python's liblzma,
/// its leading 0x00 replaced by `!4`.
const SPAN: &[u8] = &[
    0xfb, 0x36, 0x9b, 0x1b, 0xbf, 0x97, 0x02, 0x31, 0x7d, 0x00, 0xef, 0x94, 0xb1, 0x39, 0x63, 0xa5,
    0xf1, 0x82, 0x65, 0xad, 0x9a, 0xbf, 0x94, 0xee, 0xa6, 0xf9, 0x46, 0x2e, 0x19, 0x84, 0x36, 0xf7,
    0x85, 0x8a, 0xaa, 0x1b, 0xee, 0x0c, 0xec, 0x88, 0x47, 0xd8, 0x0d, 0x05, 0x05, 0x32, 0x68, 0x3b,
    0x5c, 0xd8, 0xdc, 0xb1, 0xa3, 0xbd, 0x15, 0x4b, 0x31, 0x68, 0x7e, 0x9d, 0x89, 0x0f, 0x8d, 0xa3,
    0xc7, 0x3b, 0x71, 0xd1, 0x6f, 0x27, 0xe5, 0x4f, 0xe7, 0x5f, 0xff, 0xf0, 0x37, 0x80, 0x00,
];
const DICT: u32 = 1 << 20;

fn mismatch<T>(got: Result<T, FoldError>) -> bool {
    matches!(
        got,
        Err(FoldError::Decompress(
            "erofs microlzma: properties byte mismatch"
        ))
    )
}

#[test]
fn props_that_disagree_with_the_span_are_refused() {
    let plain = b"microlzma payload: the quick brown fox jumps over the lazy dog. ".repeat(20);
    assert_eq!(
        microlzma_block_decode(SPAN, 4, DICT, plain.len()).unwrap(),
        plain
    );
    let mut out = vec![0u8; plain.len()];
    for props in [0x5d, 0, 3, 5] {
        let vec = microlzma_block_decode(SPAN, props, DICT, plain.len());
        assert!(mismatch(vec), "props {props}");
        let into = microlzma_block_decode_into(SPAN, props, DICT, &mut out);
        assert!(mismatch(into), "props {props}");
        let prefix = microlzma_block_decode_prefix_into_with_dict_limit(
            SPAN,
            props,
            DICT,
            &mut out[..100],
            1 << 23,
        );
        assert!(mismatch(prefix), "props {props}");
    }
}

/// Four bytes encoded with lc=0, lp=0, pb=0: Decoded with 0x5d they came back
/// as four other bytes, with no error.
#[test]
fn a_mismatch_the_decoder_cannot_see_is_refused() {
    const SHORT: &[u8] = &[
        0xff, 0x36, 0x9b, 0x94, 0x80, 0xfb, 0x12, 0x04, 0x1f, 0xff, 0xf9, 0x50, 0xe0, 0x00,
    ];
    assert_eq!(microlzma_block_decode(SHORT, 0, DICT, 4).unwrap(), b"micr");
    let got = microlzma_block_decode(SHORT, 0x5d, DICT, 4);
    assert!(mismatch(got));
}
