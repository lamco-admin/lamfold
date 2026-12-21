//! Extra devices. Real images: `mkfs.erofs --blobdev` from 1.8.6, 1.9.4 and the
//! `dev` branch (`fixtures/regenerate-devices.sh`), a main device holding the
//! metadata and a blob holding every chunk. Hand-built images (see
//! `support/image_builder.rs`): layouts no released mkfs writes, namely two extra
//! devices, a device id that needs masking, and data addressed in the unified
//! address space; each is labeled below and, where `LAMFOLD_DUMP_IMAGES` is set,
//! dumped so `fsck.erofs --device=... --extract` can read it as a second oracle.

#[macro_use]
#[path = "support/fixture.rs"]
mod fixture;
#[path = "support/image_builder.rs"]
mod image_builder;

use image_builder::{dump, Builder, DeviceSlot, INCOMPAT_CHUNKED, INCOMPAT_DEVICE_TABLE};
use lamfold::{
    read_path, BlockCache, FoldError, FoldFrontend, NoVerifier, SliceSource, SubstrateCtx,
};
use lamfold_erofs::{Erofs, ReadPolicy};
use sha2::{Digest, Sha256};

const MANIFEST: &str = include_str!("fixtures/devices.sha256");

fn sha(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn with_cx<R>(f: impl FnOnce(&mut SubstrateCtx<'_>) -> R) -> R {
    let mut cache = BlockCache::new(0);
    let nov = NoVerifier;
    let mut cx = SubstrateCtx {
        cache: &mut cache,
        verifier: &nov,
    };
    f(&mut cx)
}

/// Every manifest file reads to exactly its bytes, or fails with `Unsupported`
/// naming the missing device: never other bytes. Returns how many failed.
fn check_manifest(fs: &mut Erofs<SliceSource<'static>>, cx: &mut SubstrateCtx<'_>) -> usize {
    let mut unsupplied = 0;
    for line in MANIFEST.lines() {
        let mut it = line.splitn(3, ' ');
        let (want, size, path) = (it.next().unwrap(), it.next().unwrap(), it.next().unwrap());
        match read_path(fs, cx, path) {
            Ok(data) => {
                assert_eq!(data.len().to_string(), size, "{path}");
                assert_eq!(sha(&data), want, "{path}: wrong bytes");
            }
            Err(FoldError::Unsupported(why)) => {
                assert!(why.contains("extra device"), "{path}: {why}");
                unsupplied += 1;
            }
            Err(e) => panic!("{path}: {e:?}"),
        }
    }
    unsupplied
}

fn open(img: &'static [u8], cx: &mut SubstrateCtx<'_>) -> Erofs<SliceSource<'static>> {
    Erofs::open(SliceSource::new(img), cx).unwrap()
}

fn each_blob_image() -> [(&'static [u8], &'static [u8], &'static str); 3] {
    [
        (
            fixture!("devices_86_c4k.erofs"),
            fixture!("devices_86_c4k.blob"),
            "mkfs.erofs 1.8.6, 4 KiB chunks",
        ),
        (
            fixture!("devices_94_c8k.erofs"),
            fixture!("devices_94_c8k.blob"),
            "mkfs.erofs 1.9.4, 8 KiB chunks",
        ),
        (
            fixture!("devices_dev_b1024_c4k.erofs"),
            fixture!("devices_dev_b1024_c4k.blob"),
            "mkfs.erofs dev 0538bc0, 1 KiB blocks",
        ),
    ]
}

#[test]
fn a_blobdev_image_lists_its_device_and_reads_with_it_attached() {
    for (img, blob, what) in each_blob_image() {
        with_cx(|cx| {
            let mut fs = open(img, cx);
            assert_eq!(fs.extra_device_count(), 1, "{what}");
            let info: Vec<_> = fs.extra_devices().collect();
            assert_eq!(info[0].device_id, 1, "{what}");
            assert!(!info[0].attached, "{what}");
            assert!(info[0].blocks > 0, "{what}");
            fs.attach_device(1, SliceSource::new(blob)).unwrap();
            assert!(fs.extra_devices().next().unwrap().attached);
            assert_eq!(check_manifest(&mut fs, cx), 0, "{what}");
        });
    }
}

#[test]
fn without_the_device_a_file_fails_with_a_typed_error_not_zeros() {
    for (img, _blob, what) in each_blob_image() {
        with_cx(|cx| {
            let mut fs = open(img, cx);
            // The tree's file data is all on the blob, so every file with data
            // that isn't a hole fails; none may read as zeros or as other bytes.
            let failed = check_manifest(&mut fs, cx);
            assert!(failed >= 10, "{what}: only {failed} files failed");
            // A directory listing and the empty file need no device (the symlink
            // here is a chunk-based file too, its target on the blob).
            assert_eq!(read_path(&mut fs, cx, "/empty").unwrap().len(), 0, "{what}");
            let root = fs.root();
            assert!(fs.read_dir(root, cx).unwrap().len() == 15, "{what}");
        });
    }
}

#[test]
fn attach_checks_the_device_id_and_the_size() {
    let (img, blob, _) = each_blob_image()[1];
    with_cx(|cx| {
        let mut fs = open(img, cx);
        assert!(matches!(
            fs.attach_device(0, SliceSource::new(blob)),
            Err(FoldError::NotFound)
        ));
        assert!(matches!(
            fs.attach_device(2, SliceSource::new(blob)),
            Err(FoldError::NotFound)
        ));
        let short = &blob[..blob.len() - 4096];
        assert!(matches!(
            fs.attach_device(1, SliceSource::new(short)),
            Err(FoldError::Corrupt(_))
        ));
        assert!(!fs.extra_devices().next().unwrap().attached);
    });
}

#[test]
fn the_read_policy_caps_the_device_table() {
    let (img, _, _) = each_blob_image()[0];
    let tight = ReadPolicy::default().with_max_extra_devices(0);
    let r = Erofs::open_with_policy(SliceSource::new(img), tight);
    assert!(matches!(r, Err(FoldError::Unsupported(m)) if m.contains("extra devices")));
    let ok = ReadPolicy::default().with_max_extra_devices(1);
    assert!(Erofs::open_with_policy(SliceSource::new(img), ok).is_ok());
}

// Hand-built images below.

const TAG1: &[u8] = b"blob-one";
const TAG2: &[u8] = b"blob-two";

fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed))
        .collect()
}

/// A volume of 4 KiB blocks with two extra devices of 4 and 3 blocks. Device 1
/// starts at block 100 and device 2 at block 104 of the unified address space.
/// Returns the image, the two device sources and the nids of the files:
/// `a` (chunks on device 1, 8-byte indexes), `b` (device 2), `c` (device id 5,
/// which the mask of 3 turns into 1), `d` (4-byte block map into device 2's
/// unified range), `e` (device id 0 in an index, unified range of device 1).
fn two_device_volume() -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let slots = vec![
        DeviceSlot {
            tag: TAG1.to_vec(),
            blocks: 4,
            uniaddr: 100,
        },
        DeviceSlot {
            tag: TAG2.to_vec(),
            blocks: 3,
            uniaddr: 104,
        },
    ];
    let mut b = Builder::new(12, 1, INCOMPAT_DEVICE_TABLE | INCOMPAT_CHUNKED, slots);
    let dev1 = pattern(4 * 4096, 1);
    let dev2 = pattern(3 * 4096, 2);
    let a = b.chunked_file(8192, 0, true, &[(1, 0), (1, 1)]);
    let bf = b.chunked_file(4096 + 100, 0, true, &[(2, 1), (2, 2)]);
    let c = b.chunked_file(4096, 0, true, &[(5, 3)]);
    let d = b.chunked_file(4096, 0, false, &[(0, 104 + 2)]);
    let e = b.chunked_file(4096, 0, true, &[(0, 102)]);
    let root = b.directory(
        None,
        &[
            ("a", a, 1),
            ("b", bf, 1),
            ("c", c, 1),
            ("d", d, 1),
            ("e", e, 1),
        ],
    );
    b.root_nid = root;
    let img = b.finish();
    dump("devices_two.erofs", &img);
    dump("devices_two.dev1", &dev1);
    dump("devices_two.dev2", &dev2);
    (img, dev1, dev2)
}

#[test]
fn hand_built_two_devices_with_masking_and_the_unified_address_space() {
    // HAND-BUILT (no mkfs writes two extra devices or a masked id).
    let (img, dev1, dev2) = two_device_volume();
    with_cx(|cx| {
        let mut fs = Erofs::open(SliceSource::new(&img), cx).unwrap();
        assert_eq!(fs.extra_device_count(), 2);
        let info: Vec<_> = fs.extra_devices().collect();
        assert_eq!(info[0].tag(), TAG1);
        assert_eq!(info[1].tag(), TAG2);
        assert_eq!((info[1].blocks, info[1].unified_start_block), (3, 104));
        fs.attach_device(1, SliceSource::new(&dev1)).unwrap();
        fs.attach_device(2, SliceSource::new(&dev2)).unwrap();

        let a = read_path(&mut fs, cx, "/a").unwrap();
        assert_eq!(a, dev1[..8192]);
        let b = read_path(&mut fs, cx, "/b").unwrap();
        assert_eq!(
            b,
            [&dev2[4096..8192], &dev2[8192..8192 + 100]].concat()[..4196]
        );
        // Device id 5 with a mask of 3 is device 1, block 3.
        let c = read_path(&mut fs, cx, "/c").unwrap();
        assert_eq!(c, dev1[3 * 4096..]);
        // Block 106 of the unified space is device 2's block 2.
        let d = read_path(&mut fs, cx, "/d").unwrap();
        assert_eq!(d, dev2[2 * 4096..3 * 4096]);
        // Block 102 is device 1's block 2, with device id 0 in the index.
        let e = read_path(&mut fs, cx, "/e").unwrap();
        assert_eq!(e, dev1[2 * 4096..3 * 4096]);
    });
}

#[test]
fn hand_built_a_missing_device_fails_only_the_files_on_it() {
    let (img, dev1, _dev2) = two_device_volume();
    with_cx(|cx| {
        let mut fs = Erofs::open(SliceSource::new(&img), cx).unwrap();
        fs.attach_device(1, SliceSource::new(&dev1)).unwrap();
        assert!(read_path(&mut fs, cx, "/a").is_ok());
        for name in ["/b", "/d"] {
            let r = read_path(&mut fs, cx, name);
            assert!(
                matches!(&r, Err(FoldError::Unsupported(m)) if m.contains("extra device")),
                "{name}: {r:?}"
            );
        }
    });
}

#[test]
fn hand_built_a_device_id_past_the_table_is_corrupt() {
    // Three devices make the mask 3; id 3 is listed, but with only two slots
    // the mask is 3 as well and id 3 names a device that isn't there.
    let slots = vec![
        DeviceSlot {
            tag: TAG1.to_vec(),
            blocks: 4,
            uniaddr: 100,
        },
        DeviceSlot {
            tag: TAG2.to_vec(),
            blocks: 3,
            uniaddr: 104,
        },
    ];
    let mut b = Builder::new(12, 1, INCOMPAT_DEVICE_TABLE | INCOMPAT_CHUNKED, slots);
    let f = b.chunked_file(4096, 0, true, &[(3, 0)]);
    let root = b.directory(None, &[("f", f, 1)]);
    b.root_nid = root;
    let img = b.finish();
    with_cx(|cx| {
        let mut fs = Erofs::open(SliceSource::new(&img), cx).unwrap();
        let dev = vec![0u8; 4 * 4096];
        fs.attach_device(1, SliceSource::new(&dev)).unwrap();
        let r = read_path(&mut fs, cx, "/f");
        assert!(
            matches!(r, Err(FoldError::Corrupt(m)) if m.contains("doesn't list")),
            "{r:?}"
        );
    });
}

#[test]
fn hand_built_a_chunk_past_the_end_of_its_device_is_corrupt() {
    let slots = vec![DeviceSlot {
        tag: TAG1.to_vec(),
        blocks: 2,
        uniaddr: 0,
    }];
    let mut b = Builder::new(12, 1, INCOMPAT_DEVICE_TABLE | INCOMPAT_CHUNKED, slots);
    // Chunk 1 starts in the device's last block and the file wants a whole one more.
    let f = b.chunked_file(8192, 0, true, &[(1, 1), (1, 2)]);
    let root = b.directory(None, &[("f", f, 1)]);
    b.root_nid = root;
    let img = b.finish();
    with_cx(|cx| {
        let mut fs = Erofs::open(SliceSource::new(&img), cx).unwrap();
        // The source is longer than the table says; the table still bounds reads.
        let dev = pattern(8 * 4096, 9);
        fs.attach_device(1, SliceSource::new(&dev)).unwrap();
        let r = read_path(&mut fs, cx, "/f");
        assert!(
            matches!(r, Err(FoldError::Corrupt(m)) if m.contains("past the end")),
            "{r:?}"
        );
    });
}

#[test]
fn hand_built_hostile_device_tables_are_refused_at_open() {
    // A table that starts past the image.
    let slots = vec![DeviceSlot {
        tag: TAG1.to_vec(),
        blocks: 1,
        uniaddr: 0,
    }];
    let mut b = Builder::new(12, 1, INCOMPAT_DEVICE_TABLE, slots);
    let root = b.directory(None, &[]);
    b.root_nid = root;
    b.patch_sb(88, &0x7fffu16.to_le_bytes());
    let img = b.finish();
    let r = Erofs::open_with_policy(SliceSource::new(&img), ReadPolicy::default());
    assert!(matches!(r, Err(FoldError::Corrupt(m)) if m.contains("device table")));

    // 65535 devices claimed, a policy cap of 256 by default.
    let slots = vec![DeviceSlot {
        tag: TAG1.to_vec(),
        blocks: 1,
        uniaddr: 0,
    }];
    let mut b = Builder::new(12, 1, INCOMPAT_DEVICE_TABLE, slots);
    let root = b.directory(None, &[]);
    b.root_nid = root;
    b.patch_sb(86, &u16::MAX.to_le_bytes());
    let img = b.finish();
    let r = Erofs::open_with_policy(SliceSource::new(&img), ReadPolicy::default());
    assert!(matches!(r, Err(FoldError::Unsupported(m)) if m.contains("policy")));
}

#[test]
fn hand_built_a_count_without_the_table_bit_is_ignored() {
    // erofs-utils reads extra_devices only when DEVICE_TABLE (0x8, shared with
    // COMPR_HEAD2) is set; a plain image with garbage there still opens.
    let mut b = Builder::new(12, 1, 0, Vec::new());
    let blk = b.data_blocks(&pattern(4096, 3));
    let f = b.chunked_file(4096, 0, false, &[(0, u64::from(blk))]);
    let root = b.directory(None, &[("f", f, 1)]);
    b.root_nid = root;
    b.patch_sb(86, &7u16.to_le_bytes());
    let img = b.finish();
    with_cx(|cx| {
        let mut fs = Erofs::open(SliceSource::new(&img), cx).unwrap();
        assert_eq!(fs.extra_device_count(), 0);
        assert_eq!(read_path(&mut fs, cx, "/f").unwrap().len(), 4096);
    });
}
