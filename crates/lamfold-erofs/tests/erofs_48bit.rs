//! The 48-bit layout (`-E 48bit`): block addresses with a high half in inodes,
//! chunk indexes and the device table, an 8-byte root nid, dot-omitted
//! directories, and the encoded-extents index that compressed files get with it.
//!
//! Real images come from mkfs.erofs 1.9.4 and the `dev` branch
//! (`fixtures/regenerate-48bit.sh`); 52 more are in the corpus matrix of the
//! phase C notes. Hand-built images (`support/image_builder.rs`) cover what no
//! mkfs writes here: block addresses above 4 GiB blocks, the 8- and 32-byte
//! extent records, holes, and hostile indexes. They are HAND-BUILT: They show the
//! reader follows `erofs_fs.h` and erofs-utils' `lib/zmap.c`, not that a
//! producer writes them.

#[macro_use]
#[path = "support/fixture.rs"]
mod fixture;
#[path = "support/counting_source.rs"]
mod counting_source;
#[path = "support/image_builder.rs"]
mod image_builder;

#[cfg(feature = "lz4")]
use image_builder::lz4_literals;
use image_builder::{
    dump, put, Builder, SparseSource, FLAT_PLAIN, INCOMPAT_48BIT, INCOMPAT_CHUNKED, S_IFREG,
};
use lamfold::{read_path, FoldError, FoldFrontend, NoVerifier, SliceSource, SubstrateCtx};
use lamfold_erofs::Erofs;
use sha2::{Digest, Sha256};

#[cfg(any(feature = "lz4", feature = "lzma", feature = "zstd"))]
const FRAGMENTS: &str = include_str!("fixtures/fragments.sha256");
const DEVICES: &str = include_str!("fixtures/devices.sha256");

fn with_cx<R>(f: impl FnOnce(&mut SubstrateCtx<'_>) -> R) -> R {
    let nov = NoVerifier;
    let mut cx = SubstrateCtx { verifier: &nov };
    f(&mut cx)
}

fn sha(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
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
                Ok(d) if sha(&d) == want && d.len().to_string() == size => {}
                Ok(_) => failures.push(format!("{path}: wrong bytes")),
                Err(e) => failures.push(format!("{path}: {e:?}")),
            }
        }
        assert!(failures.is_empty(), "{failures:#?}");
    });
}

#[cfg(any(feature = "lz4", feature = "zstd"))]
fn incompat(img: &[u8]) -> u32 {
    u32::from_le_bytes(img[1024 + 80..1024 + 84].try_into().unwrap())
}

#[cfg(feature = "lz4")]
#[test]
fn real_48bit_lz4hc_with_encoded_extents() {
    let img = fixture!("bits48_94_lz4hc.erofs");
    assert_eq!(incompat(img) & 0x80, 0x80);
    check_every_file(img, FRAGMENTS, None);
}

#[cfg(feature = "lzma")]
#[test]
fn real_48bit_lzma_big_pclusters() {
    check_every_file(fixture!("bits48_dev_lzma_C1M.erofs"), FRAGMENTS, None);
}

#[cfg(feature = "zstd")]
#[test]
fn real_48bit_fragments_end_an_extent_table() {
    let img = fixture!("bits48_dev_frag_zstd.erofs");
    assert_ne!(incompat(img) & 0x20, 0);
    check_every_file(img, FRAGMENTS, None);
}

#[cfg(feature = "lz4")]
#[test]
fn real_48bit_with_1k_blocks() {
    check_every_file(fixture!("bits48_dev_b1024_lz4.erofs"), FRAGMENTS, None);
}

#[test]
fn real_48bit_dot_omitted_directories_and_48bit_chunks_on_a_blob() {
    let img = fixture!("bits48_dev_dot_blob.erofs");
    check_every_file(img, DEVICES, Some(fixture!("bits48_dev_dot_blob.blob")));
}

// Hand-built: block addresses above 2^32.

const FAR: u64 = 0x2_0000_0010;

fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(7).wrapping_add(seed))
        .collect()
}

fn far_volume() -> (SparseSource, Vec<(&'static str, Vec<u8>)>) {
    let mut b = Builder::new(12, 1, INCOMPAT_48BIT | INCOMPAT_CHUNKED, Vec::new());
    let mut want = Vec::new();
    let mut pieces = Vec::new();

    let d1 = pattern(5000, 1);
    let f1 = b.inode(true, S_IFREG | 0o644, 5000, FLAT_PLAIN, FAR as u32, &[]);
    b.patch_inode(f1, 6, &((FAR >> 32) as u16).to_le_bytes());
    pieces.push((FAR * 4096, d1.clone()));
    want.push(("f1", d1));

    // A compact inode keeps a high half only when it isn't a directory and has NLINK_1.
    let d2 = pattern(300, 2);
    let f2 = b.inode(false, S_IFREG | 0o644, 300, FLAT_PLAIN, 0x20, &[]);
    b.patch_inode(f2, 0, &((FLAT_PLAIN as u16) << 1 | 0x10).to_le_bytes());
    b.patch_inode(f2, 6, &1u16.to_le_bytes());
    pieces.push(((1u64 << 32 | 0x20) * 4096, d2.clone()));
    want.push(("f2", d2));

    // Without NLINK_1 the same field is the link count, and the address is 32 bits.
    let d3 = pattern(200, 3);
    let blk = b.data_blocks(&d3);
    let f3 = b.inode(false, S_IFREG | 0o644, 200, FLAT_PLAIN, blk, &[]);
    b.patch_inode(f3, 6, &3u16.to_le_bytes());
    want.push(("f3", d3));

    // All ones in 48 bits is a hole; all ones in the low 32 only is block 2^32 - 1.
    let f4 = b.inode(true, S_IFREG | 0o644, 100, FLAT_PLAIN, u32::MAX, &[]);
    b.patch_inode(f4, 6, &u16::MAX.to_le_bytes());
    want.push(("f4", vec![0; 100]));
    let d5 = pattern(100, 5);
    let f5 = b.inode(true, S_IFREG | 0o644, 100, FLAT_PLAIN, u32::MAX, &[]);
    pieces.push((u64::from(u32::MAX) * 4096, d5.clone()));
    want.push(("f5", d5));

    // 48-bit chunk indexes: a far chunk, then a hole.
    let d6 = pattern(4096, 6);
    let far_chunk = 3u64 << 32 | 7;
    let f6 = b.chunked_file(8192, 0, true, &[(0, far_chunk), (0, (1 << 48) - 1)]);
    b.patch_inode(f6, 16, &(0x20u16 | 0x40).to_le_bytes());
    pieces.push((far_chunk * 4096, d6.clone()));
    want.push(("f6", [d6, vec![0; 4096]].concat()));

    let names: Vec<_> = ["f1", "f2", "f3", "f4", "f5", "f6"]
        .into_iter()
        .zip([f1, f2, f3, f4, f5, f6])
        .collect();
    let entries: Vec<(&str, u64, u8)> = names.iter().map(|&(n, i)| (n, i, 1)).collect();
    let root = b.directory(None, &entries);
    b.root_nid = root;
    let img = b.finish();
    let len = (u64::from(u32::MAX) + (4u64 << 32)) * 4096;
    pieces.push((0, img));
    (SparseSource { len, pieces }, want)
}

#[test]
fn hand_built_block_addresses_above_4g_blocks() {
    let (src, want) = far_volume();
    with_cx(|cx| {
        let mut fs = Erofs::open(src, cx).unwrap();
        for (name, data) in want {
            let got = read_path(&mut fs, cx, &format!("/{name}")).unwrap();
            assert_eq!(got, data, "/{name}");
        }
    });
}

#[test]
fn hand_built_the_highest_block_address_is_an_error_not_a_panic() {
    // 2^48 - 2 blocks of 64 KiB: the largest address that isn't a hole. The
    // product fits 64 bits, and the read fails because the image has no such byte.
    let mut b = Builder::new(16, 1, INCOMPAT_48BIT, Vec::new());
    let f = b.inode(true, S_IFREG | 0o644, 100, FLAT_PLAIN, u32::MAX - 1, &[]);
    b.patch_inode(f, 6, &u16::MAX.to_le_bytes());
    let root = b.directory(None, &[("f", f, 1)]);
    b.root_nid = root;
    let img = b.finish();
    with_cx(|cx| {
        let mut fs = Erofs::open(SliceSource::new(&img), cx).unwrap();
        assert!(read_path(&mut fs, cx, "/f").is_err());
    });
}

#[test]
fn hand_built_an_8_byte_root_nid_is_used_only_with_the_48bit_bit() {
    let build = |incompat: u32, patch_8b: bool| {
        let mut b = Builder::new(12, 600, incompat, Vec::new());
        let blk = b.data_blocks(&pattern(10, 9));
        b.next_inode = 70_000 * 32;
        let f = b.inode(false, S_IFREG | 0o644, 10, FLAT_PLAIN, blk, &[]);
        let root = b.directory(None, &[("f", f, 1)]);
        assert_eq!(root, 70_000 + 1);
        b.root_nid = root;
        if patch_8b {
            b.patch_sb(112, &root.to_le_bytes());
        }
        b.finish()
    };
    with_cx(|cx| {
        let img = build(INCOMPAT_48BIT, true);
        let mut fs = Erofs::open(SliceSource::new(&img), cx).unwrap();
        assert_eq!(read_path(&mut fs, cx, "/f").unwrap(), pattern(10, 9));
        // The bit clear: the 16-bit field decides, and it holds the low bits only.
        let img = build(0, true);
        let mut fs = Erofs::open(SliceSource::new(&img), cx).unwrap();
        assert!(
            read_path(&mut fs, cx, "/f").is_err(),
            "the 16-bit root nid names nothing"
        );
    });
}

// Hand-built: encoded extents.

/// `size` bytes: 100 raw at an unaligned address, 5000 of hole, 3000 of LZ4 (a
/// literal run), as an extent index with `recsz` byte records.
#[cfg(feature = "lz4")]
fn mixed_extents_volume(recsz: usize) -> (Vec<u8>, Vec<u8>) {
    // LZ4_0PADDING (0x1) is what marks a volume as holding LZ4 data.
    let mut b = Builder::new(12, 1, INCOMPAT_48BIT | 0x1, Vec::new());
    let raw = pattern(100, 11);
    let plain = pattern(3000, 12);
    let packed = lz4_literals(&plain);
    let mut blob = vec![0u8; 5];
    blob.extend_from_slice(&raw);
    let lz4_at = blob.len();
    blob.extend_from_slice(&packed);
    let blk = u64::from(b.data_blocks(&blob));
    let (pa_raw, pa_lz4) = (blk * 4096 + 5, blk * 4096 + lz4_at as u64);
    let rec = |plen: u32, pa: u64, la: u64| {
        let mut r = vec![0u8; recsz];
        put(&mut r, 0, &plen.to_le_bytes());
        put(&mut r, 4, &(pa as u32).to_le_bytes());
        put(&mut r, 8, &((pa >> 32) as u32).to_le_bytes());
        put(&mut r, 12, &(la as u32).to_le_bytes());
        if recsz > 16 {
            put(&mut r, 16, &((la >> 32) as u32).to_le_bytes());
        }
        r
    };
    let mut records = rec(100, pa_raw, 0);
    records.extend(rec(0, 0, 100));
    records.extend(rec(packed.len() as u32 | 1 << 28, pa_lz4, 5100));
    let f = b.ext_file(8100, recsz, 3, 0, 0, &records);
    let root = b.directory(None, &[("f", f, 1)]);
    b.root_nid = root;
    let want = [raw, vec![0; 5000], plain].concat();
    let img = b.finish();
    dump(&format!("ext_mixed_{recsz}.erofs"), &img);
    (img, want)
}

#[cfg(feature = "lz4")]
#[test]
fn hand_built_encoded_extents_with_16_and_32_byte_records() {
    for recsz in [16, 32] {
        let (img, want) = mixed_extents_volume(recsz);
        with_cx(|cx| {
            let mut fs = Erofs::open(SliceSource::new(&img), cx).unwrap();
            assert_eq!(read_path(&mut fs, cx, "/f").unwrap(), want, "recsz {recsz}");
            // Ranges that start and end inside each extent.
            let root = fs.root();
            let f = fs.lookup(root, "f", cx).unwrap().unwrap();
            for (off, len) in [
                (50usize, 100usize),
                (99, 2),
                (5099, 3),
                (4000, 3000),
                (8099, 1),
            ] {
                let mut buf = vec![0xAAu8; len];
                let n = fs.read_at(f, off as u64, &mut buf, cx).unwrap();
                assert_eq!(&buf[..n], &want[off..off + n], "recsz {recsz} at {off}");
            }
        });
    }
}

/// `n` lclusters of 512 bytes: every third is a hole, the rest raw blocks.
fn lcluster_records(recsz: usize, n: usize) -> (Vec<u8>, Vec<u8>) {
    let mut b = Builder::new(9, 64, INCOMPAT_48BIT, Vec::new());
    let mut data = Vec::new();
    let mut want = Vec::new();
    let mut plens = Vec::new();
    for i in 0..n {
        if i % 3 == 2 {
            plens.push(0u32);
            want.extend(std::iter::repeat_n(0u8, 512));
        } else {
            let block = pattern(512, i as u8);
            plens.push(512);
            data.extend_from_slice(&block);
            want.extend(block);
        }
    }
    let blk = u64::from(b.data_blocks(&data));
    let mut records = Vec::new();
    if recsz == 4 {
        records.extend((blk * 512).to_le_bytes());
        for p in &plens {
            records.extend(p.to_le_bytes());
        }
    } else {
        let mut pa = blk * 512;
        for p in &plens {
            records.extend(p.to_le_bytes());
            records.extend((pa as u32).to_le_bytes());
            if *p != 0 {
                pa += 512;
            }
        }
    }
    let f = b.ext_file((n * 512) as u64, recsz, 0, 0, 0, &records);
    let root = b.directory(None, &[("f", f, 1)]);
    b.root_nid = root;
    let img = b.finish();
    dump(&format!("ext_lcluster_{recsz}.erofs"), &img);
    (img, want)
}

#[test]
fn hand_built_encoded_extents_with_one_record_per_lcluster() {
    for recsz in [4, 8] {
        let (img, want) = lcluster_records(recsz, 1500);
        with_cx(|cx| {
            let mut fs = Erofs::open(SliceSource::new(&img), cx).unwrap();
            assert_eq!(read_path(&mut fs, cx, "/f").unwrap(), want, "recsz {recsz}");
            // Backwards and scattered, which resets and moves the 4-byte cursor.
            let root = fs.root();
            let f = fs.lookup(root, "f", cx).unwrap().unwrap();
            for l in [1499usize, 3, 800, 799, 801, 0, 1200, 2, 1498] {
                let mut buf = vec![0u8; 512];
                let n = fs.read_at(f, (l * 512) as u64, &mut buf, cx).unwrap();
                assert_eq!(
                    &buf[..n],
                    &want[l * 512..l * 512 + n],
                    "recsz {recsz} lcluster {l}"
                );
            }
        });
    }
}

#[test]
fn hand_built_a_four_byte_extent_index_read_in_order_does_not_rescan() {
    let (img, want) = lcluster_records(4, 1500);
    let (src, bytes) = counting_source::CountingSource::new(&img);
    with_cx(|cx| {
        let mut fs = Erofs::open(src, cx).unwrap();
        assert_eq!(read_path(&mut fs, cx, "/f").unwrap(), want);
    });
    // Each record is read about once. A walk from the start for each lcluster
    // would read 1500 * 1500 / 2 * 4 bytes, 4.5 MB, of an image of 800 KB.
    assert!(
        bytes.get() < 4 * img.len() as u64,
        "read {} bytes",
        bytes.get()
    );
}

#[cfg(feature = "lz4")]
#[test]
fn hand_built_the_last_extent_can_be_a_fragment() {
    let mut b = Builder::new(12, 1, INCOMPAT_48BIT | 0x20, Vec::new());
    let tail = pattern(8000, 21);
    let packed_blk = b.data_blocks(&[vec![0xEE; 33], tail.clone()].concat());
    let packed = b.inode(
        false,
        S_IFREG | 0o644,
        33 + 8000,
        FLAT_PLAIN,
        packed_blk,
        &[],
    );
    b.patch_sb(96, &packed.to_le_bytes());
    let raw = pattern(100, 22);
    let blk = u64::from(b.data_blocks(&raw));
    let rec = |plen: u32, pa: u64, la: u32| {
        let mut r = vec![0u8; 16];
        put(&mut r, 0, &plen.to_le_bytes());
        put(&mut r, 4, &(pa as u32).to_le_bytes());
        put(&mut r, 8, &((pa >> 32) as u32).to_le_bytes());
        put(&mut r, 12, &la.to_le_bytes());
        r
    };
    // The fragment record's plen and pstart_lo hold the offset in the packed inode.
    let mut records = rec(100, blk * 4096, 0);
    records.extend(rec(33, 0, 100));
    let f = b.ext_file(8100, 16, 2, 0, 0x20, &records);
    let root = b.directory(None, &[("f", f, 1)]);
    b.root_nid = root;
    let img = b.finish();
    dump("ext_fragment.erofs", &img);
    with_cx(|cx| {
        let mut fs = Erofs::open(SliceSource::new(&img), cx).unwrap();
        assert_eq!(read_path(&mut fs, cx, "/f").unwrap(), [raw, tail].concat());
    });
}

#[test]
fn hand_built_a_hole_the_size_of_the_file_costs_nothing() {
    let mut b = Builder::new(12, 1, INCOMPAT_48BIT, Vec::new());
    let size = 1u64 << 40;
    let mut rec = vec![0u8; 32];
    put(&mut rec, 0, &0u32.to_le_bytes());
    let f = b.ext_file(size, 32, 1, 0, 0, &rec);
    let root = b.directory(None, &[("f", f, 1)]);
    b.root_nid = root;
    let img = b.finish();
    with_cx(|cx| {
        let mut fs = Erofs::open(SliceSource::new(&img), cx).unwrap();
        let root = fs.root();
        let f = fs.lookup(root, "f", cx).unwrap().unwrap();
        let mut buf = vec![0xAAu8; 3000];
        let n = fs.read_at(f, size - 3000, &mut buf, cx).unwrap();
        assert_eq!(n, 3000);
        assert!(buf.iter().all(|&x| x == 0));
    });
}

fn hostile(recsz: usize, count: u32, size: u64, records: &[u8]) -> Vec<u8> {
    let mut b = Builder::new(12, 1, INCOMPAT_48BIT, Vec::new());
    let f = b.ext_file(size, recsz, count, 0, 0, records);
    let root = b.directory(None, &[("f", f, 1)]);
    b.root_nid = root;
    b.finish()
}

fn read_first(img: &[u8]) -> Result<Vec<u8>, FoldError> {
    with_cx(|cx| {
        let mut fs = Erofs::open(SliceSource::new(img), cx)?;
        read_path(&mut fs, cx, "/f")
    })
}

#[test]
fn hand_built_hostile_extent_indexes_are_typed_errors() {
    let rec = |plen: u32, pa: u64, la: u32| {
        let mut r = vec![0u8; 16];
        put(&mut r, 0, &plen.to_le_bytes());
        put(&mut r, 4, &(pa as u32).to_le_bytes());
        put(&mut r, 8, &((pa >> 32) as u32).to_le_bytes());
        put(&mut r, 12, &la.to_le_bytes());
        r
    };
    // More records than the image holds.
    let img = hostile(16, 1_000_000, 4096, &rec(512, 8192, 0));
    assert!(matches!(read_first(&img), Err(FoldError::Corrupt(m)) if m.contains("table")));
    // A record that starts past the end of the file.
    let mut recs = rec(512, 8192, 0);
    recs.extend(rec(512, 8192, 90_000));
    let img = hostile(16, 2, 6000, &recs);
    assert!(matches!(read_first(&img), Err(FoldError::Corrupt(_))));
    // An address that wraps.
    let img = hostile(16, 1, 512, &rec(512, u64::MAX - 10, 0));
    assert!(matches!(read_first(&img), Err(FoldError::Corrupt(m)) if m.contains("address")));
    // An address past 48 bits of blocks.
    let img = hostile(16, 1, 512, &rec(512, 1 << 61, 0));
    assert!(matches!(read_first(&img), Err(FoldError::Corrupt(m)) if m.contains("address")));
    // An encoded length over the 1 MiB cap.
    let img = hostile(16, 1, 512, &rec(2_000_000, 8192, 0));
    assert!(matches!(read_first(&img), Err(FoldError::Unsupported(m)) if m.contains("1 MiB")));
    // An algorithm the format doesn't define.
    let img = hostile(16, 1, 512, &rec(512 | 15 << 28, 4096, 0));
    assert!(matches!(read_first(&img), Err(FoldError::Unsupported(_))));
    // Data past the end of the image.
    let img = hostile(16, 1, 512, &rec(512, 1 << 30, 0));
    assert!(read_first(&img).is_err());
}

#[test]
fn hand_built_a_fragment_without_a_packed_inode_is_corrupt() {
    let mut b = Builder::new(12, 1, INCOMPAT_48BIT, Vec::new());
    let mut r = vec![0u8; 16];
    put(&mut r, 0, &0u32.to_le_bytes());
    let f = b.ext_file(100, 16, 1, 0, 0x20, &r);
    let root = b.directory(None, &[("f", f, 1)]);
    b.root_nid = root;
    let img = b.finish();
    let r = read_first(&img);
    assert!(
        matches!(r, Err(FoldError::Corrupt(m)) if m.contains("packed")),
        "{r:?}"
    );
}

#[test]
fn an_inode_with_reserved_format_bits_is_unsupported() {
    // `i_format` bits above 4 are reserved; erofs-utils refuses the inode.
    let mut b = Builder::new(12, 1, 0, Vec::new());
    let f = b.inode(false, S_IFREG | 0o644, 0, FLAT_PLAIN, 0, &[]);
    b.patch_inode(f, 0, &(0x20u16).to_le_bytes());
    let root = b.directory(None, &[("f", f, 1)]);
    b.root_nid = root;
    let img = b.finish();
    let r = read_first(&img);
    assert!(
        matches!(r, Err(FoldError::Unsupported(m)) if m.contains("i_format")),
        "{r:?}"
    );
}

/// `n` plain extents of one byte each, all over the same 1 MiB pcluster.
fn one_byte_extents_volume(n: u32) -> Vec<u8> {
    let mut b = Builder::new(12, 2, INCOMPAT_48BIT, Vec::new());
    let blk = u64::from(b.data_blocks(&vec![7u8; (1 << 20) + 5]));
    let pa = blk * 4096 + 5;
    let mut records = Vec::new();
    for la in 0..n {
        let mut r = [0u8; 16];
        put(&mut r, 0, &(1u32 << 20).to_le_bytes());
        put(&mut r, 4, &(pa as u32).to_le_bytes());
        put(&mut r, 12, &la.to_le_bytes());
        records.extend_from_slice(&r);
    }
    let f = b.ext_file(u64::from(n), 16, n, 0, 0, &records);
    let root = b.directory(None, &[("f", f, 1)]);
    b.root_nid = root;
    b.finish()
}

#[test]
fn hand_built_tiny_extents_over_a_large_pcluster_cost_bounded_reads() {
    let img = one_byte_extents_volume(200);
    let (src, bytes) = counting_source::CountingSource::new(&img);
    with_cx(|cx| {
        let mut fs = Erofs::open(src, cx).unwrap();
        let f = fs.lookup(fs.root(), "f", cx).unwrap().unwrap();
        let mut buf = [0u8; 200];
        // The second call finds extents in the cache and must answer the same.
        for _ in 0..2 {
            let before = bytes.get();
            let got = fs.read_at(f, 0, &mut buf, cx);
            assert!(matches!(got, Err(FoldError::Corrupt(_))), "{got:?}");
            // 16 MiB, plus 256 per byte asked of 4 KiB blocks, plus the index.
            assert!(bytes.get() - before < 17 << 20, "{}", bytes.get() - before);
        }
    });
}
