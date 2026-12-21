//! The id table, which every inode indexes for its owner and group.

mod common;

use common::{entry, open, with_cx, Image, FILE};
use lamfold::{FoldError, FoldFrontend};

/// An id table of `count` entries, each telling its index, and one file for
/// each pair of indexes.
fn owned(count: u32, owners: &[(u16, u16)]) -> Vec<u8> {
    let mut img = Image::new();
    img.ids = (0..count).map(|i| u32::MAX - i).collect();
    let entries: Vec<_> = owners
        .iter()
        .enumerate()
        .map(|(i, &(uid, gid))| {
            let inode = img.file(b"");
            img.owner(inode, uid, gid);
            entry(format!("f{i:02}"), inode, FILE)
        })
        .collect();
    let root = img.dir(&entries);
    img.finish(root)
}

fn owners_of(image: &[u8], names: usize) -> Vec<lamfold::Result<(u32, u32)>> {
    let mut fs = open(image).unwrap();
    let root = fs.root();
    with_cx(|cx| {
        (0..names)
            .map(|i| {
                let node = fs.lookup(root, &format!("f{i:02}"), cx)?.unwrap();
                fs.attributes(node).map(|a| (a.uid, a.gid))
            })
            .collect()
    })
}

#[test]
fn the_largest_table_the_format_holds() {
    // 32 metadata blocks of ids, read in an order that moves between them.
    let owners = [(0, 65534), (2047, 2048), (65534, 0), (4096, 4095), (1, 1)];
    let image = owned(65535, &owners);
    for (got, (uid, gid)) in owners_of(&image, owners.len()).into_iter().zip(owners) {
        assert_eq!(
            got.unwrap(),
            (u32::MAX - u32::from(uid), u32::MAX - u32::from(gid))
        );
    }
}

#[test]
fn an_index_past_the_table_is_corrupt() {
    for count in [1u16, 2048, 2049] {
        for owner in [(count, 0), (0, count), (u16::MAX, 0)] {
            let image = owned(u32::from(count), &[owner]);
            assert!(
                matches!(owners_of(&image, 1)[0], Err(FoldError::Corrupt(_))),
                "{count} {owner:?}"
            );
        }
    }
}

#[test]
fn a_count_the_table_does_not_hold_is_corrupt() {
    // One block is stored; the superblock claims ids that need a second.
    let mut image = owned(1, &[(2048, 0)]);
    image[26..28].copy_from_slice(&2049u16.to_le_bytes());
    let failed = match open(&image) {
        Err(e) => e,
        Ok(_) => owners_of(&image, 1).remove(0).unwrap_err(),
    };
    assert!(matches!(failed, FoldError::Corrupt(_)), "{failed:?}");
}

#[test]
fn a_pointer_that_leads_nowhere_is_corrupt() {
    let image = owned(1, &[(0, 0)]);
    let table = usize::try_from(u64::from_le_bytes(image[48..56].try_into().unwrap())).unwrap();
    for pointer in [0u64, u64::MAX, table as u64] {
        let mut image = image.clone();
        image[table..table + 8].copy_from_slice(&pointer.to_le_bytes());
        assert!(matches!(
            owners_of(&image, 1)[0],
            Err(FoldError::Corrupt(_))
        ));
    }
}
