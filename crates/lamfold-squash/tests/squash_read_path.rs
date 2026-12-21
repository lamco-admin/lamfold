//! What the reader reads, decodes and allocates for a request.

mod common;

use common::*;
use lamfold::{FoldError, FoldFrontend};

fn pattern(len: usize, seed: usize) -> Vec<u8> {
    (0..len)
        .map(|i| ((i * 31 + i / 4096 + seed) % 251) as u8)
        .collect()
}

fn reads_at(log: &ReadLog, at: u64) -> usize {
    log.borrow().iter().filter(|r| r.0 == at).count()
}

#[test]
fn lookup_parses_only_the_matching_inode() {
    let mut img = Image::new();
    let entries: Vec<Entry> = (0..2000)
        .map(|i| entry(format!("f{i:05}"), img.file(b""), FILE))
        .collect();
    let root = img.dir(&entries);
    let img = img.finish(root);
    let (mut fs, log) = open_logged(&img).unwrap();
    log.borrow_mut().clear();
    let found = with_cx(|cx| {
        let root = fs.root();
        fs.lookup(root, "f01999", cx)
    })
    .unwrap();
    assert!(found.is_some());
    let reads = log.borrow().len();
    assert!(reads < 100, "one lookup made {reads} source reads");
}

#[test]
fn small_reads_decode_each_block_once() {
    let content = pattern(4 * BS as usize, 1);
    let mut img = Image::new();
    let file = img.file(&content);
    let root = img.dir(&[entry("f", file, FILE)]);
    let img = img.finish(root);
    let (mut fs, log) = open_logged(&img).unwrap();
    with_cx(|cx| {
        let root = fs.root();
        let node = fs.lookup(root, "f", cx).unwrap().unwrap();
        log.borrow_mut().clear();
        let mut out = vec![0u8; content.len()];
        for (i, piece) in out.chunks_mut(512).enumerate() {
            assert_eq!(fs.read_at(node, i as u64 * 512, piece, cx).unwrap(), 512);
        }
        assert_eq!(out, content);
    });
    for block in 0..4 {
        assert_eq!(
            reads_at(&log, 96 + block * u64::from(BS)),
            1,
            "block {block}"
        );
    }
    let reads = log.borrow().len();
    assert!(reads <= 8, "32 small reads made {reads} source reads");
}

#[test]
fn files_sharing_a_fragment_decode_it_once() {
    let tails = pattern(2000, 2);
    let mut img = Image::new();
    let frag = img.fragment(&tails);
    let entries: Vec<Entry> = (0..20u32)
        .map(|i| {
            let ino = img.file_inode(100, 0, (frag, i * 100), &[]);
            entry(format!("t{i:02}"), ino, FILE)
        })
        .collect();
    let root = img.dir(&entries);
    let img = img.finish(root);
    let (mut fs, log) = open_logged(&img).unwrap();
    with_cx(|cx| {
        let root = fs.root();
        for (i, e) in fs.read_dir(root, cx).unwrap().iter().enumerate() {
            let mut out = [0u8; 100];
            assert_eq!(fs.read_at(e.node, 0, &mut out, cx).unwrap(), 100);
            assert_eq!(out, tails[i * 100..][..100]);
        }
    });
    assert_eq!(reads_at(&log, 96), 1);
}

/// A block list is read as far as a request needs it, so a claim of millions of
/// blocks costs nothing until something asks for them.
#[test]
fn a_listing_and_a_stat_do_not_read_block_lists() {
    let mut img = Image::new();
    // One sparse entry is stored; the other two million are only claimed.
    let huge = img.file_inode(u32::MAX, 96, (NO_FRAG, 0), &[0]);
    let root = img.dir(&[entry("huge", huge, FILE)]);
    let img = img.finish(root);
    let mut fs = open(&img).unwrap();
    with_cx(|cx| {
        let root = fs.root();
        let list = fs.read_dir(root, cx).unwrap();
        assert_eq!(
            fs.metadata(list[0].node, cx).unwrap().size,
            u64::from(u32::MAX)
        );
        let mut out = [7u8; 64];
        assert_eq!(fs.read_at(list[0].node, 0, &mut out, cx).unwrap(), 64);
        assert_eq!(out, [0; 64]);
    });
}

#[test]
fn a_block_list_as_the_root_is_not_read_at_open() {
    let mut img = Image::new();
    let huge = img.file_inode(u32::MAX, 96, (NO_FRAG, 0), &[0]);
    let img = img.finish(huge);
    // Open either succeeds or refuses the root for not being a directory, but
    // never fails for running off the end of a block list it had no reason to
    // read.
    let err = open(&img).err();
    assert!(
        !matches!(err, Some(FoldError::Io(_))),
        "open read the block list: {err:?}"
    );
}

#[test]
fn a_symlink_target_claim_is_refused() {
    let mut img = Image::new();
    let link = img.symlink_inode(500 << 20, b"x");
    let root = img.dir(&[entry("l", link, LINK)]);
    let img = img.finish(root);
    let mut fs = open(&img).unwrap();
    with_cx(|cx| {
        let root = fs.root();
        let list = fs.read_dir(root, cx).unwrap();
        let err = fs.read_link(list[0].node, cx).unwrap_err();
        assert!(matches!(err, FoldError::Corrupt(_)), "{err:?}");
    });
}

#[test]
fn a_directory_size_claim_is_not_allocated() {
    let mut img = Image::new();
    let file = img.file(b"");
    let (block, offset, _) = img.listing(&[entry("a", file, FILE)]);
    let root = img.dir_inode((block, offset, (500 << 20) + 3));
    let img = img.finish(root);
    let mut fs = open(&img).unwrap();
    let err = with_cx(|cx| {
        let root = fs.root();
        fs.read_dir(root, cx)
    })
    .unwrap_err();
    assert!(matches!(err, FoldError::Corrupt(_)), "{err:?}");
}

#[test]
fn a_directory_past_the_entry_limit_is_refused() {
    let mut img = Image::new();
    let file = img.file(b"");
    let entries: Vec<Entry> = (0..(1u32 << 20) + 1)
        .map(|i| entry(format!("{i:07}"), file, FILE))
        .collect();
    let root = img.dir(&entries);
    let img = img.finish(root);
    let mut fs = open(&img).unwrap();
    let got = with_cx(|cx| {
        let root = fs.root();
        fs.read_dir(root, cx).map(|l| l.len())
    });
    assert!(
        matches!(got, Err(FoldError::FileTooLarge { .. })),
        "{got:?}"
    );
}

/// Data offsets are sums over the block list, so reads anywhere in a long file
/// must agree with the file written in order.
#[test]
fn reads_across_a_long_block_list() {
    let content = pattern(900 * BS as usize + 77, 3);
    let mut img = Image::new();
    let file = img.file(&content);
    let other = img.file(&content[..3 * BS as usize]);
    let root = img.dir(&[entry("a", file, FILE), entry("b", other, FILE)]);
    let img = img.finish(root);
    let mut fs = open(&img).unwrap();
    with_cx(|cx| {
        let root = fs.root();
        let a = fs.lookup(root, "a", cx).unwrap().unwrap();
        let b = fs.lookup(root, "b", cx).unwrap().unwrap();
        let bs = BS as usize;
        for at in [
            899 * bs + 5,
            0,
            255 * bs,
            256 * bs - 1,
            257 * bs,
            700 * bs + 9,
            512 * bs,
            3,
        ] {
            let mut out = vec![0u8; 2 * bs];
            let n = fs.read_at(a, at as u64, &mut out, cx).unwrap();
            assert_eq!(
                out[..n],
                content[at..(at + 2 * bs).min(content.len())],
                "at {at}"
            );
            let n = fs.read_at(b, 100, &mut out, cx).unwrap();
            assert_eq!(out[..n], content[100..100 + 2 * bs]);
        }
    });
}
