//! The limits a caller can set, and that the caches don't change what is read.

mod common;

use common::*;
use lamfold::{FoldError, FoldFrontend};
use lamfold_squash::ReadPolicy;

fn sample() -> (Vec<u8>, Vec<u8>) {
    let content: Vec<u8> = (0..5 * BS as usize + 9).map(|i| (i % 253) as u8).collect();
    let mut img = Image::new();
    let file = img.file(&content);
    let other = img.file(&content[..100]);
    let root = img.dir(&[entry("a", file, FILE), entry("b", other, FILE)]);
    (img.finish(root), content)
}

#[test]
fn empty_caches_read_the_same_bytes() {
    let (img, content) = sample();
    let mut fs = open(&img).unwrap();
    fs.set_read_policy(
        ReadPolicy::default()
            .with_metadata_cache_bytes(0)
            .with_data_cache_bytes(0)
            .with_fragment_cache_bytes(0),
    );
    assert_eq!(fs.read_policy().data_cache_bytes, 0);
    with_cx(|cx| {
        let root = fs.root();
        let a = fs.lookup(root, "a", cx).unwrap().unwrap();
        let mut out = vec![0u8; content.len()];
        for (i, piece) in out.chunks_mut(1000).enumerate() {
            let at = i as u64 * 1000;
            assert_eq!(fs.read_at(a, at, piece, cx).unwrap(), piece.len());
        }
        assert_eq!(out, content);
    });
}

#[test]
fn limits_refuse_what_is_over_them() {
    let (img, _) = sample();
    let mut fs = open(&img).unwrap();
    with_cx(|cx| {
        let root = fs.root();
        let a = fs.lookup(root, "a", cx).unwrap().unwrap();
        fs.set_read_policy(ReadPolicy::default().with_max_file_blocks(2));
        let got = fs.read_at(a, 0, &mut [0u8; 8], cx);
        assert!(
            matches!(got, Err(FoldError::FileTooLarge { .. })),
            "{got:?}"
        );
        assert!(fs.metadata(a, cx).is_ok());

        fs.set_read_policy(ReadPolicy::default().with_max_dir_entries(1));
        let got = fs.read_dir(root, cx);
        assert!(
            matches!(got, Err(FoldError::FileTooLarge { .. })),
            "{got:?}"
        );
    });
}
