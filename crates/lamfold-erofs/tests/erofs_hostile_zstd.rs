//! A zstd pcluster that decodes to fewer bytes than the index says is refused.
//!
//! `fixtures/zstdshort3.erofs` (from `fixtures/craft-hostile.py zstdshort3`)
//! holds a 12288-byte file of three 4096-byte pclusters whose first zstd frame
//! decodes to 1000 bytes. Before the length check, a read of the first block came
//! back `Ok` with 1000 bytes of `A` and the next pcluster's `B`s shifted into
//! the rest, and every block after it was shifted too.

#![cfg(feature = "zstd")]

#[macro_use]
#[path = "support/fixture.rs"]
mod fixture;

use lamfold::{BlockCache, FoldError, FoldFrontend, NoVerifier, SliceSource, SubstrateCtx};
use lamfold_erofs::Erofs;

fn img() -> &'static [u8] {

    fixture!("zstdshort3.erofs")

}

#[test]
fn a_short_frame_is_an_error_not_shifted_bytes() {
    let mut cache = BlockCache::new(0);
    let nov = NoVerifier;
    let mut cx = SubstrateCtx {
        cache: &mut cache,
        verifier: &nov,
    };
    let mut fs = Erofs::open(SliceSource::new(img()), &mut cx).unwrap();
    let root = fs.root();
    let f = fs.lookup(root, "f", &mut cx).unwrap().unwrap();
    let mut buf = vec![0u8; 4096];
    let r = fs.read_at(f, 0, &mut buf, &mut cx);
    assert!(matches!(r, Err(FoldError::Corrupt(_))), "{r:?}");
    // The pclusters are independent, so the intact ones still read true.
    for (off, byte) in [(4096u64, b'B'), (8192, b'C')] {
        assert_eq!(fs.read_at(f, off, &mut buf, &mut cx).unwrap(), 4096);
        assert!(buf.iter().all(|&b| b == byte), "offset {off}");
    }
}
