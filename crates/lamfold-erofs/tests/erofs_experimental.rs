//! `ReadPolicy::allow_experimental`: on by default, and off it refuses the 48-bit
//! layout and the metabox at open and hole pclusters per file, leaving every
//! other layout alone.

#[macro_use]
#[path = "support/fixture.rs"]
mod fixture;
#[path = "support/image_builder.rs"]
mod image_builder;

use image_builder::{lcluster_entry, Builder};
use lamfold::{
    read_path, BlockCache, FoldError, FoldFrontend, NoVerifier, SliceSource, SubstrateCtx,
};
use lamfold_erofs::{Erofs, ReadPolicy};

fn strict() -> ReadPolicy {
    ReadPolicy::default().with_allow_experimental(false)
}

fn open(img: &[u8], policy: ReadPolicy) -> Result<Erofs<SliceSource<'_>>, FoldError> {
    Erofs::open_with_policy(SliceSource::new(img), policy)
}

fn refused(img: &[u8], what: &str) {
    match open(img, strict()) {
        Err(FoldError::Unsupported(m)) => assert!(m.contains(what) && m.contains("policy"), "{m}"),
        other => panic!(
            "expected a policy refusal of {what}, got {:?}",
            other.map(|_| ())
        ),
    }
}

#[test]
fn the_default_accepts_experimental_layouts() {
    assert!(ReadPolicy::default().allow_experimental);
    assert!(open(fixture!("bits48_94_lz4hc.erofs"), ReadPolicy::default()).is_ok());
}

/// The box of this image is lz4 compressed, and opening reads the root from it.
#[cfg(feature = "lz4")]
#[test]
fn the_default_opens_a_metabox_volume() {
    assert!(open(fixture!("metabox_94_lz4hc.erofs"), ReadPolicy::default()).is_ok());
}

#[test]
fn off_it_refuses_48bit_and_metabox_at_open() {
    refused(fixture!("bits48_94_lz4hc.erofs"), "48-bit");
    refused(fixture!("bits48_dev_dot_blob.erofs"), "48-bit");
    // A metabox volume sets both bits and is named for the metabox.
    refused(fixture!("metabox_94_lz4hc.erofs"), "metabox");
}

#[test]
fn off_it_leaves_the_long_tested_layouts_alone() {
    for img in [
        fixture!("erofs.img"),
        fixture!("frag_lz4.erofs"),
        fixture!("devices_94_c8k.erofs"),
        fixture!("blk16k_zstd.erofs"),
    ] {
        assert!(open(img, strict()).is_ok());
    }
}

#[cfg(feature = "lz4")]
#[test]
fn off_it_refuses_a_hole_pcluster_per_file() {
    let img = fixture!("hole_full.erofs");
    let mut cache = BlockCache::new(0);
    let nov = NoVerifier;
    let mut cx = SubstrateCtx {
        cache: &mut cache,
        verifier: &nov,
    };
    let mut fs = open(img, strict()).unwrap();
    let r = read_path(&mut fs, &mut cx, "/f0.txt");
    assert!(
        matches!(r, Err(FoldError::Unsupported(m)) if m.contains("hole")),
        "{r:?}"
    );
    assert!(read_path(&mut fs, &mut cx, "/f1.txt").is_ok());
    // And on, the same file reads.
    let mut fs = open(img, ReadPolicy::default()).unwrap();
    assert!(read_path(&mut fs, &mut cx, "/f0.txt").is_ok());
}

#[test]
fn hand_built_hole_is_refused_off_and_read_on() {
    let mut b = Builder::new(12, 1, 0, Vec::new());
    let rec = lcluster_entry(0, 1 << 14, 0, [0, 0]);
    let f = b.full_index_file(4096, 0, &rec);
    let root = b.directory(None, &[("f", f, 1)]);
    b.root_nid = root;
    let img = b.finish();
    let mut cache = BlockCache::new(0);
    let nov = NoVerifier;
    let mut cx = SubstrateCtx {
        cache: &mut cache,
        verifier: &nov,
    };
    let mut fs = open(&img, ReadPolicy::default()).unwrap();
    assert_eq!(read_path(&mut fs, &mut cx, "/f").unwrap(), vec![0u8; 4096]);
    let mut fs = open(&img, strict()).unwrap();
    assert!(matches!(
        read_path(&mut fs, &mut cx, "/f"),
        Err(FoldError::Unsupported(_))
    ));
    // A volume can be switched at run time too.
    let mut fs = open(&img, ReadPolicy::default()).unwrap();
    fs.set_read_policy(strict());
    let _ = fs.root();
    assert!(read_path(&mut fs, &mut cx, "/f").is_err());
}
