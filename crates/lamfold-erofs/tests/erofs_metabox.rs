//! The metabox (`-m`, METABOX 0x100): a regular file, possibly compressed, whose
//! data is the metadata of every inode whose nid has bit 63 set, at byte
//! `(nid & mask) * 32`. Everything such an inode keeps in metadata (its header,
//! xattrs, chunk table, compression index, inline tail) is read from there; its
//! data blocks stay on the main device. Real images: mkfs.erofs 1.9.4 and the
//! `dev` branch (`fixtures/regenerate-metabox.sh`). Hand-built images
//! (`support/image_builder.rs`, labeled) cover what the real ones don't: an
//! inline tail and a chunk table in the box, and hostile slots.

#[macro_use]
#[path = "support/fixture.rs"]
mod fixture;
#[path = "support/image_builder.rs"]
mod image_builder;

use image_builder::{put, Builder, FLAT_PLAIN, INCOMPAT_48BIT, INCOMPAT_METABOX, S_IFDIR, S_IFREG};
use lamfold::{
    read_path, BlockCache, FoldError, FoldFrontend, NoVerifier, SliceSource, SubstrateCtx,
};
use lamfold_erofs::{Erofs, ReadPolicy};
use sha2::{Digest, Sha256};

const FRAGMENTS: &str = include_str!("fixtures/fragments.sha256");
const DEVICES: &str = include_str!("fixtures/devices.sha256");
const BOX: u64 = 1 << 63;

fn with_cx<R>(f: impl FnOnce(&mut SubstrateCtx<'_>) -> R) -> R {
    let mut cache = BlockCache::new(0);
    let nov = NoVerifier;
    let mut cx = SubstrateCtx {
        cache: &mut cache,
        verifier: &nov,
    };
    f(&mut cx)
}

fn check_every_file(img: &'static [u8], manifest: &str, blob: Option<&'static [u8]>) {
    with_cx(|cx| {
        let mut fs = Erofs::open(SliceSource::new(img), cx).unwrap();
        if let Some(blob) = blob {
            fs.attach_device(1, SliceSource::new(blob)).unwrap();
        }
        let mut failures = Vec::new();
        for line in manifest.lines() {
            let mut it = line.splitn(3, ' ');
            let (want, size, path) = (it.next().unwrap(), it.next().unwrap(), it.next().unwrap());
            match read_path(&mut fs, cx, path) {
                Ok(d) => {
                    let got: String = Sha256::digest(&d)
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect();
                    if got != want || d.len().to_string() != size {
                        failures.push(format!("{path}: wrong bytes"));
                    }
                }
                Err(e) => failures.push(format!("{path}: {e:?}")),
            }
        }
        assert!(failures.is_empty(), "{failures:#?}");
    });
}

fn incompat(img: &[u8]) -> u32 {
    u32::from_le_bytes(img[1024 + 80..1024 + 84].try_into().unwrap())
}

#[cfg(feature = "lz4")]
#[test]
fn real_metabox_with_a_compressed_box_reads_every_file() {
    let img = fixture!("metabox_94_lz4hc.erofs");
    assert_eq!(incompat(img) & 0x100, 0x100);
    check_every_file(img, FRAGMENTS, None);
}

#[cfg(feature = "lz4")]
#[test]
fn real_metabox_with_ztailpacking_reads_inline_pclusters_from_the_box() {
    check_every_file(fixture!("metabox_94_zt_lz4hc.erofs"), FRAGMENTS, None);
}

#[cfg(feature = "lzma")]
#[test]
fn real_metabox_with_an_lzma_box_and_all_fragments() {
    check_every_file(fixture!("metabox_dev_lzma_allfrag.erofs"), FRAGMENTS, None);
}

#[test]
fn real_metabox_chunk_tables_in_the_box_on_a_blob_device() {
    let img = fixture!("metabox_dev_chunk_blob.erofs");
    check_every_file(img, DEVICES, Some(fixture!("metabox_dev_chunk_blob.blob")));
}

#[cfg(feature = "zstd")]
#[test]
fn a_metabox_image_still_opens_after_it_was_refused() {
    with_cx(|cx| {
        let mut fs = Erofs::open(SliceSource::new(fixture!("refuse_metabox.erofs")), cx).unwrap();
        let root = fs.root();
        assert!(!fs.read_dir(root, cx).unwrap().is_empty());
    });
}

// Hand-built.

fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(11).wrapping_add(seed))
        .collect()
}

/// Compact inode bytes: header, then `tail`.
fn inode(mode: u16, size: u32, layout: u8, i_u: u32, tail: &[u8]) -> Vec<u8> {
    let mut v = vec![0u8; 32];
    put(&mut v, 0, &(u16::from(layout) << 1).to_le_bytes());
    put(&mut v, 4, &mode.to_le_bytes());
    put(&mut v, 6, &1u16.to_le_bytes());
    put(&mut v, 8, &size.to_le_bytes());
    put(&mut v, 16, &i_u.to_le_bytes());
    v.extend_from_slice(tail);
    v.resize(v.len().div_ceil(32) * 32, 0);
    v
}

/// A directory block of `(name, nid)`, `.` and `..` omitted (the reader skips them).
fn dir_bytes(entries: &[(&str, u64)]) -> Vec<u8> {
    let mut head = Vec::new();
    let mut names = Vec::new();
    let base = entries.len() * 12;
    for (name, nid) in entries {
        head.extend_from_slice(&nid.to_le_bytes());
        head.extend_from_slice(&((base + names.len()) as u16).to_le_bytes());
        head.extend_from_slice(&[1, 0]);
        names.extend_from_slice(name.as_bytes());
    }
    [head, names].concat()
}

struct Volume {
    img: Vec<u8>,
    inline: Vec<u8>,
    chunked: Vec<u8>,
}

/// A volume whose root directory and two files are in the box: `inline` has its
/// bytes as an inline tail, `chunked` a 4-byte chunk table in the box pointing
/// at a data block of the main device.
fn volume() -> Volume {
    let mut b = Builder::new(12, 1, INCOMPAT_48BIT | INCOMPAT_METABOX, Vec::new());
    let inline = pattern(300, 5);
    let chunked = pattern(4096, 6);
    let blk = b.data_blocks(&chunked);
    let at = |bytes: &Vec<u8>| (bytes.len() / 32) as u64 | BOX;
    let mut boxed: Vec<u8> = Vec::new();
    // Slot 0 is the root directory; its entries need the others' nids, which are
    // fixed by the sizes below, so lay the files out first at known offsets.
    let root_len = inode(
        S_IFDIR | 0o755,
        0,
        2,
        0,
        &dir_bytes(&[("chunked", BOX | 30), ("inline", BOX | 10)]),
    )
    .len();
    assert!(root_len <= 10 * 32, "root fits before slot 10");
    boxed.resize(10 * 32, 0);
    let inline_nid = at(&boxed);
    boxed.extend(inode(S_IFREG | 0o644, 300, 2, 0, &inline));
    boxed.resize(30 * 32, 0);
    let chunk_nid = at(&boxed);
    boxed.extend(inode(S_IFREG | 0o644, 4096, 4, 0, &blk.to_le_bytes()));
    assert_eq!((inline_nid, chunk_nid), (BOX | 10, BOX | 30));
    let dir = dir_bytes(&[("chunked", chunk_nid), ("inline", inline_nid)]);
    let root = inode(S_IFDIR | 0o755, dir.len() as u32, 2, 0, &dir);
    boxed[..root.len()].copy_from_slice(&root);
    let box_blk = b.data_blocks(&boxed);
    let metabox = b.inode(
        false,
        S_IFREG | 0o644,
        boxed.len() as u64,
        FLAT_PLAIN,
        box_blk,
        &[],
    );
    b.patch_sb(13, &[1]);
    b.patch_sb(128, &metabox.to_le_bytes());
    b.patch_sb(112, &BOX.to_le_bytes());
    b.root_nid = 0;
    Volume {
        img: b.finish(),
        inline,
        chunked,
    }
}

#[test]
fn hand_built_inline_tails_and_chunk_tables_in_the_box() {
    let v = volume();
    with_cx(|cx| {
        let mut fs = Erofs::open(SliceSource::new(&v.img), cx).unwrap();
        assert_eq!(read_path(&mut fs, cx, "/inline").unwrap(), v.inline);
        assert_eq!(read_path(&mut fs, cx, "/chunked").unwrap(), v.chunked);
    });
}

#[test]
fn hand_built_a_nid_in_the_box_on_a_plain_volume_is_corrupt() {
    let mut b = Builder::new(12, 1, 0, Vec::new());
    let root = b.directory(None, &[]);
    b.root_nid = root;
    b.patch_sb(14, &0u16.to_le_bytes());
    let img = b.finish();
    with_cx(|cx| {
        let mut fs = Erofs::open(SliceSource::new(&img), cx).unwrap();
        let r = fs.read_dir(BOX | 3, cx);
        assert!(
            matches!(r, Err(FoldError::Corrupt(m)) if m.contains("metabox")),
            "{r:?}"
        );
    });
}

fn hostile(patch: impl FnOnce(&mut Builder)) -> Result<(), FoldError> {
    let mut b = Builder::new(12, 1, INCOMPAT_48BIT | INCOMPAT_METABOX, Vec::new());
    let root = b.directory(None, &[]);
    b.root_nid = root;
    b.patch_sb(13, &[1]);
    b.patch_sb(128, &root.to_le_bytes());
    patch(&mut b);
    let img = b.finish();
    with_cx(|cx| Erofs::open(SliceSource::new(&img), cx).map(|_| ()))
}

#[test]
fn hand_built_hostile_metabox_superblocks_are_corrupt() {
    // No extension slot for the metabox nid.
    let r = hostile(|b| b.patch_sb(13, &[0]));
    assert!(
        matches!(r, Err(FoldError::Corrupt(m)) if m.contains("slot")),
        "{r:?}"
    );
    // A metabox nid that is itself in the metabox.
    let r = hostile(|b| b.patch_sb(128, &(BOX | 1).to_le_bytes()));
    assert!(
        matches!(r, Err(FoldError::Corrupt(m)) if m.contains("inside")),
        "{r:?}"
    );
    // A metabox that is a directory.
    let r = hostile(|_| {});
    assert!(
        matches!(r, Err(FoldError::Corrupt(m)) if m.contains("not a file")),
        "{r:?}"
    );
    // A packed inode in the metabox.
    let r = hostile(|b| b.patch_sb(96, &(BOX | 5).to_le_bytes()));
    assert!(r.is_err());
}

#[test]
fn hand_built_an_inode_past_the_end_of_the_box_is_corrupt() {
    let v = volume();
    with_cx(|cx| {
        let mut fs = Erofs::open(SliceSource::new(&v.img), cx).unwrap();
        let r = fs.metadata(BOX | 500, cx);
        assert!(
            matches!(r, Err(FoldError::Corrupt(m)) if m.contains("metabox")),
            "{r:?}"
        );
        let r = fs.metadata(u64::MAX, cx);
        assert!(r.is_err());
    });
}

#[test]
fn hand_built_policy_is_unaffected_by_the_box() {
    let v = volume();
    let fs = Erofs::open_with_policy(SliceSource::new(&v.img), ReadPolicy::default());
    assert!(fs.is_ok());
}

/// A root and a file `f` in the box. The file's xattrs are either inline
/// `trusted.overlay.metacopy`, or one id naming that entry at the start of the
/// shared area, which is on the main device (`COMPAT_SHARED_EA_IN_METABOX` is
/// clear, so the inline entries and the shared area are in different places).
fn xattr_volume(shared: bool) -> Vec<u8> {
    let mut b = Builder::new(12, 1, INCOMPAT_48BIT | INCOMPAT_METABOX, Vec::new());
    // trusted (index 4) "overlay.metacopy", no value.
    let mut entry = vec![16u8, 4, 0, 0];
    entry.extend_from_slice(b"overlay.metacopy");
    let mut area = vec![0u8; 12];
    let icount = if shared {
        area[4] = 1;
        area.extend_from_slice(&0u32.to_le_bytes());
        let blk = b.data_blocks(&entry);
        b.patch_sb(44, &blk.to_le_bytes());
        2u16
    } else {
        area.extend_from_slice(&entry);
        1 + (entry.len() / 4) as u16
    };
    let mut f = inode(S_IFREG | 0o644, 3, 2, 0, &[area, b"abc".to_vec()].concat());
    put(&mut f, 2, &icount.to_le_bytes());
    let mut boxed = vec![0u8; 10 * 32];
    boxed.extend_from_slice(&f);
    let dir = dir_bytes(&[("f", BOX | 10)]);
    let root = inode(S_IFDIR | 0o755, dir.len() as u32, 2, 0, &dir);
    boxed[..root.len()].copy_from_slice(&root);
    let box_blk = b.data_blocks(&boxed);
    let metabox = b.inode(
        false,
        S_IFREG | 0o644,
        boxed.len() as u64,
        FLAT_PLAIN,
        box_blk,
        &[],
    );
    b.patch_sb(13, &[1]);
    b.patch_sb(128, &metabox.to_le_bytes());
    b.patch_sb(112, &BOX.to_le_bytes());
    b.root_nid = 0;
    b.finish()
}

#[test]
fn hand_built_xattrs_in_the_box_find_the_metacopy_marker() {
    for shared in [false, true] {
        let img = xattr_volume(shared);
        with_cx(|cx| {
            let mut fs = Erofs::open(SliceSource::new(&img), cx).unwrap();
            let root = fs.root();
            let f = fs.lookup(root, "f", cx).unwrap().unwrap();
            assert!(fs.external_data(f).unwrap().is_some(), "shared={shared}");
            let mut buf = [0u8; 3];
            let r = fs.read_at(f, 0, &mut buf, cx);
            assert!(
                matches!(r, Err(FoldError::Unsupported(m)) if m.contains("object store")),
                "{r:?}"
            );
        });
    }
}
