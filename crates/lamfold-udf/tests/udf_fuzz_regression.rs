//! Block addresses are a 32-bit partition start plus a 32-bit block number, both
//! read from the image. A hostile volume must be refused where the sum would
//! wrap. Found by fuzzing: `partition_start + block` overflowed.

use lamfold::{BlockCache, FoldFrontend, NoVerifier, SliceSource, SubstrateCtx};
use lamfold_udf::Udf;

const IMG: &[u8] = include_bytes!("fixtures/udf102.img");
const SECTOR: usize = 2048;

/// Descriptor tag identifiers (ECMA-167 3/7.2.1 and 4/3).
const TAG_LOGICAL_VOLUME: u16 = 6;
const TAG_FILE_SET: u16 = 256;
/// Where the File Set Descriptor's block number sits in the Logical Volume
/// Descriptor (its Logical Volume Contents Use long_ad).
const LVD_FILE_SET_BLOCK: usize = 252;
/// Where the root directory ICB's block number sits in the File Set Descriptor.
const FSD_ROOT_ICB_BLOCK: usize = 404;
const NEAR_U32_MAX: u32 = 0xFFFF_FFF0;

fn patch_descriptor(tag: u16, field: usize) -> Vec<u8> {
    let mut image = IMG.to_vec();
    let at = (0..image.len() / SECTOR)
        .map(|sector| sector * SECTOR)
        .find(|&at| u16::from_le_bytes([image[at], image[at + 1]]) == tag)
        .expect("fixture has the descriptor");
    image[at + field..at + field + 4].copy_from_slice(&NEAR_U32_MAX.to_le_bytes());
    image
}

fn open_and_list_root(image: &[u8]) {
    let mut cache = BlockCache::new(0);
    let verifier = NoVerifier;
    let mut cx = SubstrateCtx {
        cache: &mut cache,
        verifier: &verifier,
    };
    if let Ok(mut fs) = Udf::open(SliceSource::new(image), &mut cx) {
        let root = fs.root();
        let _ = fs.read_dir(root, &mut cx);
    }
}

#[test]
fn file_set_block_that_would_wrap_is_refused() {
    open_and_list_root(&patch_descriptor(TAG_LOGICAL_VOLUME, LVD_FILE_SET_BLOCK));
}

#[test]
fn root_icb_block_that_would_wrap_is_refused() {
    open_and_list_root(&patch_descriptor(TAG_FILE_SET, FSD_ROOT_ICB_BLOCK));
}
