//! Relocated directories (RRIP 4.1.5): `CL`, `PL` and `RE`, from an `xorriso`
//! image built by `fixtures/regenerate-xorriso.sh`.

use lamfold::{
    metadata_path, read_dir_path, read_path, FileKind, NoVerifier, SliceSource, SubstrateCtx,
};
use lamfold_iso::Iso9660;

const DEEP: &[u8] = include_bytes!("fixtures/rr_deep.iso");

#[test]
fn a_tree_deeper_than_eight_levels_reads_where_it_was() {
    let mut cx = SubstrateCtx {
        verifier: &NoVerifier,
    };
    let mut fs =
        <Iso9660<_> as lamfold::FoldFrontend<_>>::open(SliceSource::new(DEEP), &mut cx).unwrap();
    let mut path = String::new();
    for level in 1..=17 {
        path.push_str(&format!("/d{level}"));
        let md = metadata_path(&mut fs, &mut cx, &path).unwrap();
        assert_eq!(md.kind, FileKind::Directory, "{path}");
        let want = if level == 8 { 0o750 } else { 0o755 };
        assert_eq!(md.mode, want, "{path}");
    }
    let bottom = read_path(&mut fs, &mut cx, &format!("{path}/bottom.txt")).unwrap();
    assert_eq!(bottom, b"at the bottom\n");
    let mid = read_path(&mut fs, &mut cx, "/d1/d2/d3/d4/d5/d6/d7/d8/mid.txt").unwrap();
    assert_eq!(mid, b"at level eight\n");

    // They aren't listed a second time: xorriso marks `rr_moved` itself `RE`.
    let root: Vec<String> = read_dir_path(&mut fs, &mut cx, "/")
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert_eq!(root, ["d1"]);
}
