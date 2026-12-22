//! Volumes built byte by byte, for the cases no tool writes on demand:
//! Damaged tags, hostile names, broken chains and foreign partition maps.

use lamfold::{FoldError, FoldFrontend, NoVerifier, SliceSource, SubstrateCtx};
use lamfold_udf::Udf;

/// First block of the partition; block numbers below are relative to it.
const START: u32 = 300;
const BLOCKS: u32 = 500;
const ROOT: u32 = 1;
const DIR: u8 = 4;
const FILE: u8 = 5;
const INLINE: u16 = 3;

fn crc(data: &[u8]) -> u16 {
    data.iter().fold(0u16, |mut c, &b| {
        c ^= u16::from(b) << 8;
        for _ in 0..8 {
            c = if c & 0x8000 != 0 {
                (c << 1) ^ 0x1021
            } else {
                c << 1
            };
        }
        c
    })
}

fn put16(b: &mut [u8], o: usize, v: u16) {
    b[o..o + 2].copy_from_slice(&v.to_le_bytes());
}

fn put32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}

/// Fill in the descriptor tag over `d`, whose body is already written.
fn seal(d: &mut [u8], id: u16, location: u32) {
    let n = d.len() - 16;
    let c = crc(&d[16..]);
    put16(d, 0, id);
    put16(d, 2, 3);
    put16(d, 8, c);
    put16(d, 10, n as u16);
    put32(d, 12, location);
    d[4] = 0;
    d[4] = d[..16].iter().fold(0u8, |a, &b| a.wrapping_add(b));
}

struct Vol {
    bs: usize,
    img: Vec<u8>,
}

impl Vol {
    fn new(bs: usize) -> Self {
        let mut v = Vol {
            bs,
            img: vec![0; bs * BLOCKS as usize],
        };
        v.volume(bs as u32, &[type1()]);
        let mut fsd = vec![0u8; 512];
        put32(&mut fsd, 400, bs as u32);
        put32(&mut fsd, 404, ROOT);
        seal(&mut fsd, 256, 0);
        v.put(0, &fsd);
        v
    }

    fn sector(&mut self, s: u32, d: &[u8]) {
        let o = s as usize * self.bs;
        self.img[o..o + d.len()].copy_from_slice(d);
    }

    /// Write `d` at partition block `lbn`.
    fn put(&mut self, lbn: u32, d: &[u8]) {
        self.sector(START + lbn, d);
    }

    /// The anchor at sector 256 and the volume descriptor sequence.
    fn volume(&mut self, lbs: u32, maps: &[Vec<u8>]) {
        let mut pd = vec![0u8; 512];
        put32(&mut pd, 188, START);
        put32(&mut pd, 192, BLOCKS - START);
        seal(&mut pd, 5, 32);
        self.sector(32, &pd);
        let mut lvd = vec![0u8; 440];
        put32(&mut lvd, 212, lbs);
        put32(&mut lvd, 248, self.bs as u32);
        put32(&mut lvd, 268, maps.len() as u32);
        for m in maps {
            lvd.extend_from_slice(m);
        }
        let table = lvd.len() as u32 - 440;
        put32(&mut lvd, 264, table);
        seal(&mut lvd, 6, 33);
        self.sector(33, &[0; 512]);
        self.sector(33, &lvd);
        let mut end = vec![0u8; 512];
        seal(&mut end, 8, 34);
        self.sector(34, &end);
        self.anchor(256);
    }

    fn anchor(&mut self, sector: u32) {
        let mut a = vec![0u8; 512];
        put32(&mut a, 16, 16 * self.bs as u32);
        put32(&mut a, 20, 32);
        seal(&mut a, 2, sector);
        self.sector(sector, &a);
    }

    /// A File Entry at `lbn` whose allocation area holds `ads`.
    fn fe(&mut self, lbn: u32, file_type: u8, ad_type: u16, size: u64, ads: &[u8]) {
        let mut d = vec![0u8; 176 + ads.len()];
        d[27] = file_type;
        put16(&mut d, 34, ad_type);
        d[56..64].copy_from_slice(&size.to_le_bytes());
        put32(&mut d, 172, ads.len() as u32);
        d[176..].copy_from_slice(ads);
        seal(&mut d, 261, lbn);
        self.put(lbn, &d);
    }

    /// A directory with its File Identifiers inline in its File Entry.
    fn dir(&mut self, lbn: u32, entries: &[(&[u8], u32)]) {
        let data: Vec<u8> = entries.iter().flat_map(|e| fid(e.0, e.1, lbn)).collect();
        self.fe(lbn, DIR, INLINE, data.len() as u64, &data);
    }

    fn file(&mut self, lbn: u32, bytes: &[u8]) {
        self.fe(lbn, FILE, INLINE, bytes.len() as u64, bytes);
    }
}

fn type1() -> Vec<u8> {
    vec![1, 6, 1, 0, 0, 0]
}

/// A File Identifier Descriptor. `name` carries its compression id.
fn fid(name: &[u8], icb: u32, location: u32) -> Vec<u8> {
    let mut d = vec![0u8; (38 + name.len() + 3) & !3];
    d[19] = name.len() as u8;
    put32(&mut d, 20, 512);
    put32(&mut d, 24, icb);
    d[38..38 + name.len()].copy_from_slice(name);
    seal(&mut d, 257, location);
    d
}

fn latin(s: &str) -> Vec<u8> {
    let mut v = vec![8];
    v.extend_from_slice(s.as_bytes());
    v
}

fn open(img: &[u8]) -> Result<Udf<SliceSource<'_>>, FoldError> {
    let nov = NoVerifier;
    let mut cx = SubstrateCtx { verifier: &nov };
    Udf::open(SliceSource::new(img), &mut cx)
}

fn names(img: &[u8], path: &str) -> Result<Vec<String>, FoldError> {
    let nov = NoVerifier;
    let mut cx = SubstrateCtx { verifier: &nov };
    let mut fs = open(img)?;
    let mut n: Vec<String> = lamfold::read_dir_path(&mut fs, &mut cx, path)?
        .into_iter()
        .map(|e| e.name)
        .collect();
    n.sort();
    Ok(n)
}

fn read(img: &[u8], path: &str) -> Result<Vec<u8>, FoldError> {
    let nov = NoVerifier;
    let mut cx = SubstrateCtx { verifier: &nov };
    lamfold::read_path(&mut open(img)?, &mut cx, path)
}

/// One inline file, `/a`.
fn one_file(bs: usize) -> Vol {
    let mut v = Vol::new(bs);
    v.dir(ROOT, &[(&latin("a"), 2)]);
    v.file(2, b"alpha");
    v
}

#[test]
fn built_volume_reads() {
    let v = one_file(2048);
    assert_eq!(names(&v.img, "/").unwrap(), ["a"]);
    assert_eq!(read(&v.img, "/a").unwrap(), b"alpha");
}

// Descriptor tags and names.

#[test]
fn a_damaged_tag_is_refused() {
    // Checksum, CRC-covered body and tag location, on each descriptor kind.
    for sector in [256, 32, 33, START, START + ROOT, START + 2] {
        for byte in [4usize, 20, 12] {
            let mut v = one_file(2048);
            v.img[sector as usize * 2048 + byte] ^= 1;
            assert!(
                read(&v.img, "/a").is_err(),
                "sector {sector} byte {byte} was accepted"
            );
        }
    }
}

#[test]
fn a_damaged_file_identifier_is_refused() {
    let mut v = Vol::new(2048);
    let mut d = fid(&latin("a"), 2, ROOT);
    d[38] = b'b';
    v.fe(ROOT, DIR, INLINE, d.len() as u64, &d);
    v.file(2, b"alpha");
    assert!(matches!(names(&v.img, "/"), Err(FoldError::Corrupt(_))));
}

#[test]
fn hostile_names_are_not_listed() {
    let mut v = Vol::new(2048);
    let bad: [&[u8]; 8] = [
        b"\x08..",
        b"\x08.",
        b"\x08a/b",
        b"\x08x\0y",
        b"\x08",
        b"",
        b"\x10\xd8\x00",
        b"\x07q",
    ];
    let mut entries: Vec<(&[u8], u32)> = bad.iter().map(|&n| (n, 2)).collect();
    entries.push((b"\x08good", 2));
    v.dir(ROOT, &entries);
    v.file(2, b"alpha");
    assert_eq!(names(&v.img, "/").unwrap(), ["good"]);
}

// Sizes the image claims.

const LONG: u16 = 1;

/// A long_ad of `len` bytes at partition block `lbn`.
fn long_ad(len: u32, lbn: u32) -> [u8; 16] {
    let mut a = [0u8; 16];
    put32(&mut a, 0, len);
    put32(&mut a, 4, lbn);
    a
}

#[test]
fn an_impossible_block_size_is_refused() {
    for lbs in [0u32, 1234, 8192, 1 << 30] {
        let mut v = one_file(2048);
        v.volume(lbs, &[type1()]);
        assert!(
            matches!(open(&v.img).err(), Some(FoldError::Unsupported(m)) if m.contains("block size")),
            "{lbs}"
        );
    }
}

#[test]
fn an_oversized_directory_is_refused_before_it_is_read() {
    let mut v = Vol::new(2048);
    let size = (64 << 20) + 1;
    v.fe(ROOT, DIR, LONG, size, &long_ad(2048, 3));
    assert!(matches!(
        names(&v.img, "/"),
        Err(FoldError::FileTooLarge { max, .. }) if max == 64 << 20
    ));
}

#[test]
fn a_directory_its_extents_do_not_cover_is_refused() {
    let entry = fid(&latin("a"), 2, 3);
    let mut unrecorded = long_ad(entry.len() as u32, 3);
    put32(&mut unrecorded, 0, entry.len() as u32 | 1 << 30);
    for (size, ad) in [
        (100_000, long_ad(entry.len() as u32, 3)),
        (entry.len() as u64, unrecorded),
    ] {
        let mut v = Vol::new(2048);
        v.fe(ROOT, DIR, LONG, size, &ad);
        v.put(3, &entry);
        v.file(2, b"alpha");
        assert!(matches!(names(&v.img, "/"), Err(FoldError::Corrupt(_))));
    }
}

// Block sizes and anchors.

#[test]
fn every_block_size_opens() {
    for bs in [512, 1024, 2048, 4096] {
        let v = one_file(bs);
        assert!(Udf::probe(&mut SliceSource::new(&v.img)).unwrap(), "{bs}");
        assert_eq!(read(&v.img, "/a").unwrap(), b"alpha", "{bs}");
    }
}

#[test]
fn a_backup_anchor_opens_the_volume() {
    for bs in [512, 2048] {
        for back in [256, 0] {
            let mut v = one_file(bs);
            v.img[256 * bs..257 * bs].fill(0);
            v.anchor(BLOCKS - 1 - back);
            assert!(Udf::probe(&mut SliceSource::new(&v.img)).unwrap());
            assert_eq!(read(&v.img, "/a").unwrap(), b"alpha", "{bs} N-{back}");
        }
    }
}

// Partition maps.

/// A Type 2 map naming its kind.
fn type2(ident: &str) -> Vec<u8> {
    let mut m = vec![0u8; 64];
    m[0] = 2;
    m[1] = 64;
    m[5..5 + ident.len()].copy_from_slice(ident.as_bytes());
    m
}

fn refusal(maps: &[Vec<u8>]) -> FoldError {
    let mut v = one_file(2048);
    v.volume(2048, maps);
    open(&v.img).err().expect("the volume opened")
}

#[test]
fn only_a_plain_physical_partition_is_read() {
    for (ident, word) in [
        ("*UDF Sparable Partition", "sparable"),
        ("*UDF Virtual Partition", "virtual"),
        ("*UDF Metadata Partition", "metadata"),
        ("*Something Else", "Type 2"),
    ] {
        for maps in [vec![type2(ident)], vec![type1(), type2(ident)]] {
            let e = refusal(&maps);
            assert!(
                matches!(e, FoldError::Unsupported(m) if m.contains(word)),
                "{ident}: {e:?}"
            );
        }
    }
    let e = refusal(&[type1(), type1()]);
    assert!(matches!(e, FoldError::Unsupported(_)), "{e:?}");
    assert!(matches!(refusal(&[]), FoldError::Corrupt(_)));
    // A map for a partition no Partition Descriptor describes.
    assert!(matches!(
        refusal(&[vec![1, 6, 1, 0, 7, 0]]),
        FoldError::Corrupt(_)
    ));
}

#[test]
fn a_reference_to_a_second_partition_is_refused() {
    let mut v = Vol::new(2048);
    let mut ad = long_ad(5, 3);
    put16(&mut ad, 8, 1);
    v.dir(ROOT, &[(&latin("a"), 2)]);
    v.fe(2, FILE, LONG, 5, &ad);
    assert!(matches!(read(&v.img, "/a"), Err(FoldError::Corrupt(_))));
}

// Allocation-extent continuation, and entries that can't be read.

/// An Allocation Extent Descriptor at `lbn` holding `ads`.
fn aed(v: &mut Vol, lbn: u32, ads: &[u8]) {
    let mut d = vec![0u8; 24 + ads.len()];
    put32(&mut d, 20, ads.len() as u32);
    d[24..].copy_from_slice(ads);
    seal(&mut d, 258, lbn);
    v.put(lbn, &d);
}

/// A long_ad that continues the list at `lbn`.
fn next(lbn: u32) -> [u8; 16] {
    let mut a = long_ad(2048, lbn);
    a[3] |= 0xC0;
    a
}

#[test]
fn a_continued_allocation_list_is_followed() {
    let mut v = Vol::new(2048);
    v.dir(ROOT, &[(&latin("a"), 2)]);
    for (lbn, byte) in [(3, b'x'), (4, b'y'), (5, b'z')] {
        v.put(lbn, &[byte; 2048]);
    }
    v.fe(
        2,
        FILE,
        LONG,
        3 * 2048,
        &[long_ad(2048, 3), next(10)].concat(),
    );
    aed(&mut v, 10, &[long_ad(2048, 4), next(11)].concat());
    aed(&mut v, 11, &long_ad(2048, 5));
    let got = read(&v.img, "/a").unwrap();
    assert_eq!(got, [[b'x'; 2048], [b'y'; 2048], [b'z'; 2048]].concat());
}

#[test]
fn a_looping_allocation_list_ends() {
    let mut v = Vol::new(2048);
    v.dir(ROOT, &[(&latin("a"), 2)]);
    v.fe(2, FILE, LONG, 4096, &next(10));
    aed(&mut v, 10, &next(10));
    assert!(matches!(read(&v.img, "/a"), Err(FoldError::Corrupt(_))));
}

#[test]
fn one_unreadable_child_does_not_fail_the_listing() {
    let mut v = Vol::new(2048);
    v.dir(ROOT, &[(&latin("bad"), 3), (&latin("good"), 2)]);
    v.file(2, b"alpha");
    assert_eq!(names(&v.img, "/").unwrap(), ["bad", "good"]);
    assert_eq!(read(&v.img, "/good").unwrap(), b"alpha");
    assert!(read(&v.img, "/bad").is_err());
}

// Cost of a lookup.

/// A source that counts its reads.
struct Counted<'a>(SliceSource<'a>, std::rc::Rc<std::cell::Cell<u32>>);

impl lamfold::BlockSource for Counted<'_> {
    fn len(&self) -> u64 {
        self.0.len()
    }

    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> Result<(), FoldError> {
        self.1.set(self.1.get() + 1);
        self.0.read_at(off, buf)
    }
}

#[test]
fn a_lookup_reads_only_the_entry_it_names() {
    let mut v = Vol::new(2048);
    let all: Vec<(Vec<u8>, u32)> = (0..20).map(|i| (latin(&format!("f{i}")), i + 2)).collect();
    let entries: Vec<(&[u8], u32)> = all.iter().map(|(n, l)| (&n[..], *l)).collect();
    v.dir(ROOT, &entries);
    for (_, lbn) in &all {
        v.file(*lbn, b"x");
    }
    let nov = NoVerifier;
    let mut cx = SubstrateCtx { verifier: &nov };
    let reads = std::rc::Rc::new(std::cell::Cell::new(0));
    let src = Counted(SliceSource::new(&v.img), reads.clone());
    let mut fs = Udf::open(src, &mut cx).unwrap();
    reads.set(0);
    assert!(fs.lookup(fs.root(), "f19", &mut cx).unwrap().is_some());
    // The directory's File Entry and the match's.
    assert_eq!(reads.get(), 2);
    assert!(fs.lookup(fs.root(), "none", &mut cx).unwrap().is_none());
}

// Symbolic links.

const SYMLINK: u8 = 12;

/// The target of a link whose path components are `data`.
fn link_target(data: &[u8]) -> Result<Vec<u8>, FoldError> {
    let mut v = Vol::new(2048);
    v.dir(ROOT, &[(&latin("l"), 2)]);
    v.fe(2, SYMLINK, INLINE, data.len() as u64, data);
    let nov = NoVerifier;
    let mut cx = SubstrateCtx { verifier: &nov };
    let mut fs = open(&v.img)?;
    let node = fs.lookup(fs.root(), "l", &mut cx)?.unwrap();
    Ok(fs.read_link(node, &mut cx)?.unwrap())
}

/// A path component (ECMA-167 4/14.16.1).
fn component(kind: u8, name: &[u8]) -> Vec<u8> {
    let mut c = vec![kind, name.len() as u8, 0, 0];
    c.extend_from_slice(name);
    c
}

#[test]
fn path_components_become_a_target() {
    let all = [
        component(2, b""),
        component(4, b""),
        component(3, b""),
        component(5, b"\x08a"),
        component(5, b"\x10\x65\xe5"),
    ]
    .concat();
    assert_eq!(link_target(&all).unwrap(), "/./../a/\u{65e5}".as_bytes());
    assert_eq!(link_target(&component(1, b"")).unwrap(), b"/");
}

#[test]
fn a_malformed_link_is_refused() {
    for bad in [
        component(5, b"\x08a/b"),
        component(5, b"\x08a\0"),
        component(5, b""),
        component(9, b""),
        component(5, b"\x08abc")[..5].to_vec(),
        vec![5, 0],
        Vec::new(),
    ] {
        assert!(
            matches!(link_target(&bad), Err(FoldError::Corrupt(_))),
            "{bad:?}"
        );
    }
}

#[test]
fn a_volume_can_move_between_threads() {
    fn send_and_sync<T: Send + Sync>() {}
    send_and_sync::<Udf<SliceSource<'static>>>();
}
