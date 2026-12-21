//! The images in `tests/fixtures` are committed zstd-compressed. A raw image
//! doubles the checkout for nothing, so one slipping back in fails here.

use std::fs;

#[test]
fn no_raw_image_is_committed() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
    let raw: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| {
            n.ends_with(".erofs")
                || n.ends_with(".img")
                || n.ends_with(".payload")
                || n.ends_with(".blob")
        })
        .collect();
    assert!(raw.is_empty(), "store these with pack-fixtures.sh: {raw:?}");
}

#[test]
fn every_packed_fixture_unpacks() {
    #[path = "support/fixture.rs"]
    mod fixture;
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
    let mut n = 0;
    for e in fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.extension().is_some_and(|x| x == "zst") {
            let img = fixture::unzst(&fs::read(&p).unwrap());
            assert!(!img.is_empty(), "{p:?}");
            n += 1;
        }
    }
    assert!(n >= 50, "{n} packed fixtures");
}
