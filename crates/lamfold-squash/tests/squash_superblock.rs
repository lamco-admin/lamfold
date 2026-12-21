//! What a superblock has to say for the volume to be mounted.

mod common;

use common::*;
use lamfold::{FoldError, FoldFrontend};

fn sample() -> Vec<u8> {
    let mut img = Image::new();
    let file = img.file(b"contents");
    let frag = img.fragment(b"tail");
    let tail = img.file_inode(4, 0, (frag, 0), &[]);
    let root = img.dir(&[entry("a", file, FILE), entry("b", tail, FILE)]);
    img.finish(root)
}

fn patched(at: usize, bytes: &[u8]) -> Vec<u8> {
    let mut img = sample();
    img[at..at + bytes.len()].copy_from_slice(bytes);
    img
}

fn refusal(img: &[u8]) -> FoldError {
    match open(img) {
        Ok(_) => panic!("mounted"),
        Err(e) => e,
    }
}

#[test]
fn the_sample_mounts_and_may_be_followed_by_padding() {
    let mut img = sample();
    assert!(open(&img).is_ok());
    img.resize(img.len() + 4096, 0);
    assert!(open(&img).is_ok());
}

#[test]
fn only_version_4_0_is_mounted() {
    for (at, v) in [(28, 3u16), (28, 5), (30, 9)] {
        let e = refusal(&patched(at, &v.to_le_bytes()));
        assert!(matches!(e, FoldError::Unsupported(_)), "{at} {v}: {e:?}");
    }
}

#[test]
fn the_block_size_is_a_power_of_two_the_format_allows() {
    for bs in [0u32, 1, 2048, 3000, 5000, 2 << 20] {
        let mut img = patched(12, &bs.to_le_bytes());
        let log = if bs == 0 { 0 } else { bs.ilog2() as u16 };
        img[22..24].copy_from_slice(&log.to_le_bytes());
        let e = refusal(&img);
        assert!(matches!(e, FoldError::Corrupt(_)), "{bs}: {e:?}");
    }
    let e = refusal(&patched(22, &9u16.to_le_bytes()));
    assert!(matches!(e, FoldError::Corrupt(_)), "block_log: {e:?}");
}

/// A block size of 1 and a file of 2^63 bytes overflowed the block list length.
#[test]
fn a_block_size_of_one_with_a_huge_file_is_refused() {
    let mut img = Image::new();
    let mut inode = vec![9u8, 0];
    inode.extend([0u8; 14]);
    inode.extend(96u64.to_le_bytes());
    inode.extend((1u64 << 63).to_le_bytes());
    inode.extend([0u8; 12]);
    inode.extend(NO_FRAG.to_le_bytes());
    inode.extend([0u8; 8]);
    let file = img.inode(&inode);
    let mut img = img.finish(file);
    img[12..16].copy_from_slice(&1u32.to_le_bytes());
    img[22..24].copy_from_slice(&0u16.to_le_bytes());
    assert!(matches!(refusal(&img), FoldError::Corrupt(_)));
}

#[test]
fn the_file_system_fits_its_source() {
    let mut img = sample();
    img.pop();
    assert!(matches!(refusal(&img), FoldError::Corrupt(_)), "truncated");
    for used in [0u64, 95, 1 << 40, u64::MAX] {
        let e = refusal(&patched(40, &used.to_le_bytes()));
        assert!(matches!(e, FoldError::Corrupt(_)), "{used}: {e:?}");
    }
}

#[test]
fn table_offsets_lie_inside_the_file_system() {
    // id, xattr, inode, directory, fragment and export table starts.
    for at in [48usize, 56, 64, 72, 80, 88] {
        for value in [1u64 << 40, u64::MAX - 1] {
            let e = refusal(&patched(at, &value.to_le_bytes()));
            assert!(matches!(e, FoldError::Corrupt(_)), "{at} {value}: {e:?}");
        }
    }
    // The inode table can't start inside the superblock or after the directory
    // table.
    let dirs = u64::from_le_bytes(sample()[72..80].try_into().unwrap());
    for value in [0u64, dirs, dirs + 1] {
        let e = refusal(&patched(64, &value.to_le_bytes()));
        assert!(matches!(e, FoldError::Corrupt(_)), "{value}: {e:?}");
    }
    let e = refusal(&patched(26, &0u16.to_le_bytes()));
    assert!(matches!(e, FoldError::Corrupt(_)), "no ids: {e:?}");
}

#[test]
fn the_root_is_a_directory() {
    let mut img = Image::new();
    let file = img.file(b"x");
    let img = img.finish(file);
    assert!(matches!(refusal(&img), FoldError::Corrupt(_)));
}

#[test]
fn legacy_lzma1_and_unknown_compressors_are_unsupported() {
    for id in [0u16, 2, 7] {
        let e = refusal(&patched(20, &id.to_le_bytes()));
        assert!(matches!(e, FoldError::Unsupported(_)), "{id}: {e:?}");
    }
}

/// The flags repeat what block headers and table offsets already say. The
/// options flag is only acted on for xz.
#[test]
fn every_flag_reads_the_same_set_or_clear() {
    let listing = |img: &[u8]| {
        let mut fs = open(img).unwrap();
        let root = fs.root();
        with_cx(|cx| {
            let entries = fs.read_dir(root, cx).unwrap();
            let mut buf = [0u8; 16];
            let n = fs.read_at(entries[0].node, 0, &mut buf, cx).unwrap();
            (format!("{entries:?}"), buf[..n].to_vec())
        })
    };
    let plain = listing(&sample());
    for bit in 0..16 {
        assert_eq!(listing(&patched(24, &(1u16 << bit).to_le_bytes())), plain);
    }
    assert_eq!(listing(&patched(24, &u16::MAX.to_le_bytes())), plain);
}

#[test]
fn an_inode_type_past_the_fourteen_is_corrupt() {
    for kind in [0u16, 15, u16::MAX] {
        let mut img = Image::new();
        let mut inode = kind.to_le_bytes().to_vec();
        inode.resize(16, 0);
        let odd = img.inode(&inode);
        let root = img.dir(&[entry("odd", odd, FILE)]);
        let img = img.finish(root);
        let mut fs = open(&img).unwrap();
        let root = fs.root();
        let e = with_cx(|cx| {
            let node = fs.lookup(root, "odd", cx).unwrap().unwrap();
            fs.metadata(node, cx).unwrap_err()
        });
        assert!(matches!(e, FoldError::Corrupt(_)), "{kind}: {e:?}");
    }
}
