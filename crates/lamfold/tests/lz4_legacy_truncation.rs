//! A legacy LZ4 stream cut inside a block is an error, not a shorter stream.

#![cfg(feature = "codec-lz4")]

use lamfold::{decode_stream, FoldError, StreamCodec};

fn stream(blocks: &[&[u8]]) -> Vec<u8> {
    let mut s = vec![0x02, 0x21, 0x4c, 0x18];
    for block in blocks {
        let comp = lz4_flex::block::compress(block);
        s.extend_from_slice(&(comp.len() as u32).to_le_bytes());
        s.extend_from_slice(&comp);
    }
    s
}

#[test]
fn a_cut_block_is_not_the_end_of_the_stream() {
    let first = vec![b'a'; 4096];
    let second: Vec<u8> = (0..4096u32).flat_map(u32::to_le_bytes).collect();
    let whole = stream(&[&first, &second]);
    let after_first = stream(&[&first]).len();
    assert_eq!(
        decode_stream(StreamCodec::Lz4Legacy, &whole, 1 << 20)
            .unwrap()
            .0
            .len(),
        first.len() + second.len()
    );
    // Every cut that leaves the second block's size field whole.
    for keep in after_first + 4..whole.len() {
        let got = decode_stream(StreamCodec::Lz4Legacy, &whole[..keep], 1 << 20);
        assert!(
            matches!(got, Err(FoldError::Corrupt("lz4_legacy_truncated"))),
            "cut to {keep}: {:?}",
            got.map(|(out, used)| (out.len(), used))
        );
    }
    // What can't be a block size still ends the stream.
    for tail in [&b""[..], b"\0\0\0\0", b"070701rest", b"xy"] {
        let input = [&whole[..], tail].concat();
        let (_, used) = decode_stream(StreamCodec::Lz4Legacy, &input, 1 << 20).unwrap();
        assert_eq!(used, whole.len(), "{tail:?}");
    }
}
