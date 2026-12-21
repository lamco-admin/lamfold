//! The decoded-pcluster cache is bounded and a read larger than it streams.

#![cfg(feature = "lz4")]

#[macro_use]
#[path = "support/fixture.rs"]
mod fixture;

#[path = "support/counting_source.rs"]
mod counting_source;

use counting_source::CountingSource;
use lamfold::{BlockCache, FoldFrontend, NoVerifier, SubstrateCtx};
use lamfold_erofs::{Erofs, ReadPolicy};

fn img() -> &'static [u8] {

    fixture!("comp.erofs")

}
fn payload() -> &'static [u8] {
    fixture!("comp.payload")
}

fn mount(
    policy: ReadPolicy,
) -> (
    Erofs<CountingSource<'static>>,
    std::rc::Rc<std::cell::Cell<u64>>,
) {
    let (src, bytes) = CountingSource::new(img());
    (Erofs::open_with_policy(src, policy).unwrap(), bytes)
}

fn with_cx<R>(f: impl FnOnce(&mut SubstrateCtx<'_>) -> R) -> R {
    let mut cache = BlockCache::new(0);
    let nov = NoVerifier;
    let mut cx = SubstrateCtx {
        cache: &mut cache,
        verifier: &nov,
    };
    f(&mut cx)
}

#[test]
fn a_repeated_read_is_served_from_the_cache() {
    with_cx(|cx| {
        let (mut fs, bytes) = mount(ReadPolicy::default());
        let root = fs.root();
        let node = fs.lookup(root, "comp.bin", cx).unwrap().unwrap();
        let mut buf = vec![0u8; 4096];
        fs.read_at(node, 8192, &mut buf, cx).unwrap();
        let first = bytes.get();
        for _ in 0..20 {
            fs.read_at(node, 8192, &mut buf, cx).unwrap();
        }
        assert_eq!(bytes.get(), first, "the cached pcluster was read again");
        assert_eq!(&buf[..], &payload()[8192..12288]);
    });
}

#[test]
fn with_no_cache_a_whole_file_read_still_decodes_each_pcluster_once() {
    with_cx(|cx| {
        let (mut fs, bytes) = mount(ReadPolicy::default().with_cache_bytes(0));
        let root = fs.root();
        let node = fs.lookup(root, "comp.bin", cx).unwrap().unwrap();
        let before = bytes.get();
        let mut out = vec![0u8; payload().len()];
        let mut got = 0;
        // One 4 KiB call after another, as a block-at-a-time reader would.
        while got < out.len() {
            let n = fs
                .read_at(node, got as u64, &mut out[got..got + 4096], cx)
                .unwrap();
            assert!(n > 0);
            got += n;
        }
        assert_eq!(out, payload());
        let spent = bytes.get() - before;
        assert!(
            spent < 2 * img().len() as u64,
            "{spent} source bytes for a {} byte image: pclusters were decoded more than once",
            img().len()
        );
    });
}

#[test]
fn a_small_cache_still_reads_back_a_big_range_in_one_call() {
    with_cx(|cx| {
        let (mut fs, _) = mount(ReadPolicy::default().with_cache_bytes(4096));
        let root = fs.root();
        let node = fs.lookup(root, "comp.bin", cx).unwrap().unwrap();
        let mut out = vec![0u8; payload().len()];
        assert_eq!(fs.read_at(node, 0, &mut out, cx).unwrap(), payload().len());
        assert_eq!(out, payload());
    });
}

#[test]
fn the_per_call_decode_budget_stops_a_read() {
    with_cx(|cx| {
        let (mut fs, _) = mount(ReadPolicy::default().with_max_decoded_bytes_per_call(20 * 1024));
        let root = fs.root();
        let node = fs.lookup(root, "comp.bin", cx).unwrap().unwrap();
        let mut out = vec![0u8; payload().len()];
        let err = fs.read_at(node, 0, &mut out, cx).unwrap_err();
        assert!(
            matches!(err, lamfold::FoldError::FileTooLarge { .. }),
            "{err:?}"
        );
        // The budget is per call: A smaller read in a fresh call succeeds.
        let mut one = vec![0u8; 100];
        assert_eq!(fs.read_at(node, 0, &mut one, cx).unwrap(), 100);
    });
}
