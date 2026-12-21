//! Lookups through the directory index against the listing itself, which
//! `read_dir` walks from the top without it.

mod common;
#[macro_use]
#[path = "support/fixture.rs"]
mod fixture;

use lamfold::{FoldError, FoldFrontend, NodeId, SliceSource, SubstrateCtx};
use lamfold_squash::{ReadPolicy, SquashFs};

use common::{entry, open_logged, with_cx, Entry, Image, Point, DIR, FILE};

type Fs<'a> = SquashFs<SliceSource<'a>>;

/// Sorted names of different lengths, so that headers and block ends fall at
/// different places in them.
fn names(n: usize) -> Vec<String> {
    (0..n)
        .map(|i| format!("n{i:05}{}", "x".repeat(i % 7)))
        .collect()
}

/// Names that aren't there: Before the first, after the last and between.
fn absent(present: &[String]) -> Vec<String> {
    let mut out: Vec<String> = ["", " ", "a", "n", "zzzzzzzz", "\u{10FFFF}"]
        .iter()
        .map(ToString::to_string)
        .collect();
    for name in present.iter().step_by(present.len() / 40 + 1) {
        out.push(format!("{name}~"));
        out.push(name[..name.len() - 1].to_owned() + "!");
    }
    out.push(format!("{}y", present[present.len() - 1]));
    out.retain(|n| !present.contains(n));
    out
}

/// Every `step`th listed name, and every name near `near`, resolves to the node
/// the listing gave it, and no absent name resolves.
fn lookups_match(fs: &mut Fs<'_>, cx: &mut SubstrateCtx<'_>, dir: NodeId, step: usize) {
    let listed = fs.read_dir(dir, cx).unwrap();
    for (i, e) in listed.iter().enumerate() {
        if i % step == 0 || i < 3 || i + 3 >= listed.len() {
            assert_eq!(
                fs.lookup(dir, &e.name, cx).unwrap(),
                Some(e.node),
                "{}",
                e.name
            );
        }
    }
    let present: Vec<String> = listed.into_iter().map(|e| e.name).collect();
    for name in absent(&present) {
        assert_eq!(fs.lookup(dir, &name, cx).unwrap(), None, "{name:?}");
    }
}

/// The real producer's index, from `fixtures/regenerate-dirs.sh`: Every name of
/// both directories, so every index point is crossed.
#[cfg(feature = "gzip")]
#[test]
fn every_name_of_a_producers_directories_resolves() {
    let img = fixture!("dirs.sqfs");
    with_cx(|cx| {
        let mut fs = SquashFs::open(SliceSource::new(img), cx).unwrap();
        let root = fs.root();
        for count in [100, 5000] {
            let dir = fs.lookup(root, &format!("d{count}"), cx).unwrap().unwrap();
            assert_eq!(fs.read_dir(dir, cx).unwrap().len(), count);
            lookups_match(&mut fs, cx, dir, 1);
        }
    });
}

struct Built {
    img: Vec<u8>,
    points: Vec<Point>,
}

/// `/d` with `n` files and the index `tweak` leaves, and `/other` with the same
/// names on other inodes.
fn build(names: &[String], tweak: impl FnOnce(&mut Vec<Point>, &[Point])) -> Built {
    let mut b = Image::new();
    let list = |b: &mut Image| -> Vec<Entry> {
        names
            .iter()
            .map(|n| {
                entry(
                    n.as_str(),
                    b.file_inode(0, 0, (common::NO_FRAG, 0), &[]),
                    FILE,
                )
            })
            .collect()
    };
    let mine = list(&mut b);
    // Runs end where inode blocks do, so the two sets of inodes have to start
    // alike for the headers to fall in the same places.
    let used = (b.next_inode() & 0xFFFF) as usize;
    b.inode(&vec![0; common::META - used]);
    let other = list(&mut b);
    let (place, mut points) = b.listing_with_points(&mine);
    // The second listing starts as far into a block as the first, so only the
    // block tells their headers apart.
    let used = place.2 as usize - 3;
    b.raw_listing(&vec![0; used.next_multiple_of(common::META) - used]);
    let (other_place, other_points) = b.listing_with_points(&other);
    tweak(&mut points, &other_points);
    let d = b.indexed_dir(place, &points);
    let o = b.dir_inode(other_place);
    let root = b.dir(&[entry("d", d, DIR), entry("other", o, DIR)]);
    Built {
        img: b.finish(root),
        points,
    }
}

fn with_dir(img: &[u8], f: impl FnOnce(&mut Fs<'_>, &mut SubstrateCtx<'_>, NodeId)) {
    with_cx(|cx| {
        let mut fs = SquashFs::open(SliceSource::new(img), cx).unwrap();
        let root = fs.root();
        let d = fs.lookup(root, "d", cx).unwrap().unwrap();
        f(&mut fs, cx, d);
    });
}

#[test]
fn directories_of_100_5000_and_50000_entries() {
    for (n, step) in [(100, 1), (5000, 1), (50_000, 101)] {
        let built = build(&names(n), |_, _| {});
        assert_eq!(built.points.is_empty(), n == 100);
        with_dir(&built.img, |fs, cx, d| {
            lookups_match(fs, cx, d, step);
            // Each side of every index point.
            let listed = fs.read_dir(d, cx).unwrap();
            for p in &built.points {
                let i = listed
                    .iter()
                    .position(|e| e.name.as_bytes() == p.name)
                    .unwrap();
                for e in &listed[i - 1..=(i + 1).min(listed.len() - 1)] {
                    assert_eq!(fs.lookup(d, &e.name, cx).unwrap(), Some(e.node));
                }
            }
        });
    }
}

/// Bytes of stored blocks a lookup of `name` reads with nothing cached.
fn cost(img: &[u8], name: &str) -> usize {
    let (mut fs, log) = open_logged(img).unwrap();
    fs.set_read_policy(ReadPolicy::default().with_metadata_cache_bytes(0));
    with_cx(|cx| {
        let root = fs.root();
        let d = fs.lookup(root, "d", cx).unwrap().unwrap();
        log.borrow_mut().clear();
        fs.lookup(d, name, cx).unwrap();
    });
    let bytes = log.borrow().iter().map(|&(_, len)| len).sum();
    bytes
}

#[test]
fn a_lookup_does_not_read_the_whole_listing() {
    let all = names(50_000);
    let indexed = build(&all, |_, _| {});
    let plain = build(&all, |points, _| points.clear());
    // Past the last name, the last name, and before the first.
    for name in ["zzz", all[49_999].as_str(), "a"] {
        let (with, without) = (cost(&indexed.img, name), cost(&plain.img, name));
        assert!(with * 4 < without, "{name}: {with} against {without}");
    }
}

/// An index that lies must cost only speed.
#[test]
fn a_hostile_index_changes_no_answer() {
    type Tweak = fn(&mut Vec<Point>, &[Point]);
    let cases: &[(&str, Tweak)] = &[
        ("offsets one high", |p, _| {
            p.iter_mut().for_each(|p| p.at += 1)
        }),
        ("offsets one low", |p, _| {
            p.iter_mut().for_each(|p| p.at -= 1)
        }),
        ("offsets past the listing", |p, _| {
            p.iter_mut().for_each(|p| p.at += 10_000_000);
        }),
        ("offsets of the largest", |p, _| {
            p.iter_mut().for_each(|p| p.at = u32::MAX);
        }),
        ("another listing's blocks", |p, other| {
            for (mine, theirs) in p.iter_mut().zip(other) {
                mine.block = theirs.block;
            }
        }),
        ("blocks past the table", |p, _| {
            p.iter_mut().for_each(|p| p.block = u32::MAX);
        }),
        ("unsorted", |p, _| p.reverse()),
        ("names shifted onto other headers", |p, _| {
            for i in 0..p.len() - 1 {
                p[i].name = p[i + 1].name.clone();
            }
        }),
        ("names that sort early", |p, _| {
            for (i, p) in p.iter_mut().enumerate() {
                p.name = format!("b{i:05}").into_bytes();
            }
        }),
        ("a name with a slash", |p, _| p[0].name = b"a/b".to_vec()),
        ("the same point twice", |p, _| p.insert(1, p[0].clone())),
    ];
    let all = names(5000);
    for (what, tweak) in cases {
        let built = build(&all, tweak);
        with_dir(&built.img, |fs, cx, d| {
            eprintln!("{what}");
            lookups_match(fs, cx, d, 37);
        });
    }
}

/// An index count with nothing behind it runs into the next inode.
#[test]
fn an_index_count_past_its_entries_changes_no_answer() {
    let all = names(5000);
    let built = build(&all, |_, _| {});
    let mut img = built.img.clone();
    let count = u16::try_from(built.points.len()).unwrap();
    // The inode's index count, found by the fields around it.
    let want = count.to_le_bytes();
    let first = built.points[0].at.to_le_bytes();
    let at = img
        .windows(2 + 2 + 4 + 4)
        .position(|w| w[..2] == want && w[8..] == first)
        .unwrap();
    img[at..at + 2].copy_from_slice(&u16::MAX.to_le_bytes());
    with_dir(&img, |fs, cx, d| lookups_match(fs, cx, d, 3));
}

/// A name listed twice is refused by `lookup` as by `read_dir`, wherever the
/// two copies lie.
#[test]
fn a_repeated_name_is_refused_on_both_sides_of_an_index_point() {
    let all = names(5000);
    let point = build(&all, |_, _| {}).points[1].name.clone();
    let at = all.iter().position(|n| n.as_bytes() == point).unwrap();
    // Within a run, and as the last entry before a header and the first after.
    for copy in [7, at] {
        let mut twice = all.clone();
        twice[copy] = twice[copy - 1].clone();
        let built = build(&twice, |points, _| {
            if copy == at {
                points[1].name = twice[at].clone().into_bytes();
            }
        });
        with_dir(&built.img, |fs, cx, d| {
            for got in [
                fs.lookup(d, &twice[copy], cx).map(drop),
                fs.read_dir(d, cx).map(drop),
            ] {
                assert!(
                    matches!(got, Err(FoldError::Corrupt(m)) if m.contains("duplicate")),
                    "{copy}: {got:?}"
                );
            }
        });
    }
}

/// Without an index nothing assumes the order, so nothing is missed.
#[test]
fn an_unsorted_listing_without_an_index_is_still_searched_whole() {
    let mut all = names(100);
    all.reverse();
    let built = build(&all, |points, _| points.clear());
    with_dir(&built.img, |fs, cx, d| {
        for name in &all {
            assert!(fs.lookup(d, name, cx).unwrap().is_some(), "{name}");
        }
    });
}
