//! `Erofs::external_data` names the object that holds a composefs file's bytes.
//! The oracle is `composefs-info ls` on the same image, which prints
//! `/big.txt @ 8b/37c4...` and `/sub/mid.bin @ 4c/e270...`. The xattr value
//! carries a leading slash that `composefs-info` drops.

#[macro_use]
#[path = "support/fixture.rs"]
mod fixture;

use lamfold::{BlockCache, FoldFrontend, NoVerifier, SliceSource, SubstrateCtx};
use lamfold_erofs::Erofs;

fn img() -> &'static [u8] {

    fixture!("composefs_small.erofs")

}

#[test]
fn the_redirect_is_the_object_path_composefs_info_prints() {
    let mut cache = BlockCache::new(0);
    let nov = NoVerifier;
    let mut cx = SubstrateCtx {
        cache: &mut cache,
        verifier: &nov,
    };
    let mut fs = Erofs::open(SliceSource::new(img()), &mut cx).unwrap();
    let root = fs.root();
    let want = [(
        "big.txt",
        "/8b/37c424083cb604042cad479789c538a8d352f2fd1fd5d2898d269b3b6a4335",
    )];
    for (name, object) in want {
        let f = fs.lookup(root, name, &mut cx).unwrap().unwrap();
        let ext = fs.external_data(f).unwrap().expect(name);
        assert_eq!(ext.redirect.as_deref(), Some(object.as_bytes()), "{name}");
    }
    let sub = fs.lookup(root, "sub", &mut cx).unwrap().unwrap();
    let mid = fs.lookup(sub, "mid.bin", &mut cx).unwrap().unwrap();
    let ext = fs.external_data(mid).unwrap().unwrap();
    assert_eq!(
        ext.redirect.as_deref(),
        Some(&b"/4c/e2701b587280fb76424e5148911744c812bb6ac38190f98f2c9e75be2cfcfd"[..])
    );
    for name in ["tiny.txt", "empty", "link", "sub"] {
        let n = fs.lookup(root, name, &mut cx).unwrap().unwrap();
        assert!(fs.external_data(n).unwrap().is_none(), "{name}");
    }
}
