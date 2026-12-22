//! The sums of image-supplied offsets, reached through superblocks that hold up.
//! The fuzz inputs first kept for them claim table starts past their source and
//! are now refused at the superblock (`squash_regressions.rs`), so these place
//! the tables where the sums can still run past `u64`.

mod common;

use lamfold::{BlockSource, FoldError, FoldFrontend, Result};
use lamfold_squash::{ReadPolicy, SquashFs};

use common::{entry, open, with_cx, Image, DIR, FILE, NO_FRAG, STORED};

/// An extended file inode.
fn long_file(start: u64, size: u64, frag: u32, sizes: &[u32]) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend(9u16.to_le_bytes());
    b.extend([0u8; 14]);
    for v in [start, size, 0] {
        b.extend(v.to_le_bytes());
    }
    for v in [1, frag, 0, NO_FRAG] {
        b.extend(v.to_le_bytes());
    }
    for s in sizes {
        b.extend(s.to_le_bytes());
    }
    b
}

fn out_of_range<T: std::fmt::Debug>(got: Result<T>) {
    assert!(
        matches!(got, Err(FoldError::Corrupt(m)) if m.contains("offset out of range")),
        "{got:?}"
    );
}

/// An image whose tables lie at the very top of a source `u64::MAX` bytes long.
/// The superblock is at 0 and everything after it is moved up.
struct AtTheTop {
    img: Vec<u8>,
    shift: u64,
}

impl AtTheTop {
    fn new(mut img: Vec<u8>) -> Self {
        let field = |img: &[u8], at: usize| u64::from_le_bytes(img[at..at + 8].try_into().unwrap());
        let shift = u64::MAX - field(&img, 40);
        // The id table's one pointer is inside the image too, but nothing here
        // asks for an owner.
        for at in [40, 48, 64, 72, 80] {
            let moved = field(&img, at) + shift;
            img[at..at + 8].copy_from_slice(&moved.to_le_bytes());
        }
        Self { img, shift }
    }
}

impl BlockSource for AtTheTop {
    fn len(&self) -> u64 {
        u64::MAX
    }
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<()> {
        let at = if offset < 96 {
            offset
        } else {
            offset
                .checked_sub(self.shift)
                .filter(|&at| at >= 96)
                .ok_or(FoldError::Io("nothing stored there"))?
        };
        let at = usize::try_from(at).map_err(|_| FoldError::Io("nothing stored there"))?;
        let from = at
            .checked_add(buf.len())
            .and_then(|end| self.img.get(at..end))
            .ok_or(FoldError::Io("nothing stored there"))?;
        buf.copy_from_slice(from);
        Ok(())
    }
}

/// The inode table's start plus an inode reference's block.
#[test]
fn an_inode_reference_past_the_end_of_u64() {
    let mut b = Image::new();
    let root = b.dir(&[entry("far", 0xFFFF_FFFF << 16, FILE)]);
    let src = AtTheTop::new(b.finish(root));
    let mut fs = SquashFs::open_with_policy(src, ReadPolicy::default()).unwrap();
    with_cx(|cx| {
        let root = fs.root();
        let node = fs.lookup(root, "far", cx).unwrap().unwrap();
        out_of_range(fs.metadata(node, cx));
    });
}

/// The directory table's start plus a directory inode's block.
#[test]
fn a_listing_past_the_end_of_u64() {
    let mut b = Image::new();
    let far = b.dir_inode((u32::MAX, 0, 100));
    let root = b.dir(&[entry("far", far, DIR)]);
    let src = AtTheTop::new(b.finish(root));
    let mut fs = SquashFs::open_with_policy(src, ReadPolicy::default()).unwrap();
    with_cx(|cx| {
        let root = fs.root();
        let node = fs.lookup(root, "far", cx).unwrap().unwrap();
        out_of_range(fs.read_dir(node, cx));
        out_of_range(fs.lookup(node, "x", cx));
    });
}

/// A file's first block offset plus the stored sizes before the one wanted.
#[test]
fn block_offsets_past_the_end_of_u64() {
    let mut b = Image::new();
    let word = STORED | 4096;
    let f = b.inode(&long_file(u64::MAX - 100, 8192, NO_FRAG, &[word, word]));
    let root = b.dir(&[entry("f", f, FILE)]);
    let img = b.finish(root);
    let mut fs = open(&img).unwrap();
    with_cx(|cx| {
        let root = fs.root();
        let node = fs.lookup(root, "f", cx).unwrap().unwrap();
        for at in [0, 4096] {
            out_of_range(fs.read_at(node, at, &mut [0; 16], cx));
        }
    });
}

/// The offset of a read plus its length, in a file that claims all of `u64`.
#[test]
fn a_read_that_ends_past_the_end_of_u64() {
    let mut b = Image::new();
    let tail: Vec<u8> = (0..4095u32).map(|i| (i % 251) as u8).collect();
    let frag = b.fragment(&tail);
    let f = b.inode(&long_file(0, u64::MAX, frag, &[]));
    let root = b.dir(&[entry("f", f, FILE)]);
    let img = b.finish(root);
    let mut fs = open(&img).unwrap();
    fs.set_read_policy(ReadPolicy::default().with_max_file_blocks(u64::MAX));
    with_cx(|cx| {
        let root = fs.root();
        let node = fs.lookup(root, "f", cx).unwrap().unwrap();
        let mut buf = [0; 64];
        assert_eq!(fs.read_at(node, u64::MAX - 10, &mut buf, cx).unwrap(), 10);
        assert_eq!(buf[..10], tail[tail.len() - 10..]);
    });
}
