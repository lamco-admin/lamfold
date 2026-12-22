//! Names a listing may hold, and the shape of the tree it describes.

mod common;

use common::*;
use lamfold::{FoldError, FoldFrontend};

/// A root holding `names`, each an empty file.
fn with_names(names: &[&[u8]]) -> Vec<u8> {
    let mut img = Image::new();
    let file = img.file(b"");
    let entries: Vec<Entry> = names.iter().map(|n| entry(*n, file, FILE)).collect();
    let root = img.dir(&entries);
    img.finish(root)
}

fn list(img: &[u8]) -> lamfold::Result<Vec<String>> {
    let mut fs = open(img)?;
    with_cx(|cx| {
        let root = fs.root();
        Ok(fs.read_dir(root, cx)?.into_iter().map(|e| e.name).collect())
    })
}

fn look(img: &[u8], path: &str) -> lamfold::Result<u64> {
    let mut fs = open(img)?;
    with_cx(|cx| lamfold::resolve(&mut fs, cx, path))
}

fn assert_corrupt<T: std::fmt::Debug>(got: lamfold::Result<T>, what: &str) {
    assert!(matches!(got, Err(FoldError::Corrupt(_))), "{what}: {got:?}");
}

#[test]
fn names_that_are_not_one_path_component_are_refused() {
    let long = [b'n'; 257];
    for name in [&b"."[..], b"..", b"a/b", b"/", b"x\0y", &long] {
        let img = with_names(&[name]);
        assert_corrupt(list(&img), &String::from_utf8_lossy(name));
        assert_corrupt(look(&img, "zz"), &String::from_utf8_lossy(name));
    }
    let longest = [b'n'; 256];
    assert_eq!(
        list(&with_names(&[&longest, b"...", b".x"])).unwrap().len(),
        3
    );
}

#[test]
fn a_name_appears_once_in_a_directory() {
    assert_corrupt(list(&with_names(&[b"a", b"dup", b"dup"])), "sorted");
    assert_corrupt(list(&with_names(&[b"dup", b"a", b"dup"])), "unsorted");
    assert_eq!(
        list(&with_names(&[b"c", b"a", b"b"])).unwrap(),
        ["c", "a", "b"]
    );
}

#[test]
fn a_listing_is_exactly_as_long_as_its_inode_says() {
    let listing = |header_count: u32, entries: usize, extra: u32| {
        let mut img = Image::new();
        let file = img.file(b"");
        let mut bytes = Vec::new();
        bytes.extend(header_count.to_le_bytes());
        bytes.extend(u32::try_from(file >> 16).unwrap().to_le_bytes());
        bytes.extend(1u32.to_le_bytes());
        for i in 0..entries {
            bytes.extend((file as u16).to_le_bytes());
            bytes.extend(0u16.to_le_bytes());
            bytes.extend(FILE.to_le_bytes());
            bytes.extend(1u16.to_le_bytes());
            bytes.extend(format!("{i:02}").bytes().skip(i / 100));
        }
        let size = u32::try_from(bytes.len()).unwrap() + 3 + extra;
        bytes.extend([0u8; 64]);
        let (block, offset) = img.raw_listing(&bytes);
        let root = img.dir_inode((block, offset, size));
        img.finish(root)
    };
    assert_eq!(list(&listing(0, 1, 0)).unwrap().len(), 1);
    assert_corrupt(list(&listing(0, 1, 8)), "bytes left over");
    assert_corrupt(list(&listing(1, 1, 0)), "header counts a missing entry");
    // The format allows 256 entries under one header.
    assert_corrupt(list(&listing(256, 1, 0)), "count of 257");
}

#[test]
fn a_directory_cannot_contain_itself_or_an_ancestor() {
    // root/self -> root
    let mut img = Image::new();
    let root = img.next_inode();
    let listing = img.listing(&[entry("self", root, DIR)]);
    let root = img.dir_inode(listing);
    let img = img.finish(root);
    assert_corrupt(list(&img), "listing a self entry");
    assert_corrupt(look(&img, "self/self/self/self"), "walking a self entry");

    // root/d/e/back -> d
    let mut img = Image::new();
    let e = img.next_inode();
    // Every inode here is an extended directory of the same length.
    let d = e + 40;
    let e_list = img.listing(&[entry("back", d, DIR)]);
    assert_eq!(img.dir_inode(e_list), e);
    let d_list = img.listing(&[entry("e", e, DIR)]);
    assert_eq!(img.dir_inode(d_list), d);
    let root = img.dir(&[entry("d", d, DIR)]);
    let img = img.finish(root);
    assert!(look(&img, "d/e").is_ok());
    assert_corrupt(look(&img, "d/e/back/e"), "walking to an ancestor");
}

#[test]
fn a_directory_is_listed_in_one_place() {
    let mut img = Image::new();
    let inner = img.dir(&[]);
    let root = img.dir(&[entry("a", inner, DIR), entry("b", inner, DIR)]);
    let img = img.finish(root);
    assert_corrupt(list(&img), "one directory under two names");
}

#[test]
fn an_entry_has_the_type_of_its_inode() {
    // An entry that calls a directory a file would slip past the loop check.
    let mut img = Image::new();
    let root = img.next_inode();
    let listing = img.listing(&[entry("self", root, FILE)]);
    let root = img.dir_inode(listing);
    let img = img.finish(root);
    let mut fs = open(&img).unwrap();
    with_cx(|cx| {
        let root = fs.root();
        let node = fs.lookup(root, "self", cx).unwrap().unwrap();
        assert_corrupt(fs.metadata(node, cx), "metadata");
        assert_corrupt(fs.read_dir(node, cx), "read_dir");
    });
}

#[test]
fn listing_again_and_hard_links_are_not_loops() {
    let mut img = Image::new();
    let file = img.file(b"x");
    let inner = img.dir(&[entry("f", file, FILE)]);
    let root = img.dir(&[entry("d", inner, DIR), entry("f", file, FILE)]);
    let img = img.finish(root);
    let mut fs = open(&img).unwrap();
    with_cx(|cx| {
        let root = fs.root();
        for _ in 0..3 {
            assert_eq!(fs.read_dir(root, cx).unwrap().len(), 2);
            let a = lamfold::resolve(&mut fs, cx, "d/f").unwrap();
            let b = lamfold::resolve(&mut fs, cx, "f").unwrap();
            assert_eq!(a, b);
        }
    });
}

#[test]
fn a_symlink_loop_ends() {
    let mut img = Image::new();
    let link = img.symlink_inode(1, b"l");
    let root = img.dir(&[entry("l", link, LINK)]);
    let img = img.finish(root);
    let got = look(&img, "l");
    assert!(matches!(got, Err(FoldError::InvalidPath(_))), "{got:?}");
}
