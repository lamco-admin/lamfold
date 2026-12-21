//! 8-byte chunk indexes on a single device, which `mkfs.erofs` 1.9 writes with
//! `-E force-chunk-indexes`. The reader used to refuse every chunk-based file in
//! such an image with `Unsupported("erofs: chunk indexes not supported")`.
//!
//! The same file checks the arithmetic of the chunk read path at the top of `u64`.
//!
//! `fixtures/chunk_indexes.erofs` holds a dense file and a sparse one (holes at
//! the start, middle and end) in 8192-byte chunks. See `fixtures/regenerate.sh`.

#[macro_use]
#[path = "support/fixture.rs"]
mod fixture;

use lamfold::{read_path, BlockCache, FoldFrontend, NoVerifier, SliceSource, SubstrateCtx};
use lamfold_erofs::Erofs;
use sha2::{Digest, Sha256};

fn img() -> &'static [u8] {

    fixture!("chunk_indexes.erofs")

}
const MANIFEST: &str = include_str!("fixtures/chunk_indexes.sha256");

#[test]
fn files_with_8_byte_chunk_indexes_read_byte_for_byte() {
    let mut cache = BlockCache::new(0);
    let nov = NoVerifier;
    let mut cx = SubstrateCtx {
        cache: &mut cache,
        verifier: &nov,
    };
    let mut fs = Erofs::open(SliceSource::new(img()), &mut cx).unwrap();
    for line in MANIFEST.lines() {
        let mut it = line.splitn(3, ' ');
        let (want, size, path) = (it.next().unwrap(), it.next().unwrap(), it.next().unwrap());
        let data = read_path(&mut fs, &mut cx, path).unwrap_or_else(|e| panic!("{path}: {e:?}"));
        let got: String = Sha256::digest(&data)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(got, want, "{path}");
        assert_eq!(data.len().to_string(), size, "{path}");
    }
}

/// A chunk-based file of `u64::MAX` bytes, read in its last chunk: `(idx + 1) *
/// chunk` overflowed (a panic in a build with overflow checks, a wrapped value
/// otherwise).
#[test]
fn a_chunk_read_at_the_top_of_u64_does_not_overflow() {
    let mut cache = BlockCache::new(0);
    let nov = NoVerifier;
    let mut cx = SubstrateCtx {
        cache: &mut cache,
        verifier: &nov,
    };
    let mut fs = Erofs::open(
        SliceSource::new(fixture!("chunkend.erofs")),
        &mut cx,
    )
    .unwrap();
    {
        let root = fs.root();
        let f = fs.lookup(root, "f", &mut cx).unwrap().unwrap();
        let mut buf = vec![0u8; 4096];
        for off in [u64::MAX - 4095, u64::MAX - 1, u64::MAX, u64::MAX / 2] {
            let r = fs.read_at(f, off, &mut buf, &mut cx);
            assert!(matches!(r, Ok(_) | Err(_)), "{off}");
        }
    }
}
