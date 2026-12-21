//! What a directory entry's name may be. The builders are in
//! `fixtures/craft-hostile.py` (`names-fixtures`).

use lamfold::{BlockCache, FoldError, FoldFrontend, NoVerifier, SliceSource, SubstrateCtx};
use lamfold_erofs::Erofs;

fn list(img: &'static [u8]) -> Result<Vec<String>, FoldError> {
    let mut cache = BlockCache::new(0);
    let nov = NoVerifier;
    let mut cx = SubstrateCtx {
        cache: &mut cache,
        verifier: &nov,
    };
    let mut fs = Erofs::open(SliceSource::new(img), &mut cx)?;
    let root = fs.root();
    Ok(fs
        .read_dir(root, &mut cx)?
        .into_iter()
        .map(|e| e.name)
        .collect())
}

/// A name is as long as the distance to the next name, so a NUL inside one that
/// isn't the block's last is not padding. It used to cut the name at the NUL,
/// listing `x\0y` as a second `x`.
#[test]
fn a_nul_inside_a_name_is_corrupt() {
    let r = list(include_bytes!("fixtures/names_nul.erofs"));
    assert!(matches!(r, Err(FoldError::Corrupt(_))), "{r:?}");
}

/// A slash can't be part of a name: The entry could be listed but never reached
/// by a path.
#[test]
fn a_slash_inside_a_name_is_corrupt() {
    let r = list(include_bytes!("fixtures/names_slash.erofs"));
    assert!(matches!(r, Err(FoldError::Corrupt(_))), "{r:?}");
}

/// Bytes that aren't UTF-8 are listed with U+FFFD in their place, and the zero
/// padding after the block's last name is not part of it.
#[test]
fn names_that_are_not_utf8_list_with_replacement_characters() {
    let r = list(include_bytes!("fixtures/names_bytes.erofs")).unwrap();
    assert_eq!(r, ["ok", "\u{fffd}\u{fffd}", "last"]);
}

/// Superblock byte 90 (`dirblkbits`) is declared and never used by erofs-utils
/// 1.9.4 or by mkfs, which writes zero; directory blocks are one block long. An
/// image that sets it reads as it does with it clear.
#[test]
fn dirblkbits_does_not_change_how_directories_read() {
    let r = list(include_bytes!("fixtures/dirblkbits_set.erofs")).unwrap();
    assert_eq!(r, ["a", "b"]);
}

/// Superblock bytes 84 and 85 are the bitmap of compression algorithms only
/// when COMPR_CFGS is set; without it they are `lz4_max_distance`, which mkfs
/// writes as 0xffff for large blocks, and what follows the superblock isn't a
/// config. The reader took bit 1 of that distance for LZMA and refused a plain
/// LZ4 volume at open because the bytes after the superblock read as an 8 MiB
/// dictionary cap violation.
#[test]
fn lz4_max_distance_is_not_a_bitmap_of_algorithms() {
    let r = list(include_bytes!("fixtures/lz4_distance.erofs")).unwrap();
    assert_eq!(r, ["a"]);
}
