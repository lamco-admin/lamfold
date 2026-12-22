//! Every compressor and layout against the manifest of the tree the images were
//! made from (`fixtures/regenerate-features.sh`), and every xz branch filter
//! against the code it was given (`fixtures/regenerate-bcj.sh`).

#![allow(dead_code, reason = "a build with no codec runs none of the cases")]

#[macro_use]
#[path = "support/fixture.rs"]
mod fixture;

use std::collections::BTreeMap;
use std::fmt::Write as _;

use lamfold::{FileKind, FoldError, FoldFrontend, NoVerifier, NodeId, SliceSource, SubstrateCtx};
use lamfold_squash::SquashFs;
use sha2::{Digest, Sha256};

fn sha(data: &[u8]) -> String {
    Sha256::digest(data).iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

fn read_all(
    fs: &mut SquashFs<SliceSource<'_>>,
    cx: &mut SubstrateCtx<'_>,
    node: NodeId,
    step: usize,
) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = vec![0xAA; step];
    loop {
        let n = fs.read_at(node, out.len() as u64, &mut buf, cx).unwrap();
        if n == 0 {
            return out;
        }
        out.extend_from_slice(&buf[..n]);
    }
}

/// The volume in the manifest's form, keyed by path.
fn manifest_of(img: &[u8]) -> BTreeMap<String, String> {
    let cx = &mut SubstrateCtx {
        verifier: &NoVerifier,
    };
    let mut fs = SquashFs::open(SliceSource::new(img), cx).unwrap();
    let mut out = BTreeMap::new();
    let mut files = BTreeMap::new();
    let mut todo = vec![(String::new(), fs.root())];
    while let Some((path, dir)) = todo.pop() {
        for e in fs.read_dir(dir, cx).unwrap() {
            let path = format!("{path}{}", e.name);
            assert_eq!(fs.lookup(dir, &e.name, cx).unwrap(), Some(e.node), "{path}");
            let md = fs.metadata(e.node, cx).unwrap();
            assert_eq!(md.kind, e.kind, "{path}");
            assert_eq!(
                md.mode & !0o7777,
                0,
                "{path}: Metadata::mode is permissions only"
            );
            let kind = match fs.attributes(e.node).unwrap().mode & 0o170_000 {
                0o040_000 => 'd',
                0o100_000 => '-',
                0o120_000 => 'l',
                0o060_000 => 'b',
                0o020_000 => 'c',
                0o010_000 => 'p',
                0o140_000 => 's',
                other => panic!("{path}: type {other:o}"),
            };
            let line = match md.kind {
                FileKind::Directory => {
                    todo.push((format!("{path}/"), e.node));
                    "d 0 -".to_owned()
                }
                FileKind::Symlink => {
                    let target = fs.read_link(e.node, cx).unwrap().unwrap();
                    format!("l {} {}", md.size, String::from_utf8(target).unwrap())
                }
                FileKind::Regular => {
                    let data = read_all(&mut fs, cx, e.node, 65536);
                    assert_eq!(data.len() as u64, md.size, "{path}");
                    // Windows that fall anywhere across blocks, holes and tails.
                    assert!(read_all(&mut fs, cx, e.node, 4999) == data, "{path}");
                    for at in (0..data.len()).step_by(7919) {
                        let mut buf = [0u8; 20_000];
                        let n = fs.read_at(e.node, at as u64, &mut buf, cx).unwrap();
                        assert!(buf[..n] == data[at..at + n], "{path} at {at}");
                    }
                    files.insert(path.clone(), e.node);
                    format!("- {} {}", md.size, sha(&data))
                }
                FileKind::Other => {
                    assert_eq!(md.size, 0, "{path}");
                    let read = fs.read_at(e.node, 0, &mut [0; 8], cx);
                    assert!(matches!(read, Err(FoldError::Unsupported(_))), "{path}");
                    assert_eq!(fs.read_link(e.node, cx).unwrap(), None, "{path}");
                    format!("{kind} 0 -")
                }
                _ => panic!("{path}: {:?}", md.kind),
            };
            assert!(line.starts_with(kind), "{path}: {line} is a {kind}");
            out.insert(path, line);
        }
    }
    // Hard links are one inode, so one node.
    assert_eq!(files["multi"], files["hardlink"]);
    assert_ne!(files["multi"], files["small"]);
    out
}

fn matches_the_tree(img: &[u8]) {
    let want: BTreeMap<String, String> = include_str!("fixtures/features.manifest")
        .lines()
        .map(|line| {
            let (rest, path) = line.rsplit_once(' ').unwrap();
            (path.to_owned(), rest.to_owned())
        })
        .collect();
    assert_eq!(manifest_of(img), want);
}

macro_rules! tree_case {
    ($test:ident, $feature:literal, $($image:literal),+) => {
        #[cfg(feature = $feature)]
        #[test]
        fn $test() {
            $(matches_the_tree(fixture!($image));)+
        }
    };
}

tree_case!(gzip_with_tail_ends, "gzip", "features-gzip.sqfs");
tree_case!(lz4, "lz4", "features-lz4.sqfs", "features-lz4hc.sqfs");
tree_case!(lzo, "lzo", "features-lzo.sqfs");
tree_case!(
    zstd_at_levels_1_19_and_22,
    "zstd",
    "features-zstd1.sqfs",
    "features-zstd19.sqfs",
    "features-zstd22.sqfs"
);

/// The filter IDs of the xz stream starting `img`'s data.
fn first_block_filters(img: &[u8]) -> Vec<u64> {
    let magic = b"\xfd7zXZ\0";
    let at = img.windows(6).position(|w| w == magic).unwrap();
    let inode_table = u64::from_le_bytes(img[64..72].try_into().unwrap());
    assert!(
        (at as u64) < inode_table,
        "the first stream is a data block"
    );
    // Past the stream header: The block header's size byte and flags.
    let flags = img[at + 13];
    let mut p = at + 14;
    let mut number = || {
        let mut value = 0u64;
        for shift in (0..).step_by(7) {
            let byte = img[p];
            p += 1;
            value |= u64::from(byte & 0x7F) << shift;
            if byte & 0x80 == 0 {
                break;
            }
        }
        value
    };
    for bit in [0x40, 0x80] {
        if flags & bit != 0 {
            number();
        }
    }
    let mut filters = Vec::new();
    for _ in 0..=flags & 3 {
        filters.push(number());
        for _ in 0..number() {
            number();
        }
    }
    filters
}

#[cfg(feature = "xz")]
#[test]
fn every_xz_branch_filter_decodes_the_code_it_rewrote() {
    let cases: [(&str, u64, &[u8]); 8] = [
        ("x86", 0x04, fixture!("bcj-x86.sqfs")),
        ("powerpc", 0x05, fixture!("bcj-powerpc.sqfs")),
        ("ia64", 0x06, fixture!("bcj-ia64.sqfs")),
        ("arm", 0x07, fixture!("bcj-arm.sqfs")),
        ("armthumb", 0x08, fixture!("bcj-armthumb.sqfs")),
        ("sparc", 0x09, fixture!("bcj-sparc.sqfs")),
        ("arm64", 0x0A, fixture!("bcj-arm64.sqfs")),
        ("riscv", 0x0B, fixture!("bcj-riscv.sqfs")),
    ];
    let sums = include_str!("fixtures/bcj.sha256");
    for (arch, id, img) in cases {
        // LZMA2 is 0x21; the filter before it is what's under test.
        assert_eq!(first_block_filters(img), [id, 0x21], "{arch}");
        let cx = &mut SubstrateCtx {
            verifier: &NoVerifier,
        };
        let mut fs = SquashFs::open(SliceSource::new(img), cx).unwrap();
        let root = fs.root();
        let node = fs.lookup(root, "code", cx).unwrap().unwrap();
        let data = read_all(&mut fs, cx, node, 65536);
        let line = format!("{}  {arch}.bin", sha(&data));
        assert!(sums.lines().any(|l| l == line), "{arch}: {line}");
    }
}
