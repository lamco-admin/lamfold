//! A read decodes only the pclusters it needs. Before the per-pcluster path, a
//! read of one block of a compressed file read and decoded the whole file, so
//! the bytes taken from the source were the whole compressed image.

#![cfg(feature = "lz4")]

#[macro_use]
#[path = "support/fixture.rs"]
mod fixture;

#[path = "support/counting_source.rs"]
mod counting_source;

use counting_source::CountingSource;
use lamfold::{BlockCache, FoldFrontend, NoVerifier, SubstrateCtx};
use lamfold_erofs::Erofs;

fn full_index() -> &'static [u8] {

    fixture!("comp.erofs")

}
fn full_payload() -> &'static [u8] {
    fixture!("comp.payload")
}
fn compact_index() -> &'static [u8] {
    fixture!("comp_lz4.erofs")
}
fn compact_payload() -> &'static [u8] {
    fixture!("comp_multi.payload")
}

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
        full_index(),
        "comp.bin",
        full_payload(),
        full_payload().len() - 4096,
    );
    assert!(
        cost <= 16 * 1024,
        "a 4 KiB read took {cost} bytes of a {} byte image",
        full_index().len()
    );
}

#[test]
fn one_block_of_a_compact_index_file_reads_a_fraction_of_the_image() {
    let off = compact_payload().len() - 4096;
    let cost = one_block_cost(compact_index(), "payload.bin", compact_payload(), off);
    assert!(
        cost <= 16 * 1024,
        "a 4 KiB read took {cost} bytes of a {} byte image",
        compact_index().len()
    );
}
