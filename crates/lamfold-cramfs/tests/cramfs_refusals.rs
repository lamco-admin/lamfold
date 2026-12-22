//! Images the reader has to refuse instead of reading as something else. They're
//! built here, with stored (uncompressed) zlib blocks.

use lamfold::{FoldError, FoldFrontend, NoVerifier, NodeId, SliceSource, SubstrateCtx};
use lamfold_cramfs::Cramfs;

const PAGE: usize = 4096;
const ROOT: usize = 64;
const FILE_INODE: NodeId = 76;

fn inode(mode: u32, size: usize, name_len: usize, data_off: usize) -> [u8; 12] {
    let words = [
        mode,
        size as u32,
        (name_len / 4) as u32 | ((data_off / 4) as u32) << 6,
    ];
    let mut out = [0; 12];
    for (chunk, word) in out.as_chunks_mut::<4>().0.iter_mut().zip(words) {
        *chunk = word.to_le_bytes();
    }
    out
}

/// A volume whose root holds one empty file under each of `names`.
fn listing(names: &[&[u8]]) -> Vec<u8> {
    let mut records = Vec::new();
    for name in names {
        let padded = name.len().next_multiple_of(4);
        records.extend_from_slice(&inode(0x81A4, 0, padded, 0));
        records.extend_from_slice(name);
        records.resize(records.len() + padded - name.len(), 0);
    }
    let mut image = vec![0u8; ROOT];
    image[..4].copy_from_slice(&0x28CD_3D45u32.to_le_bytes());
    image.extend_from_slice(&inode(0x41ED, records.len(), 0, ROOT + 12));
    image.extend_from_slice(&records);
    image
}

/// A volume holding `/big`, two pages long, whose block index is `ends`.
fn two_pages(ends: [u32; 2]) -> Vec<u8> {
    let mut image = listing(&[b"big"]);
    let data_off = image.len();
    image[FILE_INODE as usize..][..12].copy_from_slice(&inode(0x81A4, 2 * PAGE, 4, data_off));
    for end in ends {
        image.extend_from_slice(&end.to_le_bytes());
    }
    image.resize(data_off + 64, 0);
    image
}

fn cx() -> SubstrateCtx<'static> {
    SubstrateCtx {
        verifier: &NoVerifier,
    }
}

fn open(image: &[u8]) -> lamfold::Result<Cramfs<SliceSource<'_>>> {
    Cramfs::open(SliceSource::new(image), &mut cx())
}

fn read_page(image: &[u8], page: usize) -> lamfold::Result<usize> {
    let mut buf = [0xAAu8; PAGE];
    open(image)?.read_at(FILE_INODE, (page * PAGE) as u64, &mut buf, &mut cx())
}

#[test]
fn a_block_pointer_before_its_start_is_corrupt_not_a_hole() {
    // The data starts after the two index entries, at byte 100.
    for (ends, page) in [([96, 96], 0), ([100, 96], 1)] {
        let got = read_page(&two_pages(ends), page);
        assert!(
            matches!(
                got,
                Err(FoldError::Corrupt("cramfs: block pointer runs backward"))
            ),
            "{ends:?}: {got:?}"
        );
    }
}

#[test]
fn an_equal_block_pointer_is_still_a_hole() {
    for page in [0, 1] {
        let got = read_page(&two_pages([100, 100]), page);
        assert!(matches!(got, Ok(PAGE)), "{got:?}");
    }
}

fn with_flags(flags: u32) -> Vec<u8> {
    let mut image = listing(&[b"a"]);
    image[8..12].copy_from_slice(&flags.to_le_bytes());
    image
}

#[test]
fn unknown_superblock_flags_are_refused() {
    for bit in 12..32 {
        let got = open(&with_flags(1 << bit)).err();
        assert!(
            matches!(
                got,
                Some(FoldError::Unsupported("cramfs: unknown superblock flags"))
            ),
            "bit {bit}: {got:?}"
        );
    }
}

#[test]
fn defined_superblock_flags_are_accepted() {
    // Version 2, sorted directories, holes, wrong signature, shifted root and
    // the unassigned low byte.
    for flags in [0x1, 0x2, 0x80, 0x100, 0x200, 0x400, 0x7FF] {
        assert!(open(&with_flags(flags)).is_ok(), "flags {flags:#x}");
    }
}

#[test]
fn a_slash_in_a_name_is_corrupt() {
    let image = listing(&[b"ok", b"a/b"]);
    let got = open(&image).unwrap().read_dir(ROOT as u64, &mut cx());
    assert!(
        matches!(got, Err(FoldError::Corrupt("cramfs: slash in a name"))),
        "{got:?}"
    );
}

#[test]
fn dot_and_empty_names_are_not_listed() {
    let image = listing(&[b".", b"..", b"", b"..x", b"ok"]);
    let names: Vec<String> = open(&image)
        .unwrap()
        .read_dir(ROOT as u64, &mut cx())
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert_eq!(names, ["..x", "ok"]);
}
