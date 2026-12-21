//! Integration test against a real `cpio -H newc` archive.
//!
//! Fixture `fixtures/initramfs.newc` (built with `find -printf '%P' | cpio -o -H newc`):
//!   readme.txt    "romfs root file\n"  (16 B)   [shared tree from the romfs fixture]
//!   sub/inner.txt "nested file\n"       (12 B)
//!   big.dat       byte[i] = i % 256     (300000 B)
//!   link.txt   → readme.txt             (symlink)

use lamfold::{
    read_dir_path, read_path, FileKind, FoldFrontend, NoVerifier, SliceSource, SubstrateCtx,
};
use lamfold_cpio::Cpio;

const ARCHIVE: &[u8] = include_bytes!("fixtures/initramfs.newc");

#[test]
fn probe_accepts_newc() {
    let mut src = SliceSource::new(ARCHIVE);
    assert!(Cpio::probe(&mut src).unwrap());
}

#[test]
fn probe_rejects_non_cpio() {
    let junk = vec![0xABu8; 4096];
    let mut src = SliceSource::new(&junk);
    assert!(!Cpio::probe(&mut src).unwrap());
}

#[test]
fn builds_tree_reads_files_and_symlink() {
    let nov = NoVerifier;
    let mut cx = SubstrateCtx { verifier: &nov };

    let mut fs = Cpio::open(SliceSource::new(ARCHIVE), &mut cx).unwrap();
    let root = fs.root();

    let names: Vec<String> = fs
        .read_dir(root, &mut cx)
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert!(names.contains(&"readme.txt".to_string()), "got {names:?}");
    assert!(names.contains(&"big.dat".to_string()), "got {names:?}");
    assert!(names.contains(&"sub".to_string()), "got {names:?}");
    assert!(names.contains(&"link.txt".to_string()), "got {names:?}");

    let readme = fs.lookup(root, "readme.txt", &mut cx).unwrap().unwrap();
    let md = fs.metadata(readme, &mut cx).unwrap();
    assert_eq!(md.kind, FileKind::Regular);
    assert_eq!(md.size, 16);
    let mut buf = vec![0u8; 16];
    let n = fs.read_at(readme, 0, &mut buf, &mut cx).unwrap();
    assert_eq!(&buf[..n], b"romfs root file\n");

    // Directory implied by the nested path "sub/inner.txt".
    let sub = fs.lookup(root, "sub", &mut cx).unwrap().unwrap();
    assert_eq!(fs.metadata(sub, &mut cx).unwrap().kind, FileKind::Directory);
    let inner = fs.lookup(sub, "inner.txt", &mut cx).unwrap().unwrap();
    let mut ibuf = vec![0u8; 12];
    fs.read_at(inner, 0, &mut ibuf, &mut cx).unwrap();
    assert_eq!(&ibuf, b"nested file\n");

    let link = fs.lookup(root, "link.txt", &mut cx).unwrap().unwrap();
    assert_eq!(fs.metadata(link, &mut cx).unwrap().kind, FileKind::Symlink);
    assert_eq!(fs.read_link(link, &mut cx).unwrap().unwrap(), b"readme.txt");

    let big = fs.lookup(root, "big.dat", &mut cx).unwrap().unwrap();
    assert_eq!(fs.metadata(big, &mut cx).unwrap().size, 300_000);
    let mut bbuf = vec![0u8; 300_000];
    let bn = fs.read_at(big, 0, &mut bbuf, &mut cx).unwrap();
    assert_eq!(bn, 300_000);
    assert!(bbuf.iter().enumerate().all(|(i, &b)| b == (i % 256) as u8));

    let mut mid = vec![0u8; 500];
    let mn = fs.read_at(big, 150_000, &mut mid, &mut cx).unwrap();
    assert_eq!(mn, 500);
    assert!(mid
        .iter()
        .enumerate()
        .all(|(i, &b)| b == ((150_000 + i) % 256) as u8));

    assert_eq!(fs.read_at(big, 300_000, &mut bbuf, &mut cx).unwrap(), 0);
    assert!(fs.lookup(root, "nope", &mut cx).unwrap().is_none());
}

const FILE: usize = 0o100_644;
const DIR: usize = 0o040_755;
const LINK: usize = 0o120_777;

/// A newc archive of regular files, each holding its own name.
fn newc(names: &[&str]) -> Vec<u8> {
    let records: Vec<_> = names.iter().map(|n| (*n, FILE, *n)).collect();
    archive(&records)
}

/// A newc archive of `(name, mode, data)` records.
fn archive(records: &[(&str, usize, &str)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (ino, &(name, mode, data)) in records.iter().chain(&[("TRAILER!!!", 0, "")]).enumerate() {
        let fields = [
            ino + 1,
            mode,
            0,
            0,
            1,
            0,
            data.len(),
            0,
            0,
            0,
            0,
            name.len() + 1,
            0,
        ];
        out.extend_from_slice(b"070701");
        for field in fields {
            out.extend_from_slice(format!("{field:08X}").as_bytes());
        }
        out.extend_from_slice(name.as_bytes());
        out.push(0);
        out.resize(out.len().next_multiple_of(4), 0);
        out.extend_from_slice(data.as_bytes());
        out.resize(out.len().next_multiple_of(4), 0);
    }
    out
}

#[test]
fn dotdot_in_a_record_name_is_the_parent() {
    let image = newc(&[
        "d/e/f",
        "d/e/../g",
        "../../top",
        "d/e/f/../under_a_file",
        "d/e/..",
    ]);
    let nov = NoVerifier;
    let mut cx = SubstrateCtx { verifier: &nov };
    let mut fs = Cpio::open(SliceSource::new(&image), &mut cx).unwrap();
    assert_eq!(
        read_path(&mut fs, &mut cx, "/d/g").unwrap(),
        b"d/e/../g".to_vec()
    );
    assert_eq!(
        read_path(&mut fs, &mut cx, "/top").unwrap(),
        b"../../top".to_vec()
    );
    let names = |fs: &mut Cpio<SliceSource<'_>>, cx: &mut SubstrateCtx<'_>, path| {
        read_dir_path(fs, cx, path)
            .unwrap()
            .into_iter()
            .map(|e| e.name)
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&mut fs, &mut cx, "/"), ["d", "top"]);
    assert_eq!(names(&mut fs, &mut cx, "/d"), ["e", "g"]);
    assert_eq!(names(&mut fs, &mut cx, "/d/e"), ["f"]);
}

#[test]
fn a_link_in_the_middle_of_a_record_name_is_followed() {
    let image = archive(&[
        ("usr", DIR, ""),
        ("usr/bin", DIR, ""),
        ("usr/bin/tool", FILE, "tool"),
        ("bin", LINK, "usr/bin"),
        ("abs", LINK, "/usr/bin/"),
        ("twice", LINK, "bin"),
        ("gone", LINK, "nowhere"),
        ("onfile", LINK, "usr/bin/tool"),
        ("spin", LINK, "spin"),
        ("empty", LINK, ""),
        ("was", LINK, "usr"),
        ("bin/sh", FILE, "sh"),
        ("abs/a", FILE, "a"),
        ("twice/b", FILE, "b"),
        ("bin/../up", FILE, "up"),
        ("gone/x", FILE, "x"),
        ("onfile/../y", FILE, "y"),
        ("spin/z", FILE, "z"),
        ("empty/n", FILE, "n"),
        ("was", DIR, ""),
        ("was/in", FILE, "in"),
    ]);
    let nov = NoVerifier;
    let mut cx = SubstrateCtx { verifier: &nov };
    let mut fs = Cpio::open(SliceSource::new(&image), &mut cx).unwrap();
    for (path, want) in [
        ("/usr/bin/sh", "sh"),
        ("/usr/bin/a", "a"),
        ("/usr/bin/b", "b"),
        ("/usr/up", "up"),
        ("/was/in", "in"),
        // The kernel follows an empty target to the link's directory.
        ("/n", "n"),
    ] {
        assert_eq!(
            read_path(&mut fs, &mut cx, path).unwrap(),
            want.as_bytes(),
            "{path}"
        );
    }
    let mut names = |path| {
        read_dir_path(&mut fs, &mut cx, path)
            .unwrap()
            .into_iter()
            .map(|e| e.name)
            .collect::<Vec<_>>()
    };
    // Nothing is created for a name that leads through a link the kernel
    // couldn't follow.
    assert_eq!(
        names("/"),
        ["abs", "bin", "empty", "gone", "n", "onfile", "spin", "twice", "usr", "was"]
    );
    assert_eq!(names("/usr"), ["bin", "up"]);
    assert_eq!(names("/usr/bin"), ["a", "b", "sh", "tool"]);
    assert_eq!(names("/was"), ["in"]);
}
