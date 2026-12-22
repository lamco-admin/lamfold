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

const GZIP_ONLY: &[u8] = include_bytes!("fixtures/gzip_only.cpio");
const MAIN_ODC: &[u8] = include_bytes!("fixtures/main_odc.cpio");
const MAIN_BIN: &[u8] = include_bytes!("fixtures/main_bin.cpio");

fn assert_not_an_archive(image: &[u8], what: &str) {
    match refusal(image) {
        FoldError::Corrupt("cpio_not_an_archive") => {}
        other => panic!("{what}: {other:?}"),
    }
}

/// Published 0.1.2 opened each of these as an empty tree, so a caller that
/// skipped `probe` read a partition of zeros as an initramfs with nothing in it.
#[test]
fn input_that_isn_t_an_archive_is_refused() {
    assert_not_an_archive(b"", "empty");
    assert_not_an_archive(&[0; 4096], "zeros");
    assert_not_an_archive(&[0xAB; 4096], "0xAB");
    assert_not_an_archive(&b"just some text, not a cpio archive\n".repeat(60), "text");
    assert_not_an_archive(b"070707 but nothing a header would hold", "bad odc");
    // A record header that stops short is an archive that ends early, not
    // another format.
    assert_not_an_archive(&MAIN_ODC[..50], "odc cut in the header");
    assert_not_an_archive(&MAIN_BIN[..20], "binary cut in the header");
}

/// An archive of only a trailer is an archive, and empty.
#[test]
fn an_archive_with_only_a_trailer_is_empty() {
    let image = archive(&[]);
    let mut fs = open(&image).unwrap();
    assert!(names(&mut fs, "/").is_empty());
}

/// The kernel skips zero bytes before an archive, so an initramfs padded in
/// front reads as the archive does.
#[test]
fn zero_bytes_before_an_archive_are_skipped() {
    let mut image = vec![0u8; 16];
    image.extend(archive(&[entry("init", FILE, "#!/bin/sh\n")]));
    let mut fs = open(&image).unwrap();
    assert_eq!(read(&mut fs, "/init"), b"#!/bin/sh\n");
}

/// An initramfs that is one compressed archive, as `mkinitramfs` writes it
/// without microcode, is read as the kernel does. Published 0.1.2 opened it as
/// an empty tree.
#[cfg(feature = "gzip")]
#[test]
fn a_compressed_archive_first_is_read() {
    let mut fs = open(GZIP_ONLY).unwrap();
    assert_eq!(read(&mut fs, "/init"), b"#!/bin/sh\necho init\n");
    assert_eq!(read(&mut fs, "/lib/c.so"), b"one file, three names\n");
}

/// With the codec off the refusal names the missing codec, not an empty tree.
/// Another crate in the build can switch the codec on for `lamfold` anyway, so
/// the test asks it.
#[cfg(not(feature = "gzip"))]
#[test]
fn a_compressed_archive_first_names_the_missing_codec() {
    let missing = matches!(
        lamfold::decode_stream(lamfold::StreamCodec::Gzip, GZIP_ONLY, 1 << 20),
        Err(FoldError::Unsupported(_))
    );
    if !missing {
        assert!(open(GZIP_ONLY).is_ok());
        return;
    }
    match refusal(GZIP_ONLY) {
        FoldError::Unsupported(what) => assert!(what.contains("deflate"), "{what}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn single_odc_and_binary_archives_read() {
    for (image, what) in [(MAIN_ODC, "odc"), (MAIN_BIN, "binary")] {
        let mut fs = open(image).unwrap();
        assert_eq!(read(&mut fs, "/init"), b"#!/bin/sh\necho init\n", "{what}");
        assert_eq!(read(&mut fs, "/etc/os-release").len(), 28, "{what}");
    }
}

/// Published 0.1.2 opened a single archive cut short with the records before
/// the cut and no error.
#[test]
fn a_single_archive_cut_short_is_refused() {
    for (image, what) in [(MAIN_ODC, "odc"), (MAIN_BIN, "binary")] {
        for cut in [image.len() / 3, image.len() / 2] {
            match refusal(&image[..cut]) {
                FoldError::Corrupt("cpio_truncated") => {}
                other => panic!("{what} cut at {cut}: {other:?}"),
            }
        }
    }
}

/// The kernel reads a record's name as a C string, so bytes after a NUL inside
/// the name's size are ignored. Published 0.1.2 kept them in the name.
#[test]
fn a_name_ends_at_a_nul() {
    let image = archive(&[
        record(b"n1\0junk", FILE, b"kept\n"),
        record(b"d\0/not/a/path", DIR, b""),
    ]);
    let mut fs = open(&image).unwrap();
    assert_eq!(names(&mut fs, "/"), ["d", "n1"]);
    assert_eq!(read(&mut fs, "/n1"), b"kept\n");
}

/// A NUL can end the trailer's name too.
#[test]
fn a_trailer_name_ends_at_a_nul_too() {
    let mut image = record(b"a", FILE, b"a");
    image.extend(record(b"TRAILER!!!\0x", 0, b""));
    let mut fs = open(&image).unwrap();
    assert_eq!(names(&mut fs, "/"), ["a"]);
}

/// Each of these names walks 2,040 components of a directory that exists, so
/// they create nothing and a limit on nodes never sees them. The work is bounded
/// instead: Published 0.1.2 took seconds for 640 KB of names that lead through
/// links, which compress well.
#[test]
fn names_that_walk_an_existing_tree_have_a_work_limit() {
    let walk = "x/".repeat(2040);
    let mut records = vec![entry(&format!("{walk}end"), FILE, "")];
    records.extend((0..3_000).map(|i| entry(&format!("{walk}f{i:04}"), FILE, "")));
    match refusal(&archive(&records)) {
        FoldError::Unsupported("cpio_path_work_exceeded") => {}
        other => panic!("{other:?}"),
    }
}

/// `Metadata::mode` is the permission bits (with setuid, setgid and sticky) and
/// never a file type, for every kind of node, as in the other lamfold crates.
#[test]
fn metadata_mode_has_no_file_type_bits() {
    let image = archive(&[
        entry("setuid", 0o104_755, ""),
        entry("dir", 0o041_777, ""),
        entry("dir/link", 0o120_777, "setuid"),
        entry("implied/leaf", FILE, ""),
        record(b"fifo", 0o010_600, b""),
    ]);
    let mut fs = open(&image).unwrap();
    for (path, mode) in [
        ("setuid", 0o4755),
        ("dir", 0o1777),
        ("dir/link", 0o777),
        ("implied", 0o755),
        ("implied/leaf", 0o644),
        ("fifo", 0o600),
    ] {
        assert_eq!(metadata(&mut fs, path).mode, mode, "{path}");
    }
}

/// A record of the old binary or odc format whose name runs to the end of the
/// input, with no data after it. The reader hands back an empty slice that
/// doesn't point into the input, and `open` took its offset from the pointer
/// difference: A debug build panicked with "attempt to subtract with overflow",
/// and a release build stored a wrapped offset that panicked on the first read of
/// the node. The first five files are the smallest the fuzzer found (a 587 and
/// an 875 byte one among them), and the last is a regular file.
const DANGLING_EMPTY: &[(&str, &[u8])] = &[
    ("29", include_bytes!("fixtures/dangling_empty_29.bin")),
    ("33", include_bytes!("fixtures/dangling_empty_33.bin")),
    ("59", include_bytes!("fixtures/dangling_empty_59.bin")),
    ("587", include_bytes!("fixtures/dangling_empty_587.bin")),
    ("875", include_bytes!("fixtures/dangling_empty_875.bin")),
    (
        "regular",
        include_bytes!("fixtures/dangling_empty_regular.bin"),
    ),
];

#[test]
fn a_record_that_runs_past_the_input_is_refused() {
    for (what, image) in DANGLING_EMPTY {
        match open(image) {
            Err(FoldError::Corrupt("cpio_truncated")) => {}
            Err(other) => panic!("{what}: {other:?}"),
            Ok(_) => panic!("{what}: opened"),
        }
    }
}
