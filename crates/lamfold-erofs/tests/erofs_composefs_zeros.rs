//! A composefs file whose data lives in the object store must not read as zeros.
//!
//! `fixtures/composefs_small.erofs` is `mkcomposefs --digest-store` (composefs
//! 1.0.8) over the tree `fixtures/composefs-tree.py` writes. `big.txt` (10,000
//! bytes) and `sub/mid.bin` (5,000) have inodes of the right size and no data
//! blocks, so reading them as the inode describes gave zeros with no error.

#[macro_use]
#[path = "support/fixture.rs"]
mod fixture;

use lamfold::{BlockCache, FoldError, FoldFrontend, NoVerifier, SliceSource, SubstrateCtx};
use lamfold_erofs::Erofs;

fn img() -> &'static [u8] {

    fixture!("composefs_small.erofs")

}

fn with_volume(f: impl FnOnce(&mut Erofs<SliceSource<'static>>, &mut SubstrateCtx<'_>)) {
    let mut cache = BlockCache::new(0);
    let nov = NoVerifier;
    let mut cx = SubstrateCtx {
        cache: &mut cache,
        verifier: &nov,
    };
    let mut fs = Erofs::open(SliceSource::new(img()), &mut cx).unwrap();
    f(&mut fs, &mut cx);
}

#[test]
fn files_in_the_object_store_are_refused_not_zeros() {
    with_volume(|fs, cx| {
        let root = fs.root();
        let f = fs.lookup(root, "big.txt", cx).unwrap().unwrap();
        let mut buf = vec![0u8; 4096];
        let r = fs.read_at(f, 0, &mut buf, cx);
        assert!(
            matches!(&r, Err(FoldError::Unsupported(m)) if m.contains("external")),
            "{r:?}"
        );
        let sub = fs.lookup(root, "sub", cx).unwrap().unwrap();
        let mid = fs.lookup(sub, "mid.bin", cx).unwrap().unwrap();
        let mut buf = vec![0u8; 100];
        let r = fs.read_at(mid, 4000, &mut buf, cx);
        assert!(matches!(r, Err(FoldError::Unsupported(_))), "{r:?}");
    });
}

#[test]
fn files_kept_in_the_image_still_read() {
    with_volume(|fs, cx| {
        let root = fs.root();
        let tiny = fs.lookup(root, "tiny.txt", cx).unwrap().unwrap();
        let mut buf = vec![0u8; 16];
        assert_eq!(fs.read_at(tiny, 0, &mut buf, cx).unwrap(), 5);
        assert_eq!(&buf[..5], b"tiny\n");
        let empty = fs.lookup(root, "empty", cx).unwrap().unwrap();
        assert_eq!(fs.read_at(empty, 0, &mut buf, cx).unwrap(), 0);
        let link = fs.lookup(root, "link", cx).unwrap().unwrap();
        assert_eq!(fs.read_link(link, cx).unwrap().unwrap(), b"big.txt");
    });
}
