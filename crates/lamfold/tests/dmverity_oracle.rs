//! The dm-verity reader against hash trees that `veritysetup format`
//! (cryptsetup 2.7.5) built: the root hash it printed is the only trusted
//! input, and the hash image it wrote is the tree.
//!
//! `fixtures/gen-dmverity-oracle.py` writes `fixtures/dmverity/`. The data
//! images are made here, by `data_image`, which must stay in step with the
//! generator's function of the same name.
#![cfg(feature = "verify")]

use std::cell::Cell;
use std::rc::Rc;

use lamfold::{
    BlockSource, DmVerityParams, DmVeritySource, FoldError, HashAlgorithm, SliceSource,
    VerityDigest, DM_VERITY_SUPERBLOCK_LEN,
};

struct Fixture {
    name: String,
    algorithm: HashAlgorithm,
    version: u8,
    superblock_offset: Option<u64>,
    hash_start: u64,
    data_bs: u32,
    hash_bs: u32,
    blocks: u64,
    salt: Vec<u8>,
    root: VerityDigest,
}

impl Fixture {
    fn params(&self) -> DmVerityParams {
        DmVerityParams::new(self.algorithm, self.data_bs, self.hash_bs, self.blocks)
            .with_version(self.version)
            .with_salt(&self.salt)
            .with_hash_start(self.hash_start)
    }

    fn data(&self) -> Vec<u8> {
        data_image(self.blocks, self.data_bs as usize)
    }

    fn hash_image(&self) -> Vec<u8> {
        let packed =
            std::fs::read(format!("tests/fixtures/dmverity/{}.hash.zst", self.name)).unwrap();
        use ruzstd::io::Read as _;
        let mut dec = ruzstd::decoding::StreamingDecoder::new(&packed[..]).unwrap();
        let mut out = Vec::new();
        let mut chunk = vec![0u8; 1 << 16];
        loop {
            let n = dec.read(&mut chunk).unwrap();
            if n == 0 {
                break;
            }
            out.extend_from_slice(&chunk[..n]);
        }
        out
    }
}

fn data_image(blocks: u64, bs: usize) -> Vec<u8> {
    let mut img = Vec::with_capacity(blocks as usize * bs);
    for i in 0..blocks {
        if i % 5 == 3 {
            img.resize(img.len() + bs, 0);
            continue;
        }
        let mut x: u32 = (i as u32).wrapping_mul(2_654_435_761).wrapping_add(1);
        for _ in 0..bs {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            img.push(((x >> 16) & 0xff) as u8);
        }
    }
    img
}

fn unhex(hex: &str) -> Vec<u8> {
    if hex == "-" {
        return Vec::new();
    }
    (0..hex.len() / 2)
        .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap())
        .collect()
}

fn fixtures() -> Vec<Fixture> {
    let index = std::fs::read_to_string("tests/fixtures/dmverity/index.txt").unwrap();
    index
        .lines()
        .map(|line| {
            let f: Vec<&str> = line.split(' ').collect();
            let algorithm = HashAlgorithm::from_name(f[1].as_bytes()).unwrap();
            Fixture {
                name: f[0].to_string(),
                algorithm,
                version: f[2].parse().unwrap(),
                superblock_offset: (f[3] != "-").then(|| f[3].parse().unwrap()),
                hash_start: f[4].parse().unwrap(),
                data_bs: f[5].parse().unwrap(),
                hash_bs: f[6].parse().unwrap(),
                blocks: f[7].parse().unwrap(),
                salt: unhex(f[8]),
                root: VerityDigest::from_hex(algorithm, f[9]).unwrap(),
            }
        })
        .collect()
}

fn open<'a>(
    f: &Fixture,
    data: &'a [u8],
    hash: &'a [u8],
) -> Result<DmVeritySource<SliceSource<'a>, SliceSource<'a>>, FoldError> {
    DmVeritySource::open(
        SliceSource::new(data),
        SliceSource::new(hash),
        f.params(),
        f.root,
    )
}

fn is_verify_failure<T>(r: &Result<T, FoldError>) -> bool {
    matches!(r, Err(FoldError::VerifyFailed(_)))
}

#[test]
fn the_table_covers_what_it_claims() {
    let all = fixtures();
    assert!(all.len() > 100, "{} fixtures", all.len());
    for bs in [512, 1024, 4096, 65536] {
        assert!(all.iter().any(|f| f.data_bs == bs), "data block {bs}");
        assert!(all.iter().any(|f| f.hash_bs == bs), "hash block {bs}");
    }
    for alg in [HashAlgorithm::Sha256, HashAlgorithm::Sha512] {
        assert!(all.iter().any(|f| f.algorithm == alg));
    }
    assert!(all.iter().any(|f| f.version == 0));
    assert!(all.iter().any(|f| f.superblock_offset.is_none()));
    assert!(all
        .iter()
        .any(|f| f.superblock_offset.is_some_and(|o| o > 0)));
    assert!(all.iter().any(|f| f.salt.is_empty()));
    assert!(all.iter().any(|f| f.salt.len() == 256));
    assert!(all.iter().any(|f| f.blocks == 1));
}

#[test]
fn every_image_verifies_and_reads_back() {
    let mut deepest = 0;
    for f in fixtures() {
        let (data, hash) = (f.data(), f.hash_image());
        let mut src = open(&f, &data, &hash).unwrap();
        deepest = deepest.max(src.levels());
        src.verify_all()
            .unwrap_or_else(|e| panic!("{}: {e}", f.name));
        assert_eq!(src.len(), data.len() as u64, "{}", f.name);

        // A read across several blocks and a read inside one, each unaligned.
        let bs = f.data_bs as usize;
        let mut whole = vec![0u8; data.len()];
        src.read_at(0, &mut whole).unwrap();
        assert!(whole == data, "{}: read_at(0, all)", f.name);
        if data.len() > 3 {
            let start = bs / 2;
            let len = (data.len() - start).min(2 * bs + 5);
            let mut part = vec![0u8; len];
            src.read_at(start as u64, &mut part).unwrap();
            assert!(part == data[start..start + len], "{}: mid read", f.name);
        }
    }
    assert!(deepest >= 4, "no fixture has a tree of four levels");
}

#[test]
fn the_superblock_gives_the_same_parameters_as_the_index() {
    let mut checked = 0;
    for f in fixtures() {
        let Some(offset) = f.superblock_offset else {
            continue;
        };
        let hash = f.hash_image();
        let mut src = SliceSource::new(&hash);
        let got = DmVerityParams::from_superblock(&mut src, offset).unwrap();
        assert_eq!(got, f.params(), "{}", f.name);
        checked += 1;
    }
    assert!(checked > 50);
}

#[test]
fn a_flipped_bit_in_any_data_block_is_caught() {
    for f in fixtures().into_iter().filter(|f| f.blocks <= 600) {
        let hash = f.hash_image();
        let data = f.data();
        let bs = f.data_bs as usize;
        let picks = [0, f.blocks / 2, f.blocks - 1];
        for block in picks {
            let mut bad = data.clone();
            bad[block as usize * bs + bs / 2] ^= 0x10;
            let mut src = open(&f, &bad, &hash).unwrap();
            assert!(
                is_verify_failure(&src.verify_all()),
                "{} block {block}",
                f.name
            );
            // The block itself, and only blocks under the same leaf, fail.
            assert!(is_verify_failure(&src.verify_block(block)), "{}", f.name);
        }
    }
}

#[test]
fn a_flipped_bit_in_any_hash_block_of_the_tree_is_caught() {
    for f in fixtures().into_iter().filter(|f| f.blocks <= 600) {
        let data = f.data();
        let hash = f.hash_image();
        let hbs = f.hash_bs as usize;
        let first = f.hash_start as usize;
        // The tree's size from the geometry; a single data block has none.
        let tree_blocks = tree_blocks_for(&f) as usize;
        // Every block of a small tree, a spread of a large one.
        let blocks: Vec<usize> = if tree_blocks <= 24 {
            (0..tree_blocks).collect()
        } else {
            vec![0, 1, tree_blocks / 3, tree_blocks / 2, tree_blocks - 1]
        };
        for b in blocks {
            // First byte, a middle byte, and the last byte of the block (the
            // unused tail is ignored when an entry is read, but it's hashed into
            // the parent).
            for within in [0, hbs / 2, hbs - 1] {
                let mut bad = hash.clone();
                bad[(first + b) * hbs + within] ^= 0x01;
                let mut src = open(&f, &data, &bad).unwrap();
                assert!(
                    is_verify_failure(&src.verify_all()),
                    "{} hash block {b} byte {within}",
                    f.name
                );
            }
        }
    }
}

#[test]
fn a_wrong_root_hash_fails_every_block() {
    for f in fixtures().into_iter().take(40) {
        let (data, hash) = (f.data(), f.hash_image());
        let mut bytes = f.root.as_bytes().to_vec();
        for bit in [0usize, 7, bytes.len() * 8 - 1] {
            bytes[bit / 8] ^= 1 << (bit % 8);
            let root = VerityDigest::new(f.algorithm, &bytes).unwrap();
            bytes[bit / 8] ^= 1 << (bit % 8);
            let mut src = DmVeritySource::open(
                SliceSource::new(&data),
                SliceSource::new(&hash),
                f.params(),
                root,
            )
            .unwrap();
            assert!(
                is_verify_failure(&src.verify_block(0)),
                "{} bit {bit}",
                f.name
            );
        }
    }
}

#[test]
fn a_flipped_bit_in_the_superblock_is_caught_where_it_matters() {
    for f in fixtures() {
        let Some(offset) = f.superblock_offset else {
            continue;
        };
        let (data, hash) = (f.data(), f.hash_image());
        // Signature, version, algorithm name, both block sizes, the salt size,
        // and the salt. (The UUID, the padding and the hash type of an unsalted
        // tree don't feed any hash, and the kernel ignores them too.)
        let mut fields = vec![0usize, 8, 32, 64, 65, 68, 69, 80];
        if !f.salt.is_empty() {
            fields.extend([12, 88, 88 + f.salt.len() - 1]);
        }
        for field in fields {
            let mut bad = hash.clone();
            bad[offset as usize + field] ^= 0x01;
            let outcome = {
                let mut src = SliceSource::new(&bad);
                DmVerityParams::from_superblock(&mut src, offset).and_then(|p| {
                    DmVeritySource::open(
                        SliceSource::new(&data),
                        SliceSource::new(&bad),
                        p.with_hash_start(f.hash_start),
                        f.root,
                    )
                    .and_then(|mut s| s.verify_all())
                })
            };
            assert!(outcome.is_err(), "{} superblock byte {field}", f.name);
        }
    }
}

#[test]
fn a_forged_smaller_block_count_verifies_as_a_shorter_device() {
    // The root hash doesn't cover the block count, so shrinking it in the
    // superblock yields a verified, shorter view. The docs say to take the
    // count from the trusted place. Growing it fails: the blocks past the end
    // were never hashed.
    let f = fixtures()
        .into_iter()
        .find(|f| f.blocks == 3 && f.superblock_offset == Some(0))
        .unwrap();
    let (data, hash) = (f.data(), f.hash_image());
    let mut shrunk = f.params();
    shrunk.data_blocks = 2;
    let mut src = DmVeritySource::open(
        SliceSource::new(&data),
        SliceSource::new(&hash),
        shrunk,
        f.root,
    )
    .unwrap();
    src.verify_all().unwrap();
    let mut past = [0u8; 1];
    assert!(matches!(
        src.read_at(2 * f.data_bs as u64, &mut past),
        Err(FoldError::Io(_))
    ));
}

#[test]
fn truncated_sources_are_refused_at_open() {
    for f in fixtures().into_iter().filter(|f| f.blocks <= 600) {
        let (data, hash) = (f.data(), f.hash_image());
        for cut in [1, f.data_bs as usize, data.len() / 2] {
            let r = open(&f, &data[..data.len() - cut], &hash);
            assert!(
                matches!(r, Err(FoldError::Corrupt(_))),
                "{} data -{cut}",
                f.name
            );
        }
        for cut in [1, f.hash_bs as usize, hash.len() / 2] {
            let r = open(&f, &data, &hash[..hash.len().saturating_sub(cut)]);
            // The last hash block may be a short file when it's the one the
            // tree ends in; cutting any byte of the used part must fail.
            let used = match tree_blocks_for(&f) {
                0 => 0,
                n => (f.hash_start + n) as usize * f.hash_bs as usize,
            };
            if hash.len().saturating_sub(cut) < used {
                assert!(
                    matches!(r, Err(FoldError::Corrupt(_))),
                    "{} hash -{cut}",
                    f.name
                );
            }
        }
        // Extra bytes after the device are fine and unreadable.
        let mut longer = data.clone();
        longer.extend_from_slice(&[0xee; 777]);
        let mut src = open(&f, &longer, &hash).unwrap();
        assert_eq!(src.len(), data.len() as u64);
        src.verify_all().unwrap();
    }
}

/// The blocks of the tree, from the geometry: the sum of each level's blocks.
fn tree_blocks_for(f: &Fixture) -> u64 {
    let stride = f.algorithm.digest_len() as u64;
    let fanout = f.hash_bs as u64 / stride;
    let (mut n, mut total) = (f.blocks, 0);
    while n > 1 {
        n = n.div_ceil(fanout);
        total += n;
    }
    total
}

#[test]
fn a_reader_hashes_each_hash_block_once_while_reading_in_order() {
    struct Counting<'a> {
        inner: SliceSource<'a>,
        reads: Rc<Cell<usize>>,
    }
    impl BlockSource for Counting<'_> {
        fn len(&self) -> u64 {
            self.inner.len()
        }
        fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), FoldError> {
            self.reads.set(self.reads.get() + 1);
            self.inner.read_at(offset, buf)
        }
    }
    let f = fixtures()
        .into_iter()
        .filter(|f| f.blocks > 200 && f.superblock_offset.is_some())
        .max_by_key(|f| f.blocks)
        .unwrap();
    let (data, hash) = (f.data(), f.hash_image());
    let reads = Rc::new(Cell::new(0));
    let mut src = DmVeritySource::open(
        SliceSource::new(&data),
        Counting {
            inner: SliceSource::new(&hash),
            reads: reads.clone(),
        },
        f.params(),
        f.root,
    )
    .unwrap();
    src.verify_all().unwrap();
    // One read per hash block of the tree, not one per level per data block.
    assert_eq!(reads.get() as u64, tree_blocks_for(&f), "{}", f.name);
    assert!(reads.get() < f.blocks as usize);
}

#[test]
fn read_at_edges() {
    let f = fixtures()
        .into_iter()
        .find(|f| f.data_bs == 4096 && f.blocks == 3 && f.superblock_offset.is_some())
        .unwrap();
    let (data, hash) = (f.data(), f.hash_image());
    let mut src = open(&f, &data, &hash).unwrap();
    let len = src.len();
    src.read_at(0, &mut []).unwrap();
    src.read_at(len, &mut []).unwrap();
    let mut one = [0u8; 1];
    src.read_at(len - 1, &mut one).unwrap();
    assert_eq!(one[0], *data.last().unwrap());
    assert!(matches!(src.read_at(len, &mut one), Err(FoldError::Io(_))));
    assert!(matches!(
        src.read_at(u64::MAX, &mut one),
        Err(FoldError::Io(_))
    ));
    assert!(matches!(
        src.read_at(len - 1, &mut [0u8; 2]),
        Err(FoldError::Io(_))
    ));
    assert!(matches!(
        src.verify_block(3),
        Err(FoldError::VerifyFailed(_))
    ));
}

fn good_params() -> DmVerityParams {
    DmVerityParams::new(HashAlgorithm::Sha256, 4096, 4096, 1)
}

/// `good_params` with one thing changed.
fn params_with(edit: impl FnOnce(&mut DmVerityParams)) -> DmVerityParams {
    let mut p = good_params();
    edit(&mut p);
    p
}

#[test]
fn the_constructor_fills_each_field_from_its_own_argument() {
    let p = DmVerityParams::new(HashAlgorithm::Sha512, 512, 1024, 7);
    assert_eq!(p.algorithm, HashAlgorithm::Sha512);
    assert_eq!(p.version, 1);
    assert_eq!(p.data_block_size, 512);
    assert_eq!(p.hash_block_size, 1024);
    assert_eq!(p.data_blocks, 7);
    assert!(p.salt.is_empty());
    assert_eq!(p.hash_start, 0);

    let changed = p
        .clone()
        .with_version(0)
        .with_salt(b"salt")
        .with_hash_start(9);
    assert_eq!(changed.version, 0);
    assert_eq!(changed.salt, b"salt");
    assert_eq!(changed.hash_start, 9);
    assert_eq!(changed.data_blocks, p.data_blocks);
}

#[test]
fn the_constructor_matches_what_a_superblock_parses_to() {
    let parsed = DmVerityParams::parse_superblock(&superblock(|_| {}), 0).unwrap();
    let built = DmVerityParams::new(HashAlgorithm::Sha256, 4096, 4096, 7).with_hash_start(1);
    assert_eq!(parsed, built);
}

fn open_empty(p: DmVerityParams, root: VerityDigest) -> Result<(), FoldError> {
    let (data, hash) = (vec![0u8; 1 << 20], vec![0u8; 1 << 20]);
    DmVeritySource::open(SliceSource::new(&data), SliceSource::new(&hash), p, root).map(|_| ())
}

#[test]
fn bad_parameters_are_errors_not_panics() {
    let root = VerityDigest::new(HashAlgorithm::Sha256, &[0u8; 32]).unwrap();
    open_empty(good_params(), root).unwrap();
    for bs in [
        0u32,
        1,
        256,
        511,
        513,
        3000,
        4095,
        4097,
        131_072,
        1 << 31,
        u32::MAX,
    ] {
        for p in [
            params_with(|p| p.data_block_size = bs),
            params_with(|p| p.hash_block_size = bs),
        ] {
            assert!(
                matches!(open_empty(p, root), Err(FoldError::Unsupported(_))),
                "block size {bs}"
            );
        }
    }
    for bs in [512u32, 1024, 2048, 8192, 16384, 32768, 65536] {
        open_empty(params_with(|p| p.data_block_size = bs), root).unwrap();
        open_empty(params_with(|p| p.hash_block_size = bs), root).unwrap();
    }
    let long_salt = good_params().with_salt(&[1; 257]);
    assert!(matches!(
        open_empty(long_salt, root),
        Err(FoldError::Unsupported(_))
    ));
    open_empty(good_params().with_salt(&[1; 256]), root).unwrap();
    let version = good_params().with_version(2);
    assert!(matches!(
        open_empty(version, root),
        Err(FoldError::Unsupported(_))
    ));
    let none = params_with(|p| p.data_blocks = 0);
    assert!(matches!(open_empty(none, root), Err(FoldError::Corrupt(_))));
    let other = VerityDigest::new(HashAlgorithm::Sha512, &[0u8; 64]).unwrap();
    assert!(matches!(
        open_empty(good_params(), other),
        Err(FoldError::Unsupported(_))
    ));
}

#[test]
fn absurd_geometry_is_refused_without_work() {
    let root = VerityDigest::new(HashAlgorithm::Sha512, &[0u8; 64]).unwrap();
    for blocks in [1u64 << 40, 1 << 62, 1 << 63, u64::MAX - 1, u64::MAX] {
        let p = DmVerityParams::new(HashAlgorithm::Sha512, 512, 512, blocks);
        assert!(
            matches!(open_empty(p, root), Err(FoldError::Corrupt(_))),
            "{blocks}"
        );
    }
    for start in [u64::MAX, u64::MAX / 512, 1 << 60] {
        let p = params_with(|p| {
            p.hash_start = start;
            p.data_blocks = 2;
        });
        let root = VerityDigest::new(HashAlgorithm::Sha256, &[0u8; 32]).unwrap();
        assert!(
            matches!(open_empty(p, root), Err(FoldError::Corrupt(_))),
            "start {start}"
        );
    }
}

fn superblock(edit: impl FnOnce(&mut [u8; DM_VERITY_SUPERBLOCK_LEN])) -> [u8; 512] {
    let mut sb = [0u8; 512];
    sb[..8].copy_from_slice(b"verity\0\0");
    sb[8..12].copy_from_slice(&1u32.to_le_bytes());
    sb[12..16].copy_from_slice(&1u32.to_le_bytes());
    sb[32..38].copy_from_slice(b"sha256");
    sb[64..68].copy_from_slice(&4096u32.to_le_bytes());
    sb[68..72].copy_from_slice(&4096u32.to_le_bytes());
    sb[72..80].copy_from_slice(&7u64.to_le_bytes());
    edit(&mut sb);
    sb
}

#[test]
fn superblock_parsing_refuses_what_it_should() {
    let ok = DmVerityParams::parse_superblock(&superblock(|_| {}), 0).unwrap();
    assert_eq!((ok.data_blocks, ok.hash_start), (7, 1));
    assert_eq!(
        DmVerityParams::parse_superblock(&superblock(|_| {}), 4096)
            .unwrap()
            .hash_start,
        2
    );
    assert_eq!(
        DmVerityParams::parse_superblock(&superblock(|_| {}), 3585)
            .unwrap()
            .hash_start,
        2
    );

    let corrupt = |edit: fn(&mut [u8; 512])| {
        matches!(
            DmVerityParams::parse_superblock(&superblock(edit), 0),
            Err(FoldError::Corrupt(_))
        )
    };
    let unsupported = |edit: fn(&mut [u8; 512])| {
        matches!(
            DmVerityParams::parse_superblock(&superblock(edit), 0),
            Err(FoldError::Unsupported(_))
        )
    };
    assert!(corrupt(|sb| sb[0] = b'V'));
    assert!(corrupt(|sb| sb[7] = 1));
    assert!(unsupported(|sb| sb[8] = 2));
    assert!(unsupported(|sb| sb[12] = 2));
    assert!(unsupported(|sb| sb[32..38].copy_from_slice(b"sha1\0\0")));
    assert!(unsupported(|sb| sb[32..38].copy_from_slice(b"sha384")));
    assert!(unsupported(|sb| sb[32..38].copy_from_slice(b"SHA256")));
    assert!(unsupported(
        |sb| sb[64..68].copy_from_slice(&256u32.to_le_bytes())
    ));
    assert!(unsupported(
        |sb| sb[68..72].copy_from_slice(&0u32.to_le_bytes())
    ));
    assert!(corrupt(|sb| sb[72..80].copy_from_slice(&0u64.to_le_bytes())));
    assert!(corrupt(
        |sb| sb[80..82].copy_from_slice(&257u16.to_le_bytes())
    ));
    assert!(DmVerityParams::parse_superblock(&[0u8; 511], 0).is_err());
    assert!(DmVerityParams::parse_superblock(&[], 0).is_err());
    assert!(DmVerityParams::parse_superblock(&superblock(|_| {}), u64::MAX).is_err());
    // A 256-byte salt is the most the field holds.
    let full = superblock(|sb| {
        sb[80..82].copy_from_slice(&256u16.to_le_bytes());
        sb[88..344].fill(9);
    });
    assert_eq!(
        DmVerityParams::parse_superblock(&full, 0).unwrap().salt,
        vec![9u8; 256]
    );

    // Reading it from a source too short is an I/O error, not a panic.
    let mut tiny = SliceSource::new(&[0u8; 100]);
    assert!(DmVerityParams::from_superblock(&mut tiny, 0).is_err());
}

#[test]
fn the_parser_survives_every_truncation_and_byte_flip() {
    let sb = superblock(|_| {});
    for len in 0..=512 {
        let _ = DmVerityParams::parse_superblock(&sb[..len], 0);
    }
    for at in 0..512 {
        for flip in [0x01u8, 0x80, 0xff] {
            let mut bad = sb;
            bad[at] ^= flip;
            let _ = DmVerityParams::parse_superblock(&bad, 0);
        }
    }
}
