//! Hole pclusters of the legacy (full) index: A HEAD entry with bit 14 set
//! (`Z_EROFS_LI_HOLE`, `erofs_fs.h` of Linux 7.2: "This pcluster can also be
//! regarded as a HOLE"). No released mkfs writes one, so every image here is
//! SPEC-CONSISTENT, NOT TOOL-VERIFIED: One is a real mkfs image with the bit set
//! by hand (`fixtures/regenerate-chunks.sh`), the others are built by
//! `support/image_builder.rs`. The reader treats the pcluster's logical range as
//! zeros and reads nothing for it; the header says no more than that.

#[macro_use]
#[path = "support/fixture.rs"]
mod fixture;
#[path = "support/image_builder.rs"]
mod image_builder;

use image_builder::{lcluster_entry, Builder};
use lamfold::{read_path, BlockCache, FoldFrontend, NoVerifier, SliceSource, SubstrateCtx};
use lamfold_erofs::Erofs;

const HOLE: u16 = 1 << 14;

fn with_cx<R>(f: impl FnOnce(&mut SubstrateCtx<'_>) -> R) -> R {
    let mut cache = BlockCache::new(0);
    let nov = NoVerifier;
    let mut cx = SubstrateCtx {
        cache: &mut cache,
        verifier: &nov,
    };
    f(&mut cx)
}

fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(13).wrapping_add(seed))
        .collect()
}

/// Three lclusters: PLAIN data, a hole, PLAIN data. With `long`, the hole is a
/// HEAD1 followed by a NONHEAD, two lclusters long.
fn volume(long: bool) -> (Vec<u8>, Vec<u8>) {
    let mut b = Builder::new(12, 1, 0, Vec::new());
    let (a, c) = (pattern(4096, 1), pattern(4096, 3));
    let blk_a = b.data_blocks(&a) as u16;
    let blk_c = b.data_blocks(&c) as u16;
    let mut records = Vec::new();
    records.extend(lcluster_entry(0, 0, 0, [blk_a, 0]));
    let mut want = a;
    if long {
        records.extend(lcluster_entry(1, HOLE, 0, [0xdead, 0xbeef]));
        records.extend(lcluster_entry(2, 0, 4096, [1, 1]));
        want.extend(vec![0; 8192]);
    } else {
        records.extend(lcluster_entry(0, HOLE, 0, [0xdead, 0xbeef]));
        want.extend(vec![0; 4096]);
    }
    records.extend(lcluster_entry(0, 0, 0, [blk_c, 0]));
    want.extend(c);
    let size = want.len() as u64;
    let f = b.full_index_file(size, 0, &records);
    let root = b.directory(None, &[("f", f, 1)]);
    b.root_nid = root;
    (b.finish(), want)
}

#[test]
fn spec_consistent_a_hole_head_reads_as_zeros() {
    for long in [false, true] {
        let (img, want) = volume(long);
        with_cx(|cx| {
            let mut fs = Erofs::open(SliceSource::new(&img), cx).unwrap();
            assert_eq!(read_path(&mut fs, cx, "/f").unwrap(), want, "long={long}");
        });
    }
}
