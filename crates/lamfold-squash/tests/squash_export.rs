//! The export table: Every node of a `mksquashfs` image has to come back from
//! its inode number, and hand-built tables that lead nowhere have to say so.

#![allow(dead_code, reason = "a build without gzip runs the hand-built cases")]

#[macro_use]
#[path = "support/fixture.rs"]
mod fixture;

mod common;

use std::collections::BTreeMap;

use common::{open, with_cx, Image};
use lamfold::{FileKind, FoldError, FoldFrontend, NodeId, SliceSource};
use lamfold_squash::SquashFs;

/// Every node of the volume by inode number, root included.
fn walked(fs: &mut SquashFs<SliceSource<'_>>) -> BTreeMap<u32, NodeId> {
    let root = fs.root();
    let mut out = BTreeMap::from([(fs.attributes(root).unwrap().inode_number, root)]);
    let mut todo = vec![root];
    with_cx(|cx| {
        while let Some(dir) = todo.pop() {
            for e in fs.read_dir(dir, cx).unwrap() {
                let number = fs.attributes(e.node).unwrap().inode_number;
                // Hard links are one node under one number.
                assert!(out.insert(number, e.node).is_none_or(|n| n == e.node));
                if e.kind == FileKind::Directory {
                    todo.push(e.node);
                }
            }
        }
    });
    out
}

#[test]
#[cfg(feature = "gzip")]
fn every_inode_number_leads_back_to_its_node() {
    for img in [fixture!("xattrs.sqfs"), fixture!("features-gzip.sqfs")] {
        let mut fs = SquashFs::open_with_policy(SliceSource::new(img), Default::default()).unwrap();
        let nodes = walked(&mut fs);
        let count = u32::from_le_bytes(img[4..8].try_into().unwrap());
        assert!(nodes.keys().copied().eq(1..=count));
        for (&number, &node) in &nodes {
            assert_eq!(fs.node_by_inode_number(number).unwrap(), node, "{number}");
        }
        for number in [0, count + 1, u32::MAX] {
            assert!(matches!(
                fs.node_by_inode_number(number),
                Err(FoldError::NotFound)
            ));
        }
    }
}

/// `files` numbered files after a root that's number 1, with `exports` in place
/// of the true table where it's given.
fn numbered(files: u32, exports: impl FnOnce(&mut Vec<u64>)) -> Vec<u8> {
    let mut img = Image::new();
    let mut refs = vec![0];
    for i in 0..files {
        let inode = img.file(b"");
        img.number(inode, i + 2);
        refs.push(inode);
    }
    let root = img.dir(&[]);
    img.number(root, 1);
    refs[0] = root;
    exports(&mut refs);
    img.exports = refs;
    img.finish(root)
}

fn by_number(image: &[u8], number: u32) -> lamfold::Result<NodeId> {
    open(image)?.node_by_inode_number(number)
}

#[test]
fn a_table_of_more_than_one_block() {
    let image = numbered(1500, |_| {});
    let mut fs = open(&image).unwrap();
    for number in [2, 1024, 1025, 1501] {
        let node = fs.node_by_inode_number(number).unwrap();
        assert_eq!(fs.attributes(node).unwrap().inode_number, number);
    }
    assert_eq!(fs.node_by_inode_number(1).unwrap(), fs.root());
}

#[test]
fn an_image_without_the_table_is_unsupported() {
    let mut img = Image::new();
    let root = img.dir(&[]);
    assert!(matches!(
        by_number(&img.finish(root), 1),
        Err(FoldError::Unsupported(_))
    ));
}

#[test]
fn an_entry_that_leads_elsewhere_is_corrupt() {
    for reference in [u64::MAX, 1 << 48, 1 << 40, 8000, 1] {
        let image = numbered(2, |refs| refs[1] = reference);
        assert!(
            matches!(by_number(&image, 2), Err(FoldError::Corrupt(_))),
            "{reference}"
        );
    }
    // Another inode's reference.
    let image = numbered(2, |refs| refs[1] = refs[2]);
    assert!(matches!(by_number(&image, 2), Err(FoldError::Corrupt(_))));
    assert!(by_number(&image, 3).is_ok());
}

#[test]
fn a_table_that_points_nowhere_is_corrupt() {
    let image = numbered(2, |_| {});
    let table = usize::try_from(u64::from_le_bytes(image[88..96].try_into().unwrap())).unwrap();
    let patched = |at: usize, bytes: &[u8]| {
        let mut image = image.clone();
        image[at..at + bytes.len()].copy_from_slice(bytes);
        image
    };
    let cases = [
        patched(table, &u64::MAX.to_le_bytes()),
        patched(table, &0u64.to_le_bytes()),
        patched(88, &(image.len() as u64 - 4).to_le_bytes()),
        patched(88, &(image.len() as u64).to_le_bytes()),
    ];
    for (case, image) in cases.iter().enumerate() {
        assert!(
            matches!(by_number(image, 2), Err(FoldError::Corrupt(_))),
            "{case}"
        );
    }
    // A count that would put the pointer past the file system.
    let huge = patched(4, &u32::MAX.to_le_bytes());
    assert!(matches!(
        by_number(&huge, u32::MAX),
        Err(FoldError::Corrupt(_))
    ));
}
