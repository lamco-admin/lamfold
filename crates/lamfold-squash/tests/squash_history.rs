//! What a call returns depends on the image and its arguments alone: Not on the
//! size of the caches and not on the calls made before it.

mod common;
#[macro_use]
#[path = "support/fixture.rs"]
mod fixture;

use lamfold::{FoldFrontend, NodeId, SliceSource};
use lamfold_squash::{ReadPolicy, SquashFs};

use common::{block_past_the_inode_table, entry, open, with_cx, Image, BS, DIR, FILE, META};

#[derive(Clone, Debug)]
enum Call {
    List(NodeId),
    Find(NodeId, String),
    Stat(NodeId),
    Owner(NodeId),
    Link(NodeId),
    Read(NodeId, u64, usize),
}

type Fs<'a> = SquashFs<SliceSource<'a>>;

fn answer(fs: &mut Fs<'_>, call: &Call) -> String {
    with_cx(|cx| match call {
        Call::List(n) => format!("{:?}", fs.read_dir(*n, cx)),
        Call::Find(n, name) => format!("{:?}", fs.lookup(*n, name, cx)),
        Call::Stat(n) => format!("{:?}", fs.metadata(*n, cx)),
        Call::Owner(n) => format!("{:?}", fs.attributes(*n)),
        Call::Link(n) => format!("{:?}", fs.read_link(*n, cx)),
        Call::Read(n, at, len) => {
            let mut buf = vec![0; *len];
            match fs.read_at(*n, *at, &mut buf, cx) {
                Ok(k) => format!("{:?}", &buf[..k]),
                Err(e) => format!("{e:?}"),
            }
        }
    })
}

fn mount(img: &[u8], cache: Option<usize>) -> lamfold::Result<Fs<'_>> {
    let mut policy = ReadPolicy::default().with_max_dir_entries(6000);
    if let Some(bytes) = cache {
        policy = policy
            .with_metadata_cache_bytes(bytes)
            .with_data_cache_bytes(bytes)
            .with_fragment_cache_bytes(bytes);
    }
    SquashFs::open_with_policy(SliceSource::new(img), policy)
}

/// Calls on the first nodes found walking the volume.
fn calls(img: &[u8]) -> Vec<Call> {
    let Ok(mut fs) = mount(img, None) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut todo = vec![fs.root()];
    let mut seen = 0;
    while let Some(dir) = todo.pop() {
        out.push(Call::List(dir));
        let Ok(list) = with_cx(|cx| fs.read_dir(dir, cx)) else {
            continue;
        };
        let step = list.len() / 12 + 1;
        for e in list.into_iter().step_by(step) {
            seen += 1;
            if seen > 60 {
                break;
            }
            out.push(Call::Find(dir, e.name));
            out.push(Call::Stat(e.node));
            out.push(Call::Owner(e.node));
            out.push(Call::Link(e.node));
            out.push(Call::Read(e.node, 0, 5000));
            out.push(Call::Read(e.node, 150_000, 300));
            if e.kind == lamfold::FileKind::Directory {
                todo.push(e.node);
            }
        }
    }
    out
}

/// A small generator, so that a failure can be run again.
fn next(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

/// Each call's answer from a volume of its own is the answer from a volume that
/// has made the others, in any order and with any cache.
fn holds(img: &[u8], what: &str, seed: u64) {
    if let Err(e) = mount(img, None) {
        let refused = format!("{e:?}");
        for cache in [Some(0), Some(usize::MAX)] {
            let again = mount(img, cache).err().map(|e| format!("{e:?}"));
            assert_eq!(again.as_deref(), Some(refused.as_str()), "{what}");
        }
        return;
    }
    let calls = calls(img);
    let alone: Vec<String> = calls
        .iter()
        .map(|c| answer(&mut mount(img, None).unwrap(), c))
        .collect();
    let mut state = seed | 1;
    for cache in [Some(0), Some(9000), None, Some(usize::MAX)] {
        let mut order: Vec<usize> = (0..calls.len()).collect();
        for i in (1..order.len()).rev() {
            order.swap(i, (next(&mut state) % (i as u64 + 1)) as usize);
        }
        let mut fs = mount(img, cache).unwrap();
        for i in order {
            let got = answer(&mut fs, &calls[i]);
            assert!(
                got == alone[i],
                "{what}, cache {cache:?}, {:?}: {:.200} != {:.200}",
                calls[i],
                got,
                alone[i]
            );
        }
    }
}

/// `img` with one thing wrong: A superblock table start moved a little, or a few
/// bytes anywhere changed.
fn mutate(img: &[u8], state: &mut u64) -> Vec<u8> {
    let mut out = img.to_vec();
    if next(state).is_multiple_of(3) {
        let field = [32, 48, 64, 72, 80][(next(state) % 5) as usize];
        let v = u64::from_le_bytes(out[field..field + 8].try_into().unwrap());
        let by = next(state) % 40;
        let v = if next(state).is_multiple_of(2) {
            v.wrapping_add(by)
        } else {
            v.wrapping_sub(by)
        };
        out[field..field + 8].copy_from_slice(&v.to_le_bytes());
    } else {
        // The tables lie at the end, so half the changes go to the last part.
        for _ in 0..=next(state) % 3 {
            let tail = out.len().min(2048);
            let at = if next(state).is_multiple_of(2) {
                out.len() - 1 - (next(state) as usize % tail)
            } else {
                96 + next(state) as usize % (out.len() - 96)
            };
            out[at] ^= 1 << (next(state) % 8);
        }
    }
    out
}

/// Two levels of directories with files, fragments, and one directory that two
/// others list.
fn hand_built() -> Vec<u8> {
    let mut b = Image::new();
    let data: Vec<u8> = (0..3 * BS).map(|i| (i % 251) as u8).collect();
    let f = b.file(&data);
    let frag = b.fragment(b"a tail in a fragment");
    let g = b.file_inode(20, 0, (frag, 0), &[]);
    let shared = b.dir(&[entry("f", f, FILE), entry("g", g, FILE)]);
    b.inode(&vec![0; META]);
    let left = b.dir(&[entry("shared", shared, DIR), entry("x", f, FILE)]);
    let right = b.dir(&[entry("shared", shared, DIR)]);
    let root = b.dir(&[entry("left", left, DIR), entry("right", right, DIR)]);
    b.finish(root)
}

fn check(images: &[(String, Vec<u8>)], mutants: u64) {
    for (k, (name, img)) in images.iter().enumerate() {
        holds(img, name, k as u64 + 1);
        let mut state = 0x9E37_79B9 ^ k as u64;
        // There's nothing to change past the superblock of a shorter file.
        let mutants = if img.len() > 96 { mutants } else { 0 };
        for m in 0..mutants {
            let bad = mutate(img, &mut state);
            holds(&bad, &format!("{name} mutant {m}"), m);
        }
    }
}

#[test]
fn hand_built_images() {
    check(&[("hand built".into(), hand_built())], 1500);
    check(&[("table ends".into(), block_past_the_inode_table())], 300);
}

#[cfg(all(feature = "gzip", feature = "zstd", feature = "lz4"))]
#[test]
fn fixture_images() {
    let images = [
        ("gzip", fixture!("features-gzip.sqfs")),
        ("zstd", fixture!("features-zstd19.sqfs")),
        ("lz4", fixture!("features-lz4.sqfs")),
    ]
    .map(|(n, i)| (n.to_owned(), i.to_vec()));
    check(&images, 60);
}

/// The same over every image in a directory, for a corpus too large to commit:
/// `LAMFOLD_SQUASH_CORPUS=dir cargo test --release --test squash_history -- --ignored`.
#[test]
#[ignore = "needs LAMFOLD_SQUASH_CORPUS"]
fn corpus_images() {
    let dir = std::env::var("LAMFOLD_SQUASH_CORPUS").expect("LAMFOLD_SQUASH_CORPUS");
    let mut paths: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    paths.retain(|p| p.is_file());
    paths.sort();
    let mut count = 0;
    for p in paths {
        let img = std::fs::read(&p).unwrap();
        if img.len() < 200 << 20 {
            check(&[(p.display().to_string(), img)], 4);
            count += 1;
        }
    }
    println!("{count} images");
}

/// Two parents listing one directory: Whichever is asked first, both answer
/// alike.
#[test]
fn a_shared_directory_does_not_depend_on_who_asked_first() {
    let img = hand_built();
    let find = |order: [&str; 2]| {
        let mut fs = open(&img).unwrap();
        with_cx(|cx| {
            let root = fs.root();
            let mut got = order.map(|parent| {
                let p = fs.lookup(root, parent, cx).unwrap().unwrap();
                (
                    parent.to_owned(),
                    format!("{:?}", fs.lookup(p, "shared", cx)),
                )
            });
            got.sort();
            got
        })
    };
    assert_eq!(find(["left", "right"]), find(["right", "left"]));
}

/// A directory listed by one that was written before it, or twice in one
/// listing, is refused however it's reached.
#[test]
fn loops_and_a_directory_listed_twice_are_refused() {
    let mut b = Image::new();
    let inner = b.dir(&[]);
    let twice = b.dir(&[entry("a", inner, DIR), entry("b", inner, DIR)]);
    // `up` lists the directory that lists it.
    let later = b.next_inode() + 100;
    let up = b.dir(&[entry("back", later, DIR)]);
    b.inode(&vec![0; (later - b.next_inode()) as usize]);
    let down = b.dir(&[entry("up", up, DIR)]);
    assert_eq!(down, later);
    let root = b.dir(&[entry("down", down, DIR), entry("twice", twice, DIR)]);
    let img = b.finish(root);
    let mut fs = open(&img).unwrap();
    with_cx(|cx| {
        let root = fs.root();
        let down = fs.lookup(root, "down", cx).unwrap().unwrap();
        let up = fs.lookup(down, "up", cx).unwrap().unwrap();
        for got in [
            format!("{:?}", fs.lookup(up, "back", cx)),
            format!("{:?}", fs.read_dir(up, cx)),
        ] {
            assert!(got.contains("directory loop"), "{got}");
        }
        let twice = fs.lookup(root, "twice", cx).unwrap().unwrap();
        let got = format!("{:?}", fs.read_dir(twice, cx));
        assert!(got.contains("listed twice"), "{got}");
    });
}
