//! Block sizes above 4 KiB. mkfs.erofs 1.9.4 built with `MAX_BLOCK_SIZE=65536`
//! writes 8, 16, 32 and 64 KiB blocks (see `fixtures/regenerate-blocks.sh`); the
//! trees come from `fixtures/blocks-tree.py`. An 8 or 16 KiB image uses the
//! compact index with four bytes an entry (COMPACTED_2B clear), which holds a
//! logical cluster of up to 14 bits; 32 and 64 KiB images use the full index.
//! Each test reads every file in the manifest and compares SHA-256 and size.

#[macro_use]
#[path = "support/fixture.rs"]
mod fixture;

#[cfg(any(
    feature = "deflate",
    feature = "lz4",
    feature = "lzma",
    feature = "zstd"
))]
use lamfold::read_path;
use lamfold::{FoldError, FoldFrontend, NoVerifier, SliceSource, SubstrateCtx};
use lamfold_erofs::Erofs;
#[cfg(any(
    feature = "deflate",
    feature = "lz4",
    feature = "lzma",
    feature = "zstd"
))]
use sha2::{Digest, Sha256};

#[cfg(any(feature = "lz4", feature = "lzma", feature = "zstd"))]
const SMALL: &str = include_str!("fixtures/blocks.sha256");
#[cfg(any(feature = "deflate", feature = "lz4", feature = "lzma"))]
const LARGE: &str = include_str!("fixtures/blocks-large.sha256");

#[cfg(any(
    feature = "deflate",
    feature = "lz4",
    feature = "lzma",
    feature = "zstd"
))]
fn check_every_file(img: &'static [u8], manifest: &str, blkszbits: u8) {
    assert_eq!(img[1024 + 12], blkszbits, "fixture block size");
    let nov = NoVerifier;
    let mut cx = SubstrateCtx { verifier: &nov };
    let mut fs = Erofs::open(SliceSource::new(img), &mut cx).unwrap();
    let mut failures = Vec::new();
    for line in manifest.lines() {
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

#[cfg(feature = "lz4")]
#[test]
fn blocks_of_8k_with_lz4() {
    check_every_file(fixture!("blk8k_lz4.erofs"), SMALL, 13);
}

#[cfg(feature = "lzma")]
#[test]
fn blocks_of_8k_with_big_pclusters() {
    check_every_file(fixture!("blk8k_lzma_C32k.erofs"), SMALL, 13);
}

#[cfg(feature = "lz4")]
#[test]
fn blocks_of_8k_with_ztailpacking() {
    check_every_file(fixture!("blk8k_zt_lz4hc.erofs"), SMALL, 13);
}

#[cfg(feature = "zstd")]
#[test]
fn blocks_of_16k_with_zstd() {
    check_every_file(fixture!("blk16k_zstd.erofs"), SMALL, 14);
}

#[cfg(feature = "lz4")]
#[test]
fn blocks_of_16k_with_fragments() {
    check_every_file(fixture!("blk16k_frag_lz4.erofs"), SMALL, 14);
}

#[cfg(feature = "lzma")]
#[test]
fn blocks_of_16k_with_all_fragments() {
    check_every_file(fixture!("blk16k_allfrag_lzma.erofs"), SMALL, 14);
}

#[cfg(feature = "deflate")]
#[test]
fn blocks_of_32k_with_deflate() {
    check_every_file(fixture!("blk32k_deflate.erofs"), LARGE, 15);
}

#[cfg(feature = "lzma")]
#[test]
fn blocks_of_64k_with_lzma() {
    check_every_file(fixture!("blk64k_lzma.erofs"), LARGE, 16);
}

#[cfg(feature = "lz4")]
#[test]
fn blocks_of_64k_with_fragments() {
    check_every_file(fixture!("blk64k_lz4_frag.erofs"), LARGE, 16);
}

/// What the superblock may say about the block size: 512 bytes up to the 64 KiB
/// this reader has an oracle for are read, larger ones up to 16 MiB are
/// `Unsupported`, and anything else is `Corrupt`.
#[test]
fn block_sizes_outside_what_is_tested_are_refused() {
    let base: &[u8] = fixture!("dirblkbits_set.erofs");
    let open_with = |bits: u8| {
        let mut img = base.to_vec();
        img[1024 + 12] = bits;
        let nov = NoVerifier;
        let mut cx = SubstrateCtx { verifier: &nov };
        Erofs::open(SliceSource::new(&img), &mut cx).map(|_| ())
    };
    assert!(matches!(open_with(8), Err(FoldError::Corrupt(_))));
    assert!(matches!(open_with(25), Err(FoldError::Corrupt(_))));
    assert!(matches!(open_with(17), Err(FoldError::Unsupported(_))));
    assert!(matches!(open_with(24), Err(FoldError::Unsupported(_))));
}
