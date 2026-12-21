//! A volume `mkudffs` made with 512-byte blocks and the kernel populated; see
//! `fixtures/regenerate-udf201-bs512.sh` for its contents.

use lamfold::{FoldError, FoldFrontend, NoVerifier, SliceSource, SubstrateCtx};
use lamfold_udf::Udf;

const IMG: &[u8] = include_bytes!("fixtures/udf201-bs512.img");

fn read(path: &str) -> Result<Vec<u8>, FoldError> {
    let nov = NoVerifier;
    let mut cx = SubstrateCtx { verifier: &nov };
    let mut fs = Udf::open(SliceSource::new(IMG), &mut cx)?;
    lamfold::read_path(&mut fs, &mut cx, path)
}

#[test]
fn reads_512_byte_blocks() {
    assert!(Udf::probe(&mut SliceSource::new(IMG)).unwrap());
    assert_eq!(read("/readme.txt").unwrap(), b"udf 512 root file\n");
    assert_eq!(read("/sub/inner.txt").unwrap(), b"udf 512 nested file\n");
}

#[test]
fn follows_the_kernel_s_continued_allocation_lists() {
    for (path, flip) in [("/frag/a", 0u8), ("/frag/b", 0xFF)] {
        let want: Vec<u8> = (0..60 * 512usize)
            .map(|i| ((i / 512 + i) & 0xFF) as u8 ^ flip)
            .collect();
        assert!(read(path).unwrap() == want, "{path}");
    }
}

#[test]
fn resolves_the_kernel_s_symlinks() {
    let nov = NoVerifier;
    let mut cx = SubstrateCtx { verifier: &nov };
    let mut fs = Udf::open(SliceSource::new(IMG), &mut cx).unwrap();
    let links = fs.lookup(fs.root(), "links", &mut cx).unwrap().unwrap();
    for (name, target) in [
        ("rel", "../readme.txt"),
        ("abs", "/sub/inner.txt"),
        ("dir", "../sub"),
    ] {
        let node = fs.lookup(links, name, &mut cx).unwrap().unwrap();
        let got = fs.read_link(node, &mut cx).unwrap().unwrap();
        assert_eq!(String::from_utf8_lossy(&got), target, "{name}");
        assert_eq!(
            fs.metadata(node, &mut cx).unwrap().size,
            target.len() as u64
        );
    }
    assert_eq!(read("/links/rel").unwrap(), b"udf 512 root file\n");
    assert_eq!(read("/links/abs").unwrap(), b"udf 512 nested file\n");
    assert_eq!(
        read("/links/dir/inner.txt").unwrap(),
        b"udf 512 nested file\n"
    );
}
