//! `read_at` inflates the pages its window covers and no others. The cost is
//! counted at the block source, not timed: Every page inflated is first fetched
//! from there.
//!
//! The images are built here, with stored (uncompressed) zlib blocks.

use std::cell::Cell;

use lamfold::{
    read_path, BlockSource, FoldError, FoldFrontend, NoVerifier, NodeId, Result, SliceSource,
    SubstrateCtx,
};
use lamfold_cramfs::Cramfs;

const PAGE: usize = 4096;
const FILE_INODE: NodeId = 76;
const FILE_DATA: usize = 92;

fn inode(mode: u32, size: usize, name_len: usize, data_off: usize) -> [u8; 12] {
    let words = [
        mode,
        size as u32,
        (name_len / 4) as u32 | ((data_off / 4) as u32) << 6,
    ];
    let mut out = [0; 12];
    for (chunk, word) in out.as_chunks_mut::<4>().0.iter_mut().zip(words) {
        *chunk = word.to_le_bytes();
    }
    out
}

fn zlib_stored(data: &[u8]) -> Vec<u8> {
    let len = data.len() as u16;
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in data {
        a = (a + u32::from(byte)) % 65521;
        b = (b + a) % 65521;
    }
    let mut out = vec![0x78, 0x01, 0x01];
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&(!len).to_le_bytes());
    out.extend_from_slice(data);
    out.extend_from_slice(&(b << 16 | a).to_be_bytes());
    out
}

/// A volume holding one file, `/big`, of `size` bytes in the given pages
/// (`None` is a hole).
struct Image {
    bytes: Vec<u8>,
    /// Where each stored page starts.
    pages: Vec<u64>,
}

impl Image {
    fn new(size: usize, pages: &[Option<&[u8]>]) -> Self {
        let mut bytes = vec![0u8; 64];
        bytes[..4].copy_from_slice(&0x28CD_3D45u32.to_le_bytes());
        bytes.extend_from_slice(&inode(0x41ED, 16, 0, FILE_INODE as usize));
        bytes.extend_from_slice(&inode(0x81A4, size, 4, FILE_DATA));
        bytes.extend_from_slice(b"big\0");
        let mut starts = Vec::new();
        bytes.resize(FILE_DATA + pages.len() * 4, 0);
        for (i, page) in pages.iter().enumerate() {
            if let Some(data) = page {
                starts.push(bytes.len() as u64);
                bytes.extend_from_slice(&zlib_stored(data));
            }
            let end = bytes.len() as u32;
            bytes[FILE_DATA + i * 4..][..4].copy_from_slice(&end.to_le_bytes());
        }
        Image {
            bytes,
            pages: starts,
        }
    }

    fn of(content: &[u8]) -> Self {
        let pages: Vec<_> = content.chunks(PAGE).map(Some).collect();
        Self::new(content.len(), &pages)
    }
}

struct Counting<'a> {
    inner: SliceSource<'a>,
    pages: &'a [u64],
    inflated: &'a Cell<usize>,
}

impl BlockSource for Counting<'_> {
    fn len(&self) -> u64 {
        self.inner.len()
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<()> {
        if self.pages.binary_search(&offset).is_ok() {
            self.inflated.set(self.inflated.get() + 1);
        }
        self.inner.read_at(offset, buf)
    }
}

fn mount<'a>(image: &'a Image, inflated: &'a Cell<usize>) -> Cramfs<Counting<'a>> {
    let source = Counting {
        inner: SliceSource::new(&image.bytes),
        pages: &image.pages,
        inflated,
    };
    Cramfs::open(
        source,
        &mut SubstrateCtx {
            verifier: &NoVerifier,
        },
    )
    .unwrap()
}

fn content(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251 + i / PAGE) as u8).collect()
}

/// Read `/big` in `chunk`-sized calls and return the data and the call count.
fn read_in_chunks(fs: &mut Cramfs<Counting<'_>>, len: usize, chunk: usize) -> (Vec<u8>, usize) {
    let mut cx = SubstrateCtx {
        verifier: &NoVerifier,
    };
    let mut out = vec![0u8; len];
    let (mut done, mut calls) = (0, 0);
    while done < len {
        let end = len.min(done + chunk);
        let n = fs
            .read_at(FILE_INODE, done as u64, &mut out[done..end], &mut cx)
            .unwrap();
        assert!(n > 0);
        done += n;
        calls += 1;
    }
    (out, calls)
}

#[test]
fn read_path_inflates_each_page_once() {
    // Larger than one `read_path` step, so it takes several `read_at` calls.
    let data = content(3 * (1 << 20) + 100);
    let image = Image::of(&data);
    let inflated = Cell::new(0);
    let mut fs = mount(&image, &inflated);
    let mut cx = SubstrateCtx {
        verifier: &NoVerifier,
    };
    assert_eq!(read_path(&mut fs, &mut cx, "/big").unwrap(), data);
    assert_eq!(inflated.get(), image.pages.len());
}

#[test]
fn pieces_cost_what_one_read_does() {
    let data = content(256 * PAGE + 7);
    let image = Image::of(&data);
    for chunk in [PAGE, 16 * PAGE, 1000, 10_000] {
        let inflated = Cell::new(0);
        let (out, calls) = read_in_chunks(&mut mount(&image, &inflated), data.len(), chunk);
        assert_eq!(out, data, "chunk {chunk}");
        // A call can share its first page with the call before it.
        assert!(
            inflated.get() < image.pages.len() + calls,
            "chunk {chunk}: {} pages inflated in {calls} calls",
            inflated.get()
        );
        if chunk % PAGE == 0 {
            assert_eq!(inflated.get(), image.pages.len(), "chunk {chunk}");
        }
    }
}

#[test]
fn a_window_returns_its_slice_and_inflates_only_its_pages() {
    let data = content(20 * PAGE + 123);
    let image = Image::of(&data);
    let inflated = Cell::new(0);
    let mut fs = mount(&image, &inflated);
    let mut cx = SubstrateCtx {
        verifier: &NoVerifier,
    };
    for (off, len) in [
        (0, 1),
        (PAGE - 1, 2),
        (PAGE, PAGE),
        (5 * PAGE + 17, 3 * PAGE),
        (20 * PAGE, 123),
        (20 * PAGE + 100, 500),
    ] {
        inflated.set(0);
        let mut buf = vec![0xAA; len];
        let n = fs
            .read_at(FILE_INODE, off as u64, &mut buf, &mut cx)
            .unwrap();
        let want = &data[off..data.len().min(off + len)];
        assert_eq!(&buf[..n], want, "{len} bytes at {off}");
        let covered = (off + n - 1) / PAGE - off / PAGE + 1;
        assert_eq!(inflated.get(), covered, "{len} bytes at {off}");
    }
}

#[test]
fn a_hole_reads_as_zeros_into_a_used_buffer() {
    let page = content(PAGE);
    let image = Image::new(3 * PAGE, &[Some(&page), None, Some(&page)]);
    let inflated = Cell::new(0);
    let mut fs = mount(&image, &inflated);
    let mut cx = SubstrateCtx {
        verifier: &NoVerifier,
    };
    let mut buf = vec![0xAA; 2 * PAGE];
    let n = fs
        .read_at(FILE_INODE, PAGE as u64, &mut buf, &mut cx)
        .unwrap();
    assert_eq!(n, 2 * PAGE);
    assert!(buf[..PAGE].iter().all(|&b| b == 0));
    assert_eq!(&buf[PAGE..], &page[..]);
}

#[test]
fn nothing_follows_a_page_that_inflates_short() {
    let page = content(PAGE);
    let image = Image::new(3 * PAGE, &[Some(&page), Some(&page[..100]), Some(&page)]);
    let inflated = Cell::new(0);
    let mut fs = mount(&image, &inflated);
    let mut cx = SubstrateCtx {
        verifier: &NoVerifier,
    };
    let mut buf = vec![0u8; 3 * PAGE];
    let n = fs.read_at(FILE_INODE, 0, &mut buf, &mut cx).unwrap();
    assert_eq!(n, PAGE + 100);
    assert_eq!(&buf[PAGE..n], &page[..100]);
    let gap = (PAGE + 100) as u64;
    assert_eq!(fs.read_at(FILE_INODE, gap, &mut buf, &mut cx).unwrap(), 0);
    assert!(matches!(
        read_path(&mut fs, &mut cx, "/big"),
        Err(FoldError::Corrupt(_))
    ));
}
