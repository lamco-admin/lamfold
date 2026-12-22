//! Modes, owners and times against `unsquashfs -lln`'s listing of the same
//! image, from `fixtures/regenerate-attrs.sh`.
#![cfg(feature = "gzip")]

mod common;
#[macro_use]
#[path = "support/fixture.rs"]
mod fixture;

use std::collections::BTreeMap;

use lamfold::{FileKind, FoldError, FoldFrontend, NodeId, SliceSource};
use lamfold_squash::SquashFs;

use common::{entry, with_cx, Image, FILE};

/// `ls`'s ten characters for a mode.
fn letters(mode: u32) -> String {
    let kind = match mode & 0o170_000 {
        0o040_000 => 'd',
        0o100_000 => '-',
        0o120_000 => 'l',
        0o060_000 => 'b',
        0o020_000 => 'c',
        0o010_000 => 'p',
        0o140_000 => 's',
        _ => '?',
    };
    let mut out = String::from(kind);
    for (shift, special, set, unset) in [
        (6, 0o4000, 's', 'S'),
        (3, 0o2000, 's', 'S'),
        (0, 0o1000, 't', 'T'),
    ] {
        let bits = mode >> shift;
        out.push(if bits & 4 != 0 { 'r' } else { '-' });
        out.push(if bits & 2 != 0 { 'w' } else { '-' });
        out.push(match (mode & special != 0, bits & 1 != 0) {
            (true, true) => set,
            (true, false) => unset,
            (false, true) => 'x',
            (false, false) => '-',
        });
    }
    out
}

/// `YYYY-MM-DD HH:MM` in UTC.
fn minute(time: u32) -> String {
    let (mut days, secs) = (time / 86_400, time % 86_400);
    let leap = |y: u32| y.is_multiple_of(4) && (!y.is_multiple_of(100) || y.is_multiple_of(400));
    let mut year = 1970;
    while days >= 365 + u32::from(leap(year)) {
        days -= 365 + u32::from(leap(year));
        year += 1;
    }
    let lengths = [
        31,
        28 + u32::from(leap(year)),
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let mut month = 0;
    while days >= lengths[month] {
        days -= lengths[month];
        month += 1;
    }
    format!(
        "{year}-{:02}-{:02} {:02}:{:02}",
        month + 1,
        days + 1,
        secs / 3600,
        secs / 60 % 60
    )
}

/// One listed line without its size, keyed by path, and the size.
fn listed() -> BTreeMap<String, (String, Option<u64>)> {
    let text = String::from_utf8(fixture!("attrs.lln").to_vec()).unwrap();
    text.lines()
        .map(|line| {
            let mut words = line.split_whitespace();
            let mode = words.next().unwrap();
            let owner = words.next().unwrap();
            let device = mode.starts_with('c') || mode.starts_with('b');
            let size = if device {
                words.next().unwrap(); // "major,"
                words.next().unwrap();
                None
            } else {
                Some(words.next().unwrap().parse().unwrap())
            };
            let date = words.next().unwrap();
            let time = words.next().unwrap();
            let path = words.next().unwrap_or("");
            let target = words.nth(1).unwrap_or("");
            (
                path.to_owned(),
                (format!("{mode} {owner} {date} {time} {target}"), size),
            )
        })
        .collect()
}

#[test]
fn modes_owners_and_times_match_unsquashfs() {
    let img = fixture!("attrs.sqfs");
    let mut want = listed();
    let total = want.len();
    assert!(total > 3000, "{total}");
    with_cx(|cx| {
        let mut fs = SquashFs::open(SliceSource::new(img), cx).unwrap();
        let mut todo: Vec<(String, NodeId)> = vec![(String::new(), fs.root())];
        let mut wrong = Vec::new();
        while let Some((path, node)) = todo.pop() {
            let md = fs.metadata(node, cx).unwrap();
            let a = fs.attributes(node).unwrap();
            assert_eq!(md.mode, a.mode & 0o7777, "{path}");
            let target = fs
                .read_link(node, cx)
                .unwrap()
                .map_or_else(String::new, |t| String::from_utf8(t).unwrap());
            let got = format!(
                "{} {}/{} {} {target}",
                letters(a.mode),
                a.uid,
                a.gid,
                minute(a.mtime)
            );
            let (line, size) = want.remove(&path).unwrap_or_else(|| panic!("extra {path}"));
            if got != line || size.is_some_and(|s| s != md.size) {
                wrong.push(format!("{path}: {got} {} != {line} {size:?}", md.size));
            }
            if md.kind == FileKind::Directory {
                for e in fs.read_dir(node, cx).unwrap() {
                    todo.push((format!("{path}/{}", e.name), e.node));
                }
            }
        }
        assert!(
            wrong.is_empty(),
            "{}: {:#?}",
            wrong.len(),
            &wrong[..wrong.len().min(8)]
        );
        assert!(want.is_empty(), "missing {:?}", want.keys().next());
    });
}

/// The listing only goes to the minute; the seconds are what was asked for.
#[test]
fn explicit_times_are_exact() {
    let img = fixture!("attrs.sqfs");
    with_cx(|cx| {
        let mut fs = SquashFs::open(SliceSource::new(img), cx).unwrap();
        let root = fs.root();
        let times = fs.lookup(root, "times", cx).unwrap().unwrap();
        for (name, want) in [("epoch", 0), ("old", 123_456_789), ("late", 4_000_000_000)] {
            let node = fs.lookup(times, name, cx).unwrap().unwrap();
            assert_eq!(fs.attributes(node).unwrap().mtime, want, "{name}");
        }
    });
}

/// An id table whose pointer leads nowhere fails the owner and nothing else.
#[test]
fn a_bad_id_table_pointer_is_an_error() {
    let mut b = Image::new();
    let f = b.file(b"x");
    let root = b.dir(&[entry("f", f, FILE)]);
    let good = b.finish(root);
    let table = u64::from_le_bytes(good[48..56].try_into().unwrap()) as usize;
    for bad in [0, 96, good.len() as u64, u64::MAX - 1] {
        let mut img = good.clone();
        img[table..table + 8].copy_from_slice(&bad.to_le_bytes());
        with_cx(|cx| {
            let mut fs = SquashFs::open(SliceSource::new(&img), cx).unwrap();
            let root = fs.root();
            let node = fs.lookup(root, "f", cx).unwrap().unwrap();
            assert_eq!(fs.metadata(node, cx).unwrap().mode, 0o644);
            let got = fs.attributes(node);
            assert!(
                matches!(
                    got,
                    Err(FoldError::Corrupt(_) | FoldError::Io(_) | FoldError::Decompress(_))
                ),
                "{bad}: {got:?}"
            );
        });
    }
}
