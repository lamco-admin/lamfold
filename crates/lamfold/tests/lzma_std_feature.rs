//! The crate builds and decodes when something else in the build enables
//! lzma-rust2's `std` feature.
//!
//! The dev-dependency in `Cargo.toml` turns that feature on for this crate's
//! test builds. lzma-rust2 then re-exports nothing called `Read`, so a crate
//! that names `lzma_rust2::Read` fails to compile here with E0603. lamfold
//! drives the sans-I/O decoders instead and names no lzma-rust2 I/O trait.

#![cfg(feature = "codec-xz")]

use lamfold::{decode, decode_stream, Codec, StreamCodec};

#[test]
fn xz_and_lzma_decode_with_the_std_feature_enabled_elsewhere() {
    let xz = include_bytes!("fixtures/preset0.xz");
    let lzma = include_bytes!("fixtures/preset0.lzma");
    assert_eq!(
        decode_stream(StreamCodec::Xz, xz, 4096).unwrap().1,
        xz.len()
    );
    assert_eq!(
        decode_stream(StreamCodec::Lzma, lzma, 4096).unwrap().1,
        lzma.len()
    );
    assert!(!decode(Codec::Xz, xz, 4096).unwrap().is_empty());
}
