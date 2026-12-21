//! An image embedded at a byte offset, with noise on both sides of it.

mod common;

use lamfold::{BlockSource, FoldError, FoldFrontend, SliceSource};
use lamfold_squash::{OffsetSource, ReadPolicy, SquashFs};

use common::{entry, with_cx, Image, FILE};

fn content() -> Vec<u8> {
    (0..20_000u32).map(|i| (i % 251) as u8).collect()
}

fn image() -> Vec<u8> {
    let mut b = Image::new();
    let f = b.file(&content());
    let root = b.dir(&[entry("f", f, FILE)]);
    b.finish(root)
}

/// `image` after `before` bytes of noise, which holds the magic over and over,
/// and followed by more.
fn embedded(image: &[u8], before: usize) -> Vec<u8> {
    let noise = |n: usize| b"hsqs\x7fELF\xff".iter().copied().cycle().take(n);
    noise(before)
        .chain(image.iter().copied())
        .chain(noise(777))
        .collect()
}

/// Records the lowest address asked for.
struct Lowest<'a>(SliceSource<'a>, u64);

impl BlockSource for Lowest<'_> {
    fn len(&self) -> u64 {
        self.0.len()
    }
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> lamfold::Result<()> {
        self.1 = self.1.min(offset);
        self.0.read_at(offset, buf)
    }
}

#[test]
fn an_image_reads_at_any_offset() {
    let image = image();
    for offset in [0, 1, 4096, 4097, 188_393] {
        let disk = embedded(&image, offset);
        let src = Lowest(SliceSource::new(&disk), u64::MAX);
        let mut fs = SquashFs::open_at(src, offset as u64, ReadPolicy::default()).unwrap();
        with_cx(|cx| {
            let root = fs.root();
            let f = fs.lookup(root, "f", cx).unwrap().unwrap();
            let mut got = vec![0; 20_000];
            assert_eq!(fs.read_at(f, 0, &mut got, cx).unwrap(), 20_000);
            assert!(got == content(), "at {offset}");
            fs.attributes(f).unwrap();
        });
    }
}

#[test]
fn nothing_before_the_offset_is_read() {
    let disk = embedded(&image(), 4097);
    let mut src = OffsetSource::new(Lowest(SliceSource::new(&disk), u64::MAX), 4097).unwrap();
    assert_eq!(src.offset(), 4097);
    assert_eq!(src.len(), disk.len() as u64 - 4097);
    assert!(SquashFs::probe(&mut src).unwrap());
    let mut past = [0; 8];
    for at in [src.len() - 7, src.len(), u64::MAX - 3] {
        assert!(matches!(src.read_at(at, &mut past), Err(FoldError::Io(_))));
    }
    src.read_at(src.len() - 8, &mut past).unwrap();
    src.read_at(0, &mut past).unwrap();
    assert_eq!(src.into_inner().1, 4097);
}

#[test]
fn a_wrong_offset_is_an_error() {
    let image = image();
    let disk = embedded(&image, 4096);
    let len = disk.len() as u64;
    let cut = &disk[..4096 + image.len() - 1];
    let open = |data: &[u8], offset| {
        SquashFs::open_at(SliceSource::new(data), offset, ReadPolicy::default()).map(drop)
    };
    for offset in [0, 1, 4095, 4097, len - 95, len, len + 1, u64::MAX] {
        assert!(open(&disk, offset).is_err(), "{offset}");
    }
    assert!(matches!(open(cut, 4096), Err(FoldError::Corrupt(m)) if m.contains("shorter")));
}
