//! The fragments family: ztailpacking (a file's last pcluster stored inline in
//! its metadata), fragments and the packed inode (file tails, or whole small
//! files, kept in one hidden file), plain pclusters stored interlaced, and
//! deduplicated pclusters that decode to more than a file uses. Every image is
//! `mkfs.erofs` output over the tree `fixtures/fragments-tree.py` writes;
//! `fixtures/regenerate-fragments.sh` lists the options. Each test reads every
//! file in its manifest and compares SHA-256 and size. All of these images were
//! refused at open, failed per file, or (for deduplicated deflate and lzma)
//! failed per file with a decoder error before this reader handled them.

// Every test here needs a codec.
#![cfg(any(
    feature = "deflate",
    feature = "lz4",
    feature = "lzma",
    feature = "zstd"
))]

#[macro_use]
#[path = "support/fixture.rs"]
mod fixture;

use lamfold::{read_path, FoldFrontend, NoVerifier, SliceSource, SubstrateCtx};
use lamfold_erofs::Erofs;
use sha2::{Digest, Sha256};

const MAIN: &str = include_str!("fixtures/fragments.sha256");
#[cfg(feature = "lzma")]
const PARTIAL: &str = include_str!("fixtures/partial.sha256");

#[cfg(any(feature = "lz4", feature = "lzma"))]
const INCOMPAT_ZTAILPACKING: u32 = 0x10;
#[cfg(any(feature = "lz4", feature = "lzma", feature = "zstd"))]
const INCOMPAT_FRAGMENTS: u32 = 0x20;

#[cfg(any(feature = "lz4", feature = "lzma", feature = "zstd"))]
fn le32(img: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(img[at..at + 4].try_into().unwrap())
}

#[cfg(any(feature = "lz4", feature = "lzma", feature = "zstd"))]
fn le64(img: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(img[at..at + 8].try_into().unwrap())
}

fn check_every_file(img: &'static [u8], manifest: &str) {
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

/// The image really uses the feature, so a passing read means it was handled.
#[cfg(any(feature = "lz4", feature = "lzma", feature = "zstd"))]
fn assert_uses(img: &[u8], incompat_bit: u32, packed_inode: bool) {
    assert_ne!(le32(img, 1024 + 80) & incompat_bit, 0, "incompat bit");
    assert_eq!(le64(img, 1024 + 96) != 0, packed_inode, "packed_nid");
}

#[cfg(feature = "lz4")]
#[test]
fn ztailpacking_lz4hc_reads_every_file() {
    let img = fixture!("frag_zt_lz4hc.erofs");
    assert_uses(img, INCOMPAT_ZTAILPACKING, false);
    check_every_file(img, MAIN);
}

#[cfg(feature = "lzma")]
#[test]
fn ztailpacking_lzma_reads_every_file() {
    let img = fixture!("frag_zt_lzma.erofs");
    assert_uses(img, INCOMPAT_ZTAILPACKING, false);
    check_every_file(img, MAIN);
}

/// `-E fragments`: tails in the packed inode, and plain pclusters rotated in
/// their blocks.
#[cfg(feature = "lz4")]
#[test]
fn fragments_lz4_reads_every_file() {
    let img = fixture!("frag_lz4.erofs");
    assert_uses(img, INCOMPAT_FRAGMENTS, true);
    check_every_file(img, MAIN);
}

/// `-E all-fragments`: Whole small files in the packed inode, which is itself
/// lzma-compressed, so a fragment read decodes a pcluster of the packed inode.
#[cfg(feature = "lzma")]
#[test]
fn all_fragments_lzma_reads_every_file() {
    let img = fixture!("frag_all_lzma.erofs");
    assert_uses(img, INCOMPAT_FRAGMENTS, true);
    check_every_file(img, MAIN);
}

#[cfg(feature = "zstd")]
#[test]
fn fragments_zstd_reads_every_file() {
    let img = fixture!("frag_zstd.erofs");
    assert_uses(img, INCOMPAT_FRAGMENTS, true);
    check_every_file(img, MAIN);
}

/// OpenWrt's set: fragments, dedupe and ztailpacking in one image.
#[cfg(feature = "lz4")]
#[test]
fn fragments_dedupe_ztailpacking_reads_every_file() {
    let img = fixture!("frag_dedupe_zt.erofs");
    assert_uses(img, INCOMPAT_FRAGMENTS | INCOMPAT_ZTAILPACKING, true);
    check_every_file(img, MAIN);
}

/// Deduplicated deflate pclusters decode to more than a file uses; the decoder
/// is given the file's length and used to refuse the longer stream.
#[cfg(feature = "deflate")]
#[test]
fn dedupe_deflate_reads_every_file() {
    check_every_file(fixture!("dedupe_deflate.erofs"), MAIN);
}

/// The same for lzma, whose decoder checks that a stream ends where it was told
/// it would, which a prefix of a longer stream doesn't. This small image decodes
/// at the parent commit too (the check passes for some prefix lengths); the
/// case that failed there needs a 5 MB image (`mkfs.erofs -zlzma -C65536 -E
/// dedupe` over a tree of 4 copies of a 300 KB text and one with a prefix). This
/// pins the prefix path on a deduplicated pcluster.
#[cfg(feature = "lzma")]
#[test]
fn dedupe_lzma_reads_every_file() {
    check_every_file(fixture!("dedupe_lzma.erofs"), PARTIAL);
}

/// The packed inode is named by the superblock, so a hostile image can name
/// anything: no inode at all, a directory, or a file that has fragments itself.
/// Each must be a typed error on the read of a file that uses a fragment, never
/// a misread or an endless chain of fragment reads. The superblock checksum
/// feature bit is cleared so the patched image still opens.
#[cfg(feature = "lz4")]
#[test]
fn a_hostile_packed_inode_is_an_error_not_a_loop() {
    use lamfold::FoldError;

    let orig: &[u8] = fixture!("frag_lz4.erofs");
    let nov = NoVerifier;
    let mut cx = SubstrateCtx { verifier: &nov };
    // A file whose tail is a fragment.
    let victim = {
        let mut fs = Erofs::open(SliceSource::new(orig), &mut cx).unwrap();
        let sizes = fs.lookup(fs.root(), "sizes", &mut cx).unwrap().unwrap();
        fs.lookup(sizes, "t4097", &mut cx).unwrap().unwrap()
    };
    let mut read_with_packed_nid = |nid: u64| {
        let mut img = orig.to_vec();
        img[1024 + 8] &= !1;
        img[1024 + 96..1024 + 104].copy_from_slice(&nid.to_le_bytes());
        let mut fs = Erofs::open(SliceSource::new(&img), &mut cx).unwrap();
        let mut buf = vec![0u8; 4097];
        fs.read_at(victim, 0, &mut buf, &mut cx)
    };
    // The file itself as the packed inode: its fragment would read itself.
    let r = read_with_packed_nid(victim);
    assert!(matches!(r, Err(FoldError::Corrupt(_))), "{r:?}");
    // A volume with no packed inode, though the file says it has a fragment.
    let r = read_with_packed_nid(0);
    assert!(matches!(r, Err(FoldError::Corrupt(_))), "{r:?}");
}
