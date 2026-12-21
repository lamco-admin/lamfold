//! LZ4 images without the `LZ4_0PADDING` feature: Each stream starts at its
//! block's first byte and zero padding follows it, and a deduplicated pcluster
//! decodes to more bytes than the file takes from it. Both are valid images
//! (the kernel and `fsck.erofs --extract` read them); the reader used to hand
//! the padded block to a strict decoder and fail.
//!
//! `lz4_legacy.erofs` is `mkfs.erofs -zlz4 -E legacy-compress` and
//! `lz4_dedupe.erofs` is `-zlz4 -E dedupe`, both 1.8.6, over one tree; the
//! manifest lists each file's SHA-256, size and path. See `fixtures/regenerate.sh`.

#![cfg(feature = "lz4")]

#[macro_use]
#[path = "support/fixture.rs"]
mod fixture;

use lamfold::{read_path, BlockCache, FoldFrontend, NoVerifier, SliceSource, SubstrateCtx};
use lamfold_erofs::Erofs;
use sha2::{Digest, Sha256};

const MANIFEST: &str = include_str!("fixtures/lz4_nopadding.sha256");

fn check_every_file(img: &'static [u8]) {
    let mut cache = BlockCache::new(0);
    let nov = NoVerifier;
    let mut cx = SubstrateCtx {
        cache: &mut cache,
        verifier: &nov,
    };
    let mut fs = Erofs::open(SliceSource::new(img), &mut cx).unwrap();
    let mut failures = Vec::new();
    for line in MANIFEST.lines() {
        let mut it = line.splitn(3, ' ');
        let (want, size, path) = (it.next().unwrap(), it.next().unwrap(), it.next().unwrap());
        match read_path(&mut fs, &mut cx, path) {
            Ok(data) => {
                let got: String = Sha256::digest(&data)
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                if got != want || data.len().to_string() != size {
                    failures.push(format!("{path}: wrong bytes"));
                }
            }
            Err(e) => failures.push(format!("{path}: {e:?}")),
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn legacy_compress_image_reads_byte_for_byte() {
    check_every_file(fixture!("lz4_legacy.erofs"));
}

#[test]
fn dedupe_image_reads_byte_for_byte() {
    check_every_file(fixture!("lz4_dedupe.erofs"));
}
