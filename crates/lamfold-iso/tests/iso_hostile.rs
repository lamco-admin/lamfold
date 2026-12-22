//! Hostile and unusual volumes, built here record by record: Oversized names,
//! targets, listings and allocations, unsupported compression, extended
//! attribute records and `PX` modes.

use lamfold::{FoldError, FoldFrontend, NoVerifier, NodeId, Result, SliceSource, SubstrateCtx};
use lamfold_iso::Iso9660;

const SECTOR: usize = 2048;
/// The sector after the descriptors, where the images' own sectors start.
const FIRST: u32 = 18;

fn cx() -> SubstrateCtx<'static> {
    SubstrateCtx {
        verifier: &NoVerifier,
    }
}

fn both32(v: u32) -> [u8; 8] {
    let mut out = [0; 8];
    out[..4].copy_from_slice(&v.to_le_bytes());
    out[4..].copy_from_slice(&v.to_be_bytes());
    out
}

fn record(lba: u32, size: u32, flags: u8, id: &[u8], su: &[u8]) -> Vec<u8> {
    let mut r = vec![0u8, 0];
    r.extend_from_slice(&both32(lba));
    r.extend_from_slice(&both32(size));
    r.extend_from_slice(&[0; 7]);
    r.extend_from_slice(&[flags, 0, 0, 1, 0, 0, 1, id.len() as u8]);
    r.extend_from_slice(id);
    r.resize(r.len() + (id.len() + 1) % 2, 0);
    r.extend_from_slice(su);
    r.resize(r.len().next_multiple_of(2), 0);
    r[0] = u8::try_from(r.len()).unwrap();
    r
}

fn entry(signature: &[u8; 2], version: u8, data: &[u8]) -> Vec<u8> {
    let mut e = signature.to_vec();
    e.extend_from_slice(&[data.len() as u8 + 4, version]);
    e.extend_from_slice(data);
    e
}

fn nm(name: &[u8], continues: bool) -> Vec<u8> {
    let mut data = vec![u8::from(continues)];
    data.extend_from_slice(name);
    entry(b"NM", 1, &data)
}

/// One `SL` entry holding one component.
fn sl(component: &[u8], continues: bool) -> Vec<u8> {
    let flag = u8::from(continues);
    let mut data = vec![flag, flag, component.len() as u8];
    data.extend_from_slice(component);
    entry(b"SL", 1, &data)
}

fn ce(block: u32, len: u32) -> Vec<u8> {
    let data: Vec<u8> = [both32(block), both32(0), both32(len)].concat();
    entry(b"CE", 1, &data)
}

/// A volume whose sectors from `FIRST` are `extra` and then the root directory:
/// `.`, `..` and `records`. `root_len` overrides the root's recorded length.
fn volume(records: &[Vec<u8>], extra: &[Vec<u8>], root_len: Option<u32>) -> Vec<u8> {
    let root = FIRST + extra.len() as u32;
    let sp = entry(b"SP", 1, &[0xBE, 0xEF, 0]);
    let px = entry(b"PX", 1, &both32(0o040_700));
    let dots = |len| {
        [
            record(root, len, 2, &[0], &[sp.clone(), px.clone()].concat()),
            record(root, len, 2, &[1], &[]),
        ]
    };
    let mut dir = vec![0u8; 0];
    for r in dots(0).iter().chain(records) {
        if dir.len() % SECTOR + r.len() > SECTOR {
            dir.resize(dir.len().next_multiple_of(SECTOR), 0);
        }
        dir.extend_from_slice(r);
    }
    dir.resize(dir.len().next_multiple_of(SECTOR), 0);
    let len = root_len.unwrap_or(dir.len() as u32);
    let head = dots(len).concat();
    dir[..head.len()].copy_from_slice(&head);

    let mut image = vec![0u8; 18 * SECTOR];
    let pvd = &mut image[16 * SECTOR..][..SECTOR];
    pvd[..7].copy_from_slice(b"\x01CD001\x01");
    pvd[128..132].copy_from_slice(&[0, 8, 8, 0]);
    pvd[156..190].copy_from_slice(&record(root, len, 2, &[0], &[])[..34]);
    image[17 * SECTOR..][..7].copy_from_slice(b"\xFFCD001\x01");
    for sector in extra {
        let mut sector = sector.clone();
        sector.resize(SECTOR, 0);
        image.extend(sector);
    }
    image.extend(dir);
    image
}

fn open(image: &[u8]) -> Result<Iso9660<SliceSource<'_>>> {
    Iso9660::open(SliceSource::new(image), &mut cx())
}

fn listing(image: &[u8]) -> Result<Vec<(String, NodeId)>> {
    let mut fs = open(image)?;
    let root = fs.root();
    Ok(fs
        .read_dir(root, &mut cx())?
        .into_iter()
        .map(|e| (e.name, e.node))
        .collect())
}

/// A file whose name is `len` bytes, spread over a continuation area.
fn named(len: usize) -> Vec<u8> {
    let area: Vec<u8> = vec![b'a'; len]
        .chunks(200)
        .enumerate()
        .flat_map(|(i, part)| nm(part, (i + 1) * 200 < len))
        .collect();
    volume(
        &[record(0, 0, 0, b"F", &ce(FIRST, area.len() as u32))],
        &[area],
        None,
    )
}

/// `links` symlinks that share one continuation area with a `len`-byte target.
fn linked(len: usize, links: usize) -> Vec<u8> {
    let parts: Vec<u8> = vec![b't'; len]
        .chunks(200)
        .enumerate()
        .flat_map(|(i, part)| sl(part, (i + 1) * 200 < len))
        .collect();
    // Entries don't cross sectors: Nine of them and a `CE` fit in one.
    let chunks: Vec<&[u8]> = parts.chunks(9 * 207).collect();
    let areas: Vec<Vec<u8>> = chunks
        .iter()
        .enumerate()
        .map(|(i, chunk)| {
            let mut area = chunk.to_vec();
            if i + 1 < chunks.len() {
                area.extend(ce(FIRST + i as u32 + 1, SECTOR as u32));
            }
            area.resize(SECTOR, 0);
            area
        })
        .collect();
    let records: Vec<_> = (0..links)
        .map(|i| {
            let id = format!("L{i:05}");
            record(0, 0, 0, id.as_bytes(), &ce(FIRST, SECTOR as u32))
        })
        .collect();
    volume(&records, &areas, None)
}

#[test]
fn a_name_is_capped_at_255_bytes() {
    assert_eq!(listing(&named(255)).unwrap()[0].0.len(), 255);
    for len in [256, 1800] {
        let got = listing(&named(len));
        assert!(
            matches!(
                got,
                Err(FoldError::Corrupt("iso: Rock Ridge name over 255 bytes"))
            ),
            "{len}: {got:?}"
        );
    }
}

#[test]
fn a_link_target_is_capped_at_4096_bytes() {
    let image = linked(4096, 1);
    let node = listing(&image).unwrap()[0].1;
    let mut fs = open(&image).unwrap();
    fs.read_dir(0, &mut cx()).unwrap();
    assert_eq!(fs.read_link(node, &mut cx()).unwrap().unwrap().len(), 4096);
    let got = listing(&linked(4097, 1));
    assert!(
        matches!(
            got,
            Err(FoldError::Corrupt("iso: symlink target over 4096 bytes"))
        ),
        "{got:?}"
    );
}

#[test]
fn a_listing_is_capped_in_total() {
    // 4,096-byte targets and 6-byte names: 4,090 of them fit in 16 MiB.
    assert_eq!(listing(&linked(4096, 4090)).unwrap().len(), 4090);
    let got = listing(&linked(4096, 4091)).map(|l| l.len());
    assert!(
        matches!(
            got,
            Err(FoldError::FileTooLarge {
                max: 16_777_216,
                ..
            })
        ),
        "{got:?}"
    );
}

#[test]
fn a_directory_length_is_bounded_before_it_is_allocated() {
    let got = open(&volume(&[], &[], Some(512 << 20))).err();
    assert!(
        matches!(
            got,
            Some(FoldError::FileTooLarge {
                max: 67_108_864,
                ..
            })
        ),
        "{got:?}"
    );
    let got = open(&volume(&[], &[], Some(8 << 20))).err();
    assert!(
        matches!(
            got,
            Some(FoldError::Corrupt("iso: directory past the volume"))
        ),
        "{got:?}"
    );
}

#[test]
fn a_block_size_over_the_sector_size_is_refused() {
    let mut image = volume(&[], &[], None);
    image[16 * SECTOR + 128..][..4].copy_from_slice(&[0, 16, 16, 0]);
    let got = open(&image).err();
    assert!(
        matches!(got, Some(FoldError::Corrupt("iso: bad logical block size"))),
        "{got:?}"
    );
}

/// Read the first byte of the only file.
fn read_first(image: &[u8]) -> (u64, Result<usize>) {
    let mut fs = open(image).unwrap();
    let node = fs.read_dir(0, &mut cx()).unwrap()[0].node;
    let size = fs.metadata(node, &mut cx()).unwrap().size;
    (size, fs.read_at(node, 0, &mut [0], &mut cx()))
}

/// A file whose `ZF` entry is `version`, `algorithm` and `log2`, stored as a
/// header and an all-hole pointer table.
fn compressed(version: u8, algorithm: &[u8; 2], log2: u8) -> Vec<u8> {
    let mut head = vec![0x37, 0xE4, 0x53, 0x96, 0xC9, 0xDB, 0xD6, 0x07];
    head.resize(SECTOR, 0);
    let mut data = algorithm.to_vec();
    data.extend_from_slice(&[4, log2]);
    data.extend_from_slice(&both32(100_000));
    if version == 2 {
        data[4..12].copy_from_slice(&100_000u64.to_le_bytes());
    }
    let su = [nm(b"z", false), entry(b"ZF", version, &data)].concat();
    volume(&[record(FIRST, 2048, 0, b"Z", &su)], &[head], None)
}

#[cfg(feature = "zisofs")]
#[test]
fn only_the_zisofs_block_sizes_are_accepted() {
    for log2 in [15, 16, 17] {
        let got = read_first(&compressed(1, b"pz", log2));
        assert!(matches!(got, (100_000, Ok(1))), "{log2}: {got:?}");
    }
    for log2 in [0, 14, 18, 30] {
        let got = read_first(&compressed(1, b"pz", log2)).1;
        assert!(
            matches!(
                got,
                Err(FoldError::Corrupt("zisofs: implausible block size"))
            ),
            "{log2}: {got:?}"
        );
    }
}

#[test]
fn zisofs2_is_unsupported_not_returned_compressed() {
    for (version, algorithm) in [(2, b"PZ"), (2, b"XZ"), (1, b"zz")] {
        let got = read_first(&compressed(version, algorithm, 17));
        assert!(
            matches!(
                got.1,
                Err(FoldError::Unsupported(
                    "iso: unsupported zisofs version or algorithm"
                ))
            ),
            "{got:?}"
        );
        if version == 2 {
            assert_eq!(got.0, 100_000);
        }
    }
}

#[test]
fn an_extended_attribute_record_is_skipped() {
    let mut file = record(FIRST, 5, 0, b"X", &nm(b"x", false));
    file[1] = 1;
    let image = volume(&[file], &[b"XARXX".to_vec(), b"DATA!".to_vec()], None);
    let mut fs = open(&image).unwrap();
    let node = fs.read_dir(0, &mut cx()).unwrap()[0].node;
    let mut buf = [0; 5];
    assert_eq!(fs.read_at(node, 0, &mut buf, &mut cx()).unwrap(), 5);
    assert_eq!(&buf, b"DATA!");
}

#[test]
fn mode_is_the_one_px_records() {
    let su = [nm(b"tool", false), entry(b"PX", 1, &both32(0o104_755))].concat();
    let image = volume(&[record(0, 0, 0, b"T", &su)], &[], None);
    let mut fs = open(&image).unwrap();
    assert_eq!(fs.metadata(0, &mut cx()).unwrap().mode, 0o700);
    let node = fs.read_dir(0, &mut cx()).unwrap()[0].node;
    assert_eq!(fs.metadata(node, &mut cx()).unwrap().mode, 0o4755);
}

/// A `CL` record may only name a directory whose `PL` names the directory the
/// record is in. Here it names the root, which has no `PL`.
#[test]
fn a_child_link_that_points_up_the_tree_is_refused() {
    let su = [nm(b"up", false), entry(b"CL", 1, &both32(FIRST))].concat();
    let got = listing(&volume(&[record(0, 0, 0, b"U", &su)], &[], None));
    assert!(
        matches!(
            got,
            Err(FoldError::Corrupt(
                "iso: relocated directory doesn't name its parent"
            ))
        ),
        "{got:?}"
    );
}
