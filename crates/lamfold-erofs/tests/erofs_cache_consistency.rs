//! What a read returns, bytes or error, depends on the image and the request.
//! It mustn't depend on the cache size or on what was read before.

#[path = "support/fixture.rs"]
#[macro_use]
mod fixture;

use std::collections::{HashSet, VecDeque};

use lamfold::{FileKind, FoldFrontend, NoVerifier, NodeId, SliceSource, SubstrateCtx};
use lamfold_erofs::{Erofs, ReadPolicy};

type Outcome = Result<Vec<u8>, String>;
type Fs<'a> = Erofs<SliceSource<'a>>;

fn with_cx<R>(f: impl FnOnce(&mut SubstrateCtx<'_>) -> R) -> R {
    let verifier = NoVerifier;
    let mut cx = SubstrateCtx {
        verifier: &verifier,
    };
    f(&mut cx)
}

fn mount<'a>(img: &'a [u8], blob: Option<&'a [u8]>, policy: ReadPolicy) -> Option<Fs<'a>> {
    let mut fs = Erofs::open_with_policy(SliceSource::new(img), policy).ok()?;
    if let Some(blob) = blob {
        let _ = fs.attach_device(1, SliceSource::new(blob));
    }
    Some(fs)
}

fn read(fs: &mut Fs<'_>, node: NodeId, off: u64, len: usize, cx: &mut SubstrateCtx<'_>) -> Outcome {
    let mut buf = vec![0u8; len];
    match fs.read_at(node, off, &mut buf, cx) {
        Ok(n) => {
            buf.truncate(n);
            Ok(buf)
        }
        Err(e) => Err(format!("{e:?}")),
    }
}

/// An image a fuzzer made: The index of node 808 is broken for some of the
/// lclusters inside the range its first pcluster claims.
#[test]
#[cfg(feature = "lzma")]
fn a_cached_pcluster_does_not_answer_for_a_broken_part_of_the_index() {
    let img = fixture!("stale_extent.erofs");
    with_cx(|cx| {
        let fresh = |cx: &mut SubstrateCtx<'_>| {
            let mut fs = mount(img, None, ReadPolicy::default()).unwrap();
            read(&mut fs, 808, 10408, 23307, cx)
        };
        let want = fresh(cx);
        assert!(
            want.as_ref().is_err_and(|e| e.contains("Corrupt")),
            "{want:?}"
        );
        for cache in [0, 8192, 64 << 20] {
            let mut fs = mount(img, None, ReadPolicy::default().with_cache_bytes(cache)).unwrap();
            assert_eq!(read(&mut fs, 808, 0, 4096, cx).unwrap().len(), 4096);
            assert_eq!(read(&mut fs, 808, 10408, 23307, cx), want, "cache {cache}");
        }
    });
}

#[test]
#[cfg(feature = "lz4")]
fn the_decode_budget_counts_cached_pclusters() {
    let img = fixture!("comp.erofs");
    let len = fixture!("comp.payload").len();
    with_cx(|cx| {
        let policy = ReadPolicy::default().with_max_decoded_bytes_per_call(20 * 1024);
        let mut fs = mount(img, None, policy).unwrap();
        let root = fs.root();
        let node = fs.lookup(root, "comp.bin", cx).unwrap().unwrap();
        let cold = read(&mut fs, node, 0, len, cx);
        assert!(cold.as_ref().is_err_and(|e| e.contains("FileTooLarge")));
        for off in (0..len).step_by(4096) {
            read(&mut fs, node, off as u64, 4096, cx).unwrap();
        }
        assert_eq!(read(&mut fs, node, 0, len, cx), cold);
    });
}

/// `img` with `count` empty files appended as inodes no directory names, and
/// their node ids.
#[cfg(any(feature = "lz4", feature = "lzma"))]
fn with_spare_inodes(img: &[u8], count: usize) -> (Vec<u8>, Vec<NodeId>) {
    let block = 1u64 << img[1024 + 12];
    let meta = u64::from(u32::from_le_bytes(img[1064..1068].try_into().unwrap())) * block;
    let mut out = img.to_vec();
    out.resize(out.len().next_multiple_of(4096), 0);
    let first = out.len() as u64;
    let mut inode = [0u8; 32];
    inode[4..6].copy_from_slice(&0o100_644u16.to_le_bytes());
    for _ in 0..count {
        out.extend_from_slice(&inode);
    }
    let nids = (0..count as u64).map(|i| (first - meta) / 32 + i).collect();
    (out, nids)
}

fn regular_files(fs: &mut Fs<'_>, max: usize, cx: &mut SubstrateCtx<'_>) -> Vec<(NodeId, u64)> {
    let mut files = Vec::new();
    let mut queue = VecDeque::from([fs.root()]);
    let mut seen = HashSet::new();
    while let Some(node) = queue.pop_front() {
        if seen.len() >= 256 || files.len() >= max || !seen.insert(node) {
            continue;
        }
        if let Ok(entries) = fs.read_dir(node, cx) {
            queue.extend(entries.into_iter().take(64).map(|e| e.node));
        }
        if let Ok(md) = fs.metadata(node, cx) {
            if md.kind == FileKind::Regular && md.size > 0 {
                files.push((node, md.size));
            }
        }
    }
    files
}

/// Read files of `img` after the volume has seen enough inodes to fill its
/// inode cache, at every fill level around the limit.
#[cfg(any(feature = "lz4", feature = "lzma"))]
fn reads_survive_a_full_inode_cache(img: &[u8]) {
    const LIMIT: usize = 16 << 10;
    with_cx(|cx| {
        let (big, spare) = with_spare_inodes(img, LIMIT + 2);
        let mut fs = mount(img, None, ReadPolicy::default()).unwrap();
        let files = regular_files(&mut fs, 4, cx);
        assert!(!files.is_empty());
        for (node, _) in files {
            let want = read(&mut fs, node, 0, 8192, cx);
            assert!(want.is_ok(), "{want:?}");
            for fill in LIMIT - 4..=LIMIT + 1 {
                let mut fs = mount(&big, None, ReadPolicy::default()).unwrap();
                for &nid in &spare[..fill] {
                    fs.metadata(nid, cx).unwrap();
                }
                assert_eq!(read(&mut fs, node, 0, 8192, cx), want, "fill {fill}");
            }
        }
    });
}

#[test]
#[cfg(feature = "lzma")]
fn a_fragment_read_survives_a_full_inode_cache() {
    reads_survive_a_full_inode_cache(fixture!("frag_all_lzma.erofs"));
}

#[test]
#[cfg(feature = "lz4")]
fn a_metabox_read_survives_a_full_inode_cache() {
    reads_survive_a_full_inode_cache(fixture!("metabox_94_lz4hc.erofs"));
}

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n.max(1)
    }
}

/// The same reads on one long-lived mount per cache size, each compared with a
/// mount that has read nothing.
fn assert_history_free(name: &str, img: &[u8], blob: Option<&[u8]>, seed: u64) {
    with_cx(|cx| {
        let Some(mut fs) = mount(img, blob, ReadPolicy::default()) else {
            return;
        };
        let files = regular_files(&mut fs, 12, cx);
        if files.is_empty() {
            return;
        }
        let mut rng = Rng(seed | 1);
        let mut ops = Vec::new();
        for &(node, size) in &files {
            // A read from the start first, so later reads find its pclusters.
            ops.push((node, 0, 4096));
            for _ in 0..6 {
                let span = if rng.below(2) == 0 { 1 << 16 } else { 1 << 20 };
                let off = rng.below(size.min(span));
                ops.push((node, off, rng.below(20_000) as usize + 1));
            }
            ops.push((node, size.saturating_sub(100), 4096));
        }
        for _ in 0..ops.len() / 2 {
            let again = ops[rng.below(ops.len() as u64) as usize];
            ops.push(again);
        }
        let fresh: Vec<Outcome> = ops
            .iter()
            .map(|&(node, off, len)| {
                let policy = ReadPolicy::default().with_cache_bytes(0);
                let mut fs = mount(img, blob, policy).unwrap();
                read(&mut fs, node, off, len, cx)
            })
            .collect();
        for cache in [0, 4096, ReadPolicy::default().cache_bytes, 256 << 20] {
            let mut fs = mount(img, blob, ReadPolicy::default().with_cache_bytes(cache)).unwrap();
            for (&(node, off, len), want) in ops.iter().zip(&fresh) {
                let got = read(&mut fs, node, off, len, cx);
                assert!(
                    got == *want,
                    "{name} seed {seed} cache {cache} node {node} off {off} len {len}: \
                     {:?} against {:?} on a fresh mount",
                    got.map(|v| v.len()),
                    want.as_ref().map(Vec::len),
                );
            }
        }
    });
}

#[test]
fn corpus_images_and_mutants_read_the_same_at_every_cache_size() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter_map(|n| {
            n.strip_suffix(".erofs.zst")
                .or_else(|| n.strip_suffix(".img.zst"))
                .map(|_| n.clone())
        })
        .collect();
    names.sort();
    assert!(names.len() > 50, "fixtures missing");
    for (index, name) in names.iter().enumerate() {
        let img = fixture::unzst(&std::fs::read(dir.join(name)).unwrap());
        let blob = std::fs::read(dir.join(name.replace(".erofs.zst", ".blob.zst")))
            .ok()
            .filter(|_| name.ends_with(".erofs.zst"))
            .map(|b| fixture::unzst(&b));
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15 ^ index as u64);
        assert_history_free(name, &img, blob.as_deref(), 1);
        for mutant in 0..6 {
            let mut bad = img.clone();
            // Past the superblock, so the volume usually still opens.
            for _ in 0..=rng.below(12) {
                let at = 1152 + rng.below((bad.len() as u64).saturating_sub(1152)) as usize;
                if let Some(byte) = bad.get_mut(at) {
                    *byte ^= 1 << rng.below(8);
                }
            }
            assert_history_free(name, &bad, blob.as_deref(), 2 + mutant);
        }
    }
}
