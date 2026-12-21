//! Dictionaries, frame checks and table indices.

mod common;

use common::*;
use lamfold::FoldError;

#[cfg(any(feature = "xz", feature = "zstd"))]
fn unhex(s: &str) -> Vec<u8> {
    (0..s.len() / 2)
        .map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap())
        .collect()
}

#[cfg(any(feature = "xz", feature = "zstd"))]
fn content() -> Vec<u8> {
    (0..BS as usize).map(|i| i as u8).collect()
}

/// A one-file image whose data block is `stored`, compressed with compressor
/// `id`. `options` is the compressor options block, if the image has one.
#[cfg(any(feature = "xz", feature = "zstd"))]
fn compressed(id: u16, stored: &[u8], options: Option<(u32, u32)>) -> Vec<u8> {
    let mut img = Image::new();
    if let Some((dictionary, filters)) = options {
        let mut block = 0x8008u16.to_le_bytes().to_vec();
        block.extend(dictionary.to_le_bytes());
        block.extend(filters.to_le_bytes());
        img.data(&block);
    }
    let at = img.data(stored);
    let file = img.file_inode(BS, at, (NO_FRAG, 0), &[stored.len() as u32]);
    let root = img.dir(&[entry("f", file, FILE)]);
    let mut img = img.finish(root);
    img[20..22].copy_from_slice(&id.to_le_bytes());
    if options.is_some() {
        img[24..26].copy_from_slice(&0x400u16.to_le_bytes());
    }
    img
}

fn read(img: &[u8]) -> lamfold::Result<Vec<u8>> {
    let mut fs = open(img)?;
    with_cx(|cx| lamfold::read_path(&mut fs, cx, "f"))
}

/// The first 4,096 bytes of the byte values in order, as an xz stream that
/// declares an 8 KiB dictionary.
#[cfg(feature = "xz")]
const XZ_8K: &str = "\
    fd377a585a0000016922de360200210102000000bcef9e7ce00fff01015d00000052500a84f99bb2\
    8021a969d627e03e065a5f048d53d404ba39570509c15524de9db871593160a19ff96f4973f2c8ea\
    8cba1a8b29692180fe338366af466dec9e898a0b83f03c0e898e3fed5fe79e90d91cff32f4b2e039\
    51b2d21415b4c571badb06e3799a9fbb38c1b000ac930baa0619031208155b9bc848f0322efe2da0\
    87c8f0a4e0d251eb8d675692b24d84c5f18631df6a625bc2792dd9f73c73ba747407d83ca9562224\
    a166f85a845f3067d2f64b492e7f20ebdbf8100e947877c73f6befb4cd95e26ff6446e06cf0b821a\
    cbdb7af0578d98ff90c03ee6c1124175ee032896eb13fba728ccaf32bba40e25f258b0ded8561c66\
    f0e21b355d8e9f5c00000000822091a20001990280200000ed30e8563e300d8b020000000001595a\
";

#[cfg(feature = "xz")]
#[test]
fn an_xz_stream_may_not_want_more_dictionary_than_a_block() {
    let small = unhex(XZ_8K);
    assert_eq!(read(&compressed(4, &small, None)).unwrap(), content());
    // The same stream with a block header that declares 1 MiB.
    let mut large = small;
    large[12..24].copy_from_slice(&unhex("0200210110000000a8708e86"));
    let got = read(&compressed(4, &large, None));
    assert!(matches!(got, Err(FoldError::Decompress(_))), "{got:?}");
}

#[cfg(feature = "xz")]
#[test]
fn the_stated_dictionary_is_checked() {
    let stored = unhex(XZ_8K);
    for good in [4096, 6144, 8192] {
        assert!(
            open(&compressed(4, &stored, Some((good, 1)))).is_ok(),
            "{good}"
        );
    }
    for bad in [0, 1000, 5000, 16384, u32::MAX] {
        let got = open(&compressed(4, &stored, Some((bad, 0)))).err();
        assert!(matches!(got, Some(FoldError::Corrupt(_))), "{bad}: {got:?}");
    }
}

#[cfg(feature = "zstd")]
#[test]
fn a_zstd_block_with_a_wrong_checksum_is_refused() {
    let mut stored = unhex(
        "\
    28b52ffd04685508000410000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c\
    1d1e1f202122232425262728292a2b2c2d2e2f303132333435363738393a3b3c3d3e3f4041424344\
    45464748494a4b4c4d4e4f505152535455565758595a5b5c5d5e5f606162636465666768696a6b6c\
    6d6e6f707172737475767778797a7b7c7d7e7f808182838485868788898a8b8c8d8e8f9091929394\
    95969798999a9b9c9d9e9fa0a1a2a3a4a5a6a7a8a9aaabacadaeafb0b1b2b3b4b5b6b7b8b9babbbc\
    bdbebfc0c1c2c3c4c5c6c7c8c9cacbcccdcecfd0d1d2d3d4d5d6d7d8d9dadbdcdddedfe0e1e2e3e4\
    e5e6e7e8e9eaebecedeeeff0f1f2f3f4f5f6f7f8f9fafbfcfdfeff010000fd1ef0d714a4f66a18\
",
    );
    assert_eq!(read(&compressed(6, &stored, None)).unwrap(), content());
    *stored.last_mut().unwrap() ^= 1;
    let got = read(&compressed(6, &stored, None));
    assert!(
        matches!(got, Err(FoldError::Corrupt(_) | FoldError::Decompress(_))),
        "{got:?}"
    );
}

#[test]
fn a_fragment_index_is_below_the_fragment_count() {
    let mut img = Image::new();
    img.fragment(b"one");
    let second = img.fragment(b"two");
    let tail = img.file_inode(3, 0, (second, 0), &[]);
    let root = img.dir(&[entry("f", tail, FILE)]);
    let mut img = img.finish(root);
    assert_eq!(read(&img).unwrap(), b"two");
    img[16..20].copy_from_slice(&1u32.to_le_bytes());
    let got = read(&img);
    assert!(matches!(got, Err(FoldError::Corrupt(_))), "{got:?}");
}

#[test]
fn an_owner_index_is_below_the_id_count() {
    for field in [4usize, 6] {
        let mut img = Image::new();
        let mut inode = 2u16.to_le_bytes().to_vec();
        inode.extend([0u8; 30]);
        inode[field] = 5;
        inode[20..24].copy_from_slice(&NO_FRAG.to_le_bytes());
        let file = img.inode(&inode);
        let root = img.dir(&[entry("f", file, FILE)]);
        let img = img.finish(root);
        let mut fs = open(&img).unwrap();
        let got = with_cx(|cx| lamfold::metadata_path(&mut fs, cx, "f"));
        assert!(
            matches!(got, Err(FoldError::Corrupt(_))),
            "{field}: {got:?}"
        );
    }
}

/// A block's size word is its stored length with one flag, bit 24. Any higher
/// bit is part of the length, so it states more than a block can hold.
#[test]
fn a_size_word_is_all_length_but_for_the_stored_flag() {
    for high in [1u32 << 25, 1 << 31] {
        let mut img = Image::new();
        let at = img.data(b"abc");
        let file = img.file_inode(3, at, (NO_FRAG, 0), &[high | STORED | 3]);
        let root = img.dir(&[entry("f", file, FILE)]);
        let got = read(&img.finish(root));
        assert!(matches!(got, Err(FoldError::Corrupt(_))), "{got:?}");
    }
}
