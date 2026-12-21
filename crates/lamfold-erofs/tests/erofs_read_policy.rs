//! `ReadPolicy` switches: compressed data on or off, an allowlist of
//! algorithms, and defaults that accept everything.

#![cfg(feature = "lz4")]

#[macro_use]
#[path = "support/fixture.rs"]
mod fixture;

use lamfold::{
    read_path, BlockCache, FoldError, FoldFrontend, NoVerifier, SliceSource, SubstrateCtx,
};
use lamfold_erofs::{AlgorithmSet, CompressionAlgorithm, Erofs, ReadPolicy};

fn lz4_img() -> &'static [u8] {
    fixture!("comp_lz4.erofs")
}
fn plain_img() -> &'static [u8] {
    fixture!("erofs.img")
}

fn mount(img: &'static [u8], policy: ReadPolicy) -> Erofs<SliceSource<'static>> {
    Erofs::open_with_policy(SliceSource::new(img), policy).unwrap()
}

fn read(fs: &mut Erofs<SliceSource<'static>>, path: &str) -> Result<Vec<u8>, FoldError> {
    let mut cache = BlockCache::new(0);
    let nov = NoVerifier;
    let mut cx = SubstrateCtx {
        cache: &mut cache,
        verifier: &nov,
    };
    read_path(fs, &mut cx, path)
}

#[test]
fn the_defaults_accept_everything() {
    let p = ReadPolicy::default();
    assert!(p.allow_compressed);
    assert_eq!(p.allowed_algorithms, AlgorithmSet::all());
    assert_eq!(p.max_decoded_bytes_per_call, u64::MAX);
    let mut fs = mount(lz4_img(), p);
    assert_eq!(read(&mut fs, "/payload.bin").unwrap().len(), 114_688);
}

#[test]
fn compressed_files_can_be_switched_off() {
    let mut fs = mount(
        lz4_img(),
        ReadPolicy::default().with_allow_compressed(false),
    );
    let r = read(&mut fs, "/payload.bin");
    assert!(
        matches!(r, Err(FoldError::Unsupported(m)) if m.contains("policy")),
        "{r:?}"
    );
}

#[test]
fn uncompressed_files_do_not_care() {
    let mut fs = mount(
        plain_img(),
        ReadPolicy::default().with_allow_compressed(false),
    );
    let mut cache = BlockCache::new(0);
    let nov = NoVerifier;
    let mut cx = SubstrateCtx {
        cache: &mut cache,
        verifier: &nov,
    };
    let root = fs.root();
    assert!(!fs.read_dir(root, &mut cx).unwrap().is_empty());
}

#[test]
fn an_algorithm_outside_the_allowlist_is_refused() {
    let only_zstd = AlgorithmSet::none().with(CompressionAlgorithm::Zstd);
    let mut fs = mount(
        lz4_img(),
        ReadPolicy::default().with_allowed_algorithms(only_zstd),
    );
    let r = read(&mut fs, "/payload.bin");
    assert!(
        matches!(r, Err(FoldError::Unsupported(m)) if m.contains("policy")),
        "{r:?}"
    );

    let all_but_zstd = AlgorithmSet::all().without(CompressionAlgorithm::Zstd);
    let mut fs = mount(
        lz4_img(),
        ReadPolicy::default().with_allowed_algorithms(all_but_zstd),
    );
    assert!(read(&mut fs, "/payload.bin").is_ok());
}

#[test]
fn tightening_the_policy_drops_what_was_decoded_under_the_old_one() {
    let mut fs = mount(lz4_img(), ReadPolicy::default());
    assert!(read(&mut fs, "/payload.bin").is_ok());
    fs.set_read_policy(ReadPolicy::default().with_allow_compressed(false));
    assert!(read(&mut fs, "/payload.bin").is_err());
    fs.set_read_policy(ReadPolicy::default().with_allowed_algorithms(AlgorithmSet::none()));
    assert!(read(&mut fs, "/payload.bin").is_err());
    fs.set_read_policy(ReadPolicy::default());
    assert!(read(&mut fs, "/payload.bin").is_ok());
}

#[test]
fn a_directory_listing_stops_at_the_entry_cap() {
    let mut fs = mount(plain_img(), ReadPolicy::default().with_max_dir_entries(1));
    let mut cache = BlockCache::new(0);
    let nov = NoVerifier;
    let mut cx = SubstrateCtx {
        cache: &mut cache,
        verifier: &nov,
    };
    let root = fs.root();
    let r = fs.read_dir(root, &mut cx);
    assert!(
        matches!(r, Err(FoldError::FileTooLarge { max: 1, .. })),
        "{:?}",
        r.map(|v| v.len())
    );
}
