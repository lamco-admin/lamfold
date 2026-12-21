//! Extended attributes: Against a `mksquashfs` image and the manifest of what
//! its tree was given (`fixtures/regenerate-xattrs.sh`), and against hand-built
//! tables that claim what no image should.

#![allow(dead_code, reason = "a build without gzip runs the hand-built cases")]

#[macro_use]
#[path = "support/fixture.rs"]
mod fixture;

mod common;

use std::fmt::Write as _;

use common::{attribute, open, with_cx, Image};
use lamfold::{FileKind, FoldError, FoldFrontend, SliceSource};
use lamfold_squash::{ReadPolicy, SquashFs, Xattr};
use sha2::{Digest, Sha256};

const OUT_OF_LINE: u16 = 0x0100;

fn sha(data: &[u8]) -> String {
    Sha256::digest(data).iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

fn manifest_of(img: &[u8], policy: ReadPolicy) -> Vec<String> {
    let mut fs = SquashFs::open_with_policy(SliceSource::new(img), policy).unwrap();
    let mut out = Vec::new();
    let mut todo = vec![(String::new(), fs.root())];
    with_cx(|cx| {
        while let Some((path, dir)) = todo.pop() {
            for e in fs.read_dir(dir, cx).unwrap() {
                let path = format!("{path}{}", e.name);
                let mut attrs = fs.xattrs(e.node).unwrap();
                attrs.sort_by(|a, b| a.name.cmp(&b.name));
                if attrs.is_empty() {
                    out.push(format!("{path}\t-"));
                }
                for Xattr { name, value, .. } in attrs {
                    let name = String::from_utf8(name).unwrap();
                    out.push(format!("{path}\t{name}\t{}\t{}", value.len(), sha(&value)));
                }
                if e.kind == FileKind::Directory {
                    todo.push((format!("{path}/"), e.node));
                }
            }
        }
    });
    out.sort();
    out
}

#[test]
#[cfg(feature = "gzip")]
fn every_attribute_of_a_mksquashfs_image() {
    let img = fixture!("xattrs.sqfs");
    let mut expected: Vec<&str> = include_str!("fixtures/xattrs.manifest").lines().collect();
    expected.sort_unstable();
    assert_eq!(manifest_of(img, ReadPolicy::default()), expected);
    let uncached = ReadPolicy::default().with_metadata_cache_bytes(0);
    assert_eq!(manifest_of(img, uncached), expected);
}

/// Each compressor's image has one node of each extended inode type that keeps
/// its xattr index in a different place.
#[test]
fn every_extended_inode_type_under_each_compressor() {
    let images: [&[u8]; 0] = [];
    let mut images = images.to_vec();
    #[cfg(feature = "gzip")]
    images.push(fixture!("features-gzip.sqfs"));
    #[cfg(feature = "lz4")]
    images.push(fixture!("features-lz4.sqfs"));
    #[cfg(feature = "lzo")]
    images.push(fixture!("features-lzo.sqfs"));
    #[cfg(feature = "zstd")]
    images.push(fixture!("features-zstd19.sqfs"));
    for img in images {
        let mut fs = SquashFs::open_with_policy(SliceSource::new(img), Default::default()).unwrap();
        let root = fs.root();
        for (name, value) in [
            ("xchr", "1"),
            ("xblk", "2"),
            ("xfifo", "3"),
            ("xsock", "4"),
            ("xlink", "5"),
        ] {
            let node = with_cx(|cx| fs.lookup(root, name, cx)).unwrap().unwrap();
            assert_eq!(
                pairs(fs.xattrs(node).unwrap()),
                [(b"security.a".to_vec(), value.as_bytes().to_vec())],
                "{name}"
            );
        }
    }
}

/// The attributes of a root whose list is `list`, claimed to hold `count`.
fn root_with(list: &[u8], count: u32) -> Image {
    let mut img = Image::new();
    let id = img.xattr_id(list, count);
    assert_eq!(id, 0);
    img
}

fn finish(mut img: Image, index: u32) -> Vec<u8> {
    let listing = img.listing(&[]);
    let root = img.xattr_dir(listing, index);
    img.finish(root)
}

fn read(image: &[u8]) -> lamfold::Result<Vec<Xattr>> {
    let mut fs = open(image)?;
    let root = fs.root();
    fs.xattrs(root)
}

fn read_list(list: &[u8], count: u32) -> lamfold::Result<Vec<Xattr>> {
    read(&finish(root_with(list, count), 0))
}

fn pairs(attrs: Vec<Xattr>) -> Vec<(Vec<u8>, Vec<u8>)> {
    attrs.into_iter().map(|a| (a.name, a.value)).collect()
}

/// An entry whose value is at `reference`.
fn shared_entry(reference: u64) -> Vec<u8> {
    attribute(OUT_OF_LINE, b"s", &reference.to_le_bytes())
}

fn sized(bytes: &[u8]) -> Vec<u8> {
    let mut b = u32::try_from(bytes.len()).unwrap().to_le_bytes().to_vec();
    b.extend(bytes);
    b
}

#[test]
fn inline_and_shared_values_of_each_prefix() {
    let mut img = Image::new();
    // Far enough in that the reference needs its block part.
    img.xattr_bytes(&vec![0; 9000]);
    let value = img.xattr_bytes(&sized(b"elsewhere"));
    let mut list = attribute(0, b"a", b"1");
    list.extend(attribute(1, b"b", b""));
    list.extend(attribute(2, b"c", b"3"));
    list.extend(shared_entry(value));
    img.xattr_id(&list, 4);
    assert_eq!(
        pairs(read(&finish(img, 0)).unwrap()),
        [
            (b"user.a".to_vec(), b"1".to_vec()),
            (b"trusted.b".to_vec(), Vec::new()),
            (b"security.c".to_vec(), b"3".to_vec()),
            (b"user.s".to_vec(), b"elsewhere".to_vec()),
        ]
    );
}

#[test]
fn an_index_of_all_ones_is_no_attributes() {
    let img = root_with(&attribute(0, b"a", b"1"), 1);
    assert_eq!(read(&finish(img, u32::MAX)).unwrap(), Vec::new());
}

#[test]
fn an_index_past_the_table_is_corrupt() {
    for index in [1, 512, u32::MAX - 1] {
        let img = finish(root_with(&attribute(0, b"a", b"1"), 1), index);
        assert!(matches!(read(&img), Err(FoldError::Corrupt(_))), "{index}");
    }
}

#[test]
fn an_index_with_no_table_is_corrupt() {
    let img = finish(Image::new(), 0);
    assert!(matches!(read(&img), Err(FoldError::Corrupt(_))));
}

#[test]
fn a_huge_count_is_refused_before_the_list_is_read() {
    for count in [4097, u32::MAX] {
        assert!(matches!(
            read_list(&attribute(0, b"a", b"1"), count),
            Err(FoldError::FileTooLarge { .. })
        ));
    }
    // Within the limit but past the list.
    assert!(matches!(
        read_list(&attribute(0, b"a", b"1"), 4096),
        Err(FoldError::Corrupt(_))
    ));
}

#[test]
fn a_huge_value_is_refused() {
    for len in [65_537u32, u32::MAX] {
        let mut list = attribute(0, b"a", b"");
        let at = list.len() - 4;
        list[at..].copy_from_slice(&len.to_le_bytes());
        assert!(matches!(
            read_list(&list, 1),
            Err(FoldError::FileTooLarge { max: 65_536, .. })
        ));
        // The same claim made by a shared value.
        let mut img = Image::new();
        let value = img.xattr_bytes(&len.to_le_bytes());
        img.xattr_id(&shared_entry(value), 1);
        assert!(matches!(
            read(&finish(img, 0)),
            Err(FoldError::FileTooLarge { max: 65_536, .. })
        ));
    }
}

#[test]
fn the_policy_bounds_count_and_bytes() {
    // One value of 60,000 bytes, listed 40 times.
    let mut img = Image::new();
    let value = img.xattr_bytes(&sized(&vec![7; 60_000]));
    let list = shared_entry(value).repeat(40);
    img.xattr_id(&list, 40);
    let image = finish(img, 0);
    assert!(matches!(
        read(&image),
        Err(FoldError::FileTooLarge { max: 1_048_576, .. })
    ));
    let mut fs = open(&image).unwrap();
    let root = fs.root();
    fs.set_read_policy(ReadPolicy::default().with_max_xattr_bytes(4 << 20));
    assert_eq!(fs.xattrs(root).unwrap().len(), 40);
    fs.set_read_policy(ReadPolicy::default().with_max_xattrs(39));
    assert!(matches!(
        fs.xattrs(root),
        Err(FoldError::FileTooLarge { max: 39, .. })
    ));
}

#[test]
fn a_reference_is_followed_once() {
    // An entry whose reference points at its own value field reads the
    // reference as the value and stops.
    let at = shared_entry(0).len() - 12;
    assert_eq!(
        pairs(read_list(&shared_entry(at as u64), 1).unwrap()),
        [(b"user.s".to_vec(), (at as u64).to_le_bytes().to_vec())]
    );
}

#[test]
fn bad_references_and_entries_are_typed() {
    for reference in [u64::MAX, 1 << 40, 1 << 16, 8191] {
        assert!(
            matches!(
                read_list(&shared_entry(reference), 1),
                Err(FoldError::Corrupt(_))
            ),
            "{reference}"
        );
    }
    assert!(matches!(
        read_list(&attribute(OUT_OF_LINE, b"s", b"1234567"), 1),
        Err(FoldError::Corrupt(_))
    ));
    for kind in [3, 0x0200, 0xFFFF] {
        assert!(matches!(
            read_list(&attribute(kind, b"a", b""), 1),
            Err(FoldError::Unsupported(_))
        ));
    }
    for name in [&b""[..], &[b'n'; 251], b"a\0b"] {
        assert!(matches!(
            read_list(&attribute(0, name, b""), 1),
            Err(FoldError::Corrupt(_))
        ));
    }
    let longest = read_list(&attribute(0, &[b'n'; 250], b""), 1).unwrap();
    assert_eq!(longest[0].name.len(), 255);
}

#[test]
fn a_header_that_points_nowhere_is_corrupt() {
    let image = finish(root_with(&attribute(0, b"a", b"1"), 1), 0);
    let header = usize::try_from(u64::from_le_bytes(image[56..64].try_into().unwrap())).unwrap();
    let patched = |at: usize, bytes: &[u8]| {
        let mut image = image.clone();
        image[at..at + bytes.len()].copy_from_slice(bytes);
        image
    };
    let cases = [
        patched(header, &u64::MAX.to_le_bytes()),
        patched(header, &0u64.to_le_bytes()),
        patched(header + 8, &0u32.to_le_bytes()),
        patched(header + 8, &u32::MAX.to_le_bytes()),
        patched(header + 16, &u64::MAX.to_le_bytes()),
        patched(header + 16, &0u64.to_le_bytes()),
        patched(56, &(image.len() as u64).to_le_bytes()),
        patched(56, &(image.len() as u64 - 4).to_le_bytes()),
    ];
    for (case, image) in cases.iter().enumerate() {
        assert!(matches!(read(image), Err(FoldError::Corrupt(_))), "{case}");
    }
}
