//! How records with the same path combine, and what a hostile or malformed
//! archive does to the tree.
//!
//! The replacement rules were observed on a running Linux 6.12 kernel
//! unpacking a hand-built initramfs and listing the result, not read from any
//! source: A file or symlink record lands on a directory only if it's empty, and
//! a directory record on an existing directory sets its mode.

use lamfold::{
    read_dir_path, read_path, FileKind, FoldError, FoldFrontend, Metadata, NoVerifier, SliceSource,
    SubstrateCtx,
};
use lamfold_cpio::Cpio;

const FILE: u32 = 0o100_644;
const DIR: u32 = 0o040_755;
const LINK: u32 = 0o120_777;

/// One newc record, with the name's bytes as given so a test can put a NUL in it.
fn record(name: &[u8], mode: u32, data: &[u8]) -> Vec<u8> {
    let fields = [
        0,
        mode,
        0,
        0,
        1,
        0,
        data.len() as u32,
        0,
        0,
        0,
        0,
        name.len() as u32 + 1,
        0,
    ];
    let mut out = b"070701".to_vec();
    for field in fields {
        out.extend_from_slice(format!("{field:08X}").as_bytes());
    }
    out.extend_from_slice(name);
    out.push(0);
    out.resize(out.len().next_multiple_of(4), 0);
    out.extend_from_slice(data);
    out.resize(out.len().next_multiple_of(4), 0);
    out
}

fn entry(name: &str, mode: u32, data: &str) -> Vec<u8> {
    record(name.as_bytes(), mode, data.as_bytes())
}

/// The records, then a trailer.
fn archive(records: &[Vec<u8>]) -> Vec<u8> {
    let mut out = records.concat();
    out.extend(record(b"TRAILER!!!", 0, b""));
    out
}

fn open(image: &[u8]) -> Result<Cpio<SliceSource<'_>>, FoldError> {
    let nov = NoVerifier;
    let mut cx = SubstrateCtx { verifier: &nov };
    Cpio::open(SliceSource::new(image), &mut cx)
}

fn names(fs: &mut Cpio<SliceSource<'_>>, path: &str) -> Vec<String> {
    let nov = NoVerifier;
    let mut cx = SubstrateCtx { verifier: &nov };
    read_dir_path(fs, &mut cx, path)
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect()
}

fn metadata(fs: &mut Cpio<SliceSource<'_>>, path: &str) -> Metadata {
    let nov = NoVerifier;
    let mut cx = SubstrateCtx { verifier: &nov };
    let mut node = fs.root();
    for comp in path.split('/').filter(|c| !c.is_empty()) {
        node = fs.lookup(node, comp, &mut cx).unwrap().unwrap();
    }
    fs.metadata(node, &mut cx).unwrap()
}

fn read(fs: &mut Cpio<SliceSource<'_>>, path: &str) -> Vec<u8> {
    let nov = NoVerifier;
    let mut cx = SubstrateCtx { verifier: &nov };
    read_path(fs, &mut cx, path).unwrap()
}

/// An initramfs is several archives, and a later one lands on what an earlier
/// one made. The kernel's `rmdir` fails on a directory with anything in it, so
/// the directory stays.
#[test]
fn a_file_or_link_keeps_a_directory_that_has_entries() {
    let mut image = archive(&[
        entry("k1", DIR, ""),
        entry("k1/x", FILE, "inside k1\n"),
        entry("k2", DIR, ""),
        entry("k2/x", FILE, "inside k2\n"),
        entry("k3/a/b", FILE, "deep\n"),
        entry("k4", DIR, ""),
        entry("k4/e", DIR, ""),
        entry("k5", DIR, ""),
    ]);
    image.extend(archive(&[
        entry("k1", FILE, "file over a directory\n"),
        entry("k2", LINK, "elsewhere"),
        entry("k3", FILE, "file over a deep directory\n"),
        entry("k4", FILE, "file over a directory with an empty one\n"),
        entry("k5", FILE, "file over an empty directory\n"),
    ]));
    let mut fs = open(&image).unwrap();
    for dir in ["k1", "k2", "k3", "k4"] {
        assert_eq!(metadata(&mut fs, dir).kind, FileKind::Directory, "{dir}");
    }
    assert_eq!(read(&mut fs, "/k1/x"), b"inside k1\n");
    assert_eq!(read(&mut fs, "/k2/x"), b"inside k2\n");
    assert_eq!(read(&mut fs, "/k3/a/b"), b"deep\n");
    assert_eq!(names(&mut fs, "/k4"), ["e"]);
    // An empty directory is removed first, so the file takes its place.
    assert_eq!(metadata(&mut fs, "k5").kind, FileKind::Regular);
}

/// A link replaces an empty directory but not one with entries, inside one
/// archive as across two.
#[test]
fn a_link_over_an_empty_directory_replaces_it() {
    let image = archive(&[
        entry("d", DIR, ""),
        entry("d", LINK, "target"),
        entry("e", DIR, ""),
        entry("e/x", FILE, "x"),
        entry("e", LINK, "target"),
    ]);
    let mut fs = open(&image).unwrap();
    assert_eq!(metadata(&mut fs, "d").kind, FileKind::Symlink);
    assert_eq!(metadata(&mut fs, "e").kind, FileKind::Directory);
}

/// A directory record on a directory that exists sets its mode, as when the
/// kernel unpacks the archive, including one made only because a child's name
/// implied it.
#[test]
fn a_directory_record_sets_the_mode_of_an_existing_directory() {
    let image = archive(&[
        entry("a", 0o040_700, ""),
        entry("a/x", FILE, "x"),
        entry("b/x", FILE, "x"),
        entry("a", 0o040_755, ""),
        entry("b", 0o040_711, ""),
    ]);
    let mut fs = open(&image).unwrap();
    assert_eq!(metadata(&mut fs, "a").mode, 0o755);
    assert_eq!(metadata(&mut fs, "b").mode, 0o711);
    assert_eq!(read(&mut fs, "/a/x"), b"x");
}

fn refusal(image: &[u8]) -> FoldError {
    match open(image) {
        Ok(_) => panic!("the archive opened"),
        Err(e) => e,
    }
}

/// Each record `{i}/a/a/...` implies a node per component, so a few hundred
/// kilobytes name more nodes than any real initramfs has. Published 0.1.2 built
/// a node for each of them, and an 8.5 KB gzip member reached 929 MB.
#[test]
fn a_deep_tree_of_too_many_nodes_is_refused() {
    let tail = "/a".repeat(2000);
    let records: Vec<_> = (0..600)
        .map(|i| entry(&format!("{i}{tail}"), FILE, ""))
        .collect();
    let image = archive(&records);
    assert!(image.len() < 4 << 20);
    match refusal(&image) {
        FoldError::Unsupported("cpio_too_many_entries") => {}
        other => panic!("{other:?}"),
    }
}

/// Names the tree would keep are bounded in bytes too, since a node's name can
/// be as long as the kernel's `PATH_MAX`.
#[test]
fn names_of_more_than_32_mib_are_refused() {
    let long = "n".repeat(4000);
    let records: Vec<_> = (0..9_000)
        .map(|i| entry(&format!("{i:05}{long}"), FILE, ""))
        .collect();
    match refusal(&archive(&records)) {
        FoldError::Unsupported("cpio_names_too_large") => {}
        other => panic!("{other:?}"),
    }
}

/// The limit is on entries below the root: 2^18 open and one more doesn't.
#[test]
fn the_entry_limit_is_exact() {
    let flat = |count: usize| {
        let records: Vec<_> = (0..count)
            .map(|i| entry(&format!("f{i}"), FILE, ""))
            .collect();
        archive(&records)
    };
    assert!(open(&flat(1 << 18)).is_ok());
    match refusal(&flat((1 << 18) + 1)) {
        FoldError::Unsupported("cpio_too_many_entries") => {}
        other => panic!("{other:?}"),
    }
}

/// A tree of a size an initramfs really has opens, so the limit isn't in the way.
#[test]
fn a_tree_of_a_hundred_thousand_nodes_opens() {
    let records: Vec<_> = (0..100_000)
        .map(|i| entry(&format!("d{}/f{i}", i % 100), FILE, "x"))
        .collect();
    let image = archive(&records);
    let mut fs = open(&image).unwrap();
    assert_eq!(names(&mut fs, "/d7").len(), 1000);
}
