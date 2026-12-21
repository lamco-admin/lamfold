//! A cached metadata block is served only to a read that would have accepted it
//! from the image.

mod common;

use lamfold::FoldFrontend;

use common::{block_past_the_inode_table, open, with_cx};

/// A metadata block that runs past the inode table's end, read first through
/// another table whose end it's inside, stays refused as an inode.
#[test]
fn a_cached_block_keeps_to_the_end_of_the_table_it_is_read_through() {
    let img = block_past_the_inode_table();
    let mut fs = open(&img).unwrap();
    with_cx(|cx| {
        let root = fs.root();
        let g = fs.lookup(root, "g", cx).unwrap().unwrap();
        let x = fs.lookup(root, "x", cx).unwrap().unwrap();
        let before = format!("{:?}", fs.metadata(x, cx));
        assert!(before.contains("past the end of its table"), "{before}");
        // What it reads as a fragment entry is nonsense; reading it caches the
        // block.
        assert!(fs.read_at(g, 0, &mut [0; 10], cx).is_err());
        assert_eq!(format!("{:?}", fs.metadata(x, cx)), before);
    });
}
