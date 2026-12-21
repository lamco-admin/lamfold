//! Hostile images that claim more than their bytes back. Each used to make the
//! reader allocate or loop in proportion to the claim, or panic on overflow.
//! The builders are in `fixtures/craft-hostile.py`.

#[macro_use]
#[path = "support/fixture.rs"]
mod fixture;

use lamfold::{BlockCache, FoldError, FoldFrontend, NoVerifier, SliceSource, SubstrateCtx};
use lamfold_erofs::Erofs;

fn with_volume<R>(
    img: &'static [u8],
    f: impl FnOnce(&mut Erofs<SliceSource<'static>>, &mut SubstrateCtx<'_>) -> R,
) -> R {
    let mut cache = BlockCache::new(0);
    let nov = NoVerifier;
    let mut cx = SubstrateCtx {
        cache: &mut cache,
        verifier: &nov,
    };
    let mut fs = Erofs::open(SliceSource::new(img), &mut cx).unwrap();
    f(&mut fs, &mut cx)
}

/// A 12 KiB image whose root directory claims 500 MiB. The claim is refused
/// before any buffer is sized from it.
#[test]
fn a_directory_claiming_500_mib_is_refused_up_front() {
    with_volume(fixture!("dir500m.erofs"), |fs, cx| {
        let root = fs.root();
        let r = fs.read_dir(root, cx);
        assert!(
            matches!(r, Err(FoldError::FileTooLarge { .. })),
            "{:?}",
            r.map(|v| v.len())
        );
    });
}

/// A chunk-based directory whose 8192 chunks all name one real directory block
/// listed 2.5 million entries from 45 KB of image (41 million from the 536 KB
/// variant with 131072 chunks).
#[test]
fn a_chunk_based_directory_is_refused_not_amplified() {
    with_volume(fixture!("chunkdir-8192.erofs"), |fs, cx| {
        let root = fs.root();
        let r = fs.read_dir(root, cx);
        assert!(
            matches!(r, Err(FoldError::Unsupported(_))),
            "{:?}",
            r.map(|v| v.len())
        );
    });
}
