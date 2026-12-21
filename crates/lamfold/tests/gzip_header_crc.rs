//! A gzip header that carries a CRC16 (FHCRC, RFC 1952 section 2.3.1) is
//! checked against it.

#![cfg(feature = "codec-deflate")]

use lamfold::{decode_stream, FoldError, StreamCodec};

/// A member with FNAME and FHCRC set, written with Python's zlib.
const MEMBER: &[u8] = &[
    0x1f, 0x8b, 0x08, 0x0a, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x6e, 0x61, 0x6d, 0x65, 0x00, 0x21,
    0x85, 0xcb, 0x48, 0x4d, 0x4c, 0x49, 0x2d, 0x52, 0x48, 0xce, 0x48, 0x4d, 0xce, 0x2e, 0x2e, 0xcd,
    0x55, 0x28, 0x48, 0xac, 0xcc, 0xc9, 0x4f, 0x4c, 0xd1, 0x51, 0xc8, 0xc0, 0x2e, 0xc1, 0x05, 0x00,
    0x59, 0x26, 0x56, 0xdf, 0x31, 0x00, 0x00, 0x00,
];
/// Where the header's CRC16 sits: After the ten fixed bytes and "name\0".
const HCRC_AT: usize = 15;

#[test]
fn the_header_crc_is_checked() {
    let (out, used) = decode_stream(StreamCodec::Gzip, MEMBER, 1024).unwrap();
    assert_eq!(out, b"header checksum payload, header checksum payload\n");
    assert_eq!(used, MEMBER.len());

    // A flip in the checksum itself, and in header fields it covers.
    for at in [HCRC_AT, HCRC_AT + 1, 4, 9, 10] {
        let mut bad = MEMBER.to_vec();
        bad[at] ^= 1;
        let got = decode_stream(StreamCodec::Gzip, &bad, 1024);
        assert!(
            matches!(got, Err(FoldError::Corrupt("gzip_header_crc"))),
            "flip at {at}: {:?}",
            got.map(|(out, _)| out.len())
        );
    }
    // A header cut inside its checksum.
    assert!(matches!(
        decode_stream(StreamCodec::Gzip, &MEMBER[..HCRC_AT + 1], 1024),
        Err(FoldError::Corrupt("gzip_header"))
    ));
}
