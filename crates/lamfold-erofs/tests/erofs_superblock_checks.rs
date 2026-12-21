//! The superblock checksum and the LZMA dictionary cap, both checked at open.
//!
//! Fixtures are real `mkfs.erofs` images, which set `feature_compat` bit 0 and
//! carry a CRC-32C of the superblock block, patched here one byte at a time.

#[macro_use]
#[path = "support/fixture.rs"]
mod fixture;

use lamfold::{BlockCache, FoldError, FoldFrontend, NoVerifier, SliceSource, SubstrateCtx};
use lamfold_erofs::Erofs;

const SUPER: usize = 1024;

fn open(img: &[u8]) -> Result<(), FoldError> {
    let mut cache = BlockCache::new(0);
    let nov = NoVerifier;
    let mut cx = SubstrateCtx {
        cache: &mut cache,
        verifier: &nov,
    };
    Erofs::open(SliceSource::new(img), &mut cx).map(|_| ())
}

fn lz4_image() -> Vec<u8> {
    fixture!("comp_lz4.erofs").to_vec()
}

#[test]
fn a_real_image_with_a_checksum_opens() {
    let img = lz4_image();
    assert_eq!(img[SUPER + 8] & 1, 1, "the fixture carries SB_CHKSUM");
    open(&img).unwrap();
}

#[test]
fn a_changed_volume_name_is_a_checksum_mismatch() {
    let mut img = lz4_image();
    img[SUPER + 64] ^= 0x01;
    assert!(matches!(open(&img), Err(FoldError::Corrupt(m)) if m.contains("checksum")));
}

#[test]
fn a_change_after_the_superblock_in_its_block_is_caught_too() {
    let mut img = lz4_image();
    img[SUPER + 2000] ^= 0x80;
    assert!(matches!(open(&img), Err(FoldError::Corrupt(m)) if m.contains("checksum")));
}

#[test]
fn a_changed_checksum_field_is_a_mismatch() {
    let mut img = lz4_image();
    img[SUPER + 4] ^= 0xff;
    assert!(matches!(open(&img), Err(FoldError::Corrupt(m)) if m.contains("checksum")));
}

#[test]
fn without_the_flag_the_checksum_is_not_looked_at() {
    let mut img = lz4_image();
    img[SUPER + 8] &= !1;
    img[SUPER + 64] ^= 0x01;
    img[SUPER + 4] ^= 0xff;
    open(&img).unwrap();
}

#[cfg(feature = "lzma")]
#[test]
fn an_lzma_dictionary_above_the_format_cap_is_corrupt() {
    // comp_lzma.erofs has no extension slots, so the config blob starts right
    // after the 128-byte superblock: a u16 length, then the u32 dictionary size.
    let mut img = fixture!("comp_lzma.erofs").to_vec();
    let at = SUPER + 128 + 2;
    let dict = u32::from_le_bytes(img[at..at + 4].try_into().unwrap());
    assert!(dict <= 8 << 20, "fixture dictionary {dict}");
    open(&img).unwrap();
    // Without the checksum flag, so the patch is seen by the cap and not by the CRC.
    img[SUPER + 8] &= !1;
    img[at..at + 4].copy_from_slice(&((8u32 << 20) + 1).to_le_bytes());
    assert!(matches!(open(&img), Err(FoldError::Corrupt(m)) if m.contains("lzma dictionary")));
    img[at..at + 4].copy_from_slice(&(8u32 << 20).to_le_bytes());
    open(&img).unwrap();
}
