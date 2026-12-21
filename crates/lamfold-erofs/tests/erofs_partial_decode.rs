//! A read decodes only the pclusters it needs. Before the per-pcluster path, a
//! read of one block of a compressed file read and decoded the whole file, so
//! the bytes taken from the source were the whole compressed image.

#![cfg(feature = "lz4")]

#[path = "support/counting_source.rs"]
mod counting_source;

use counting_source::CountingSource;
use lamfold::{BlockCache, FoldFrontend, NoVerifier, SubstrateCtx};
use lamfold_erofs::Erofs;

const FULL_INDEX: &[u8] = include_bytes!("fixtures/comp.erofs");
const FULL_PAYLOAD: &[u8] = include_bytes!("fixtures/comp.payload");
const COMPACT_INDEX: &[u8] = include_bytes!("fixtures/comp_lz4.erofs");
const COMPACT_PAYLOAD: &[u8] = include_bytes!("fixtures/comp_multi.payload");

fn one_block_cost(img: &'static [u8], file: &str, payload: &[u8], off: usize) -> u64 {
    let (src, bytes) = CountingSource::new(img);
    let mut cache = BlockCache::new(0);
    let nov = NoVerifier;
    let mut cx = SubstrateCtx {
        cache: &mut cache,
        verifier: &nov,
    };
    let mut fs = Erofs::open(src, &mut cx).unwrap();
    let root = fs.root();
    let node = fs.lookup(root, file, &mut cx).unwrap().unwrap();
    let after_open = bytes.get();
    let mut buf = vec![0u8; 4096];
    let n = fs.read_at(node, off as u64, &mut buf, &mut cx).unwrap();
    assert_eq!(n, 4096);
    assert_eq!(&buf[..], &payload[off..off + 4096]);
    bytes.get() - after_open
}

#[test]
fn one_block_of_a_full_index_file_reads_a_fraction_of_the_image() {
    let cost = one_block_cost(
        FULL_INDEX,
        "comp.bin",
        FULL_PAYLOAD,
        FULL_PAYLOAD.len() - 4096,
    );
    assert!(
        cost <= 16 * 1024,
        "a 4 KiB read took {cost} bytes of a {} byte image",
        FULL_INDEX.len()
    );
}

#[test]
fn one_block_of_a_compact_index_file_reads_a_fraction_of_the_image() {
    let off = COMPACT_PAYLOAD.len() - 4096;
    let cost = one_block_cost(COMPACT_INDEX, "payload.bin", COMPACT_PAYLOAD, off);
    assert!(
        cost <= 16 * 1024,
        "a 4 KiB read took {cost} bytes of a {} byte image",
        COMPACT_INDEX.len()
    );
}
