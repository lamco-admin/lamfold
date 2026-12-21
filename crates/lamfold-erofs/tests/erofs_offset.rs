//! An image embedded at a byte offset of a larger source (`Erofs::open_at`,
//! `OffsetSource`): Every address is relative to the image, nothing before it or
//! past its end is read, and the superblock is at the offset plus 1024. Images are
//! real mkfs output embedded here in a source of random bytes, with a decoy
//! EROFS magic at byte 1024 of the source, and a tail of random bytes after. The
//! corpus run of the phase C notes also embeds 67 images at five offsets and
//! reads 16 images written by `mkfs.erofs --offset` (the other 20 that command
//! wrote are invalid to `fsck.erofs` as well).

#[macro_use]
#[path = "support/fixture.rs"]
mod fixture;

use std::cell::Cell;
use std::rc::Rc;

use lamfold::{
    read_path, BlockSource, FoldError, FoldFrontend, NoVerifier, Result, SliceSource, SubstrateCtx,
};
use lamfold_erofs::{Erofs, OffsetSource, ReadPolicy};
use sha2::{Digest, Sha256};

#[cfg(any(feature = "lz4", feature = "lzma"))]
const FRAGMENTS: &str = include_str!("fixtures/fragments.sha256");
const DEVICES: &str = include_str!("fixtures/devices.sha256");
#[cfg(any(feature = "lz4", feature = "lzma"))]
const OFFSETS: [usize; 6] = [0, 512, 1000, 4096, 4097, 100_001];

fn with_cx<R>(f: impl FnOnce(&mut SubstrateCtx<'_>) -> R) -> R {
    let nov = NoVerifier;
    let mut cx = SubstrateCtx { verifier: &nov };
    f(&mut cx)
}

/// `img` after `off` bytes of noise (with a decoy magic at 1024) and before a tail.
fn embed(img: &[u8], off: usize) -> Vec<u8> {
    let mut state = 0x9e37_79b9_7f4a_7c15u64 ^ off as u64;
    let mut noise = |n: usize| -> Vec<u8> {
        (0..n)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state as u8
            })
            .collect()
    };
    let mut out = noise(off);
    if off >= 1028 {
        out[1024..1028].copy_from_slice(&0xE0F5_E1E2u32.to_le_bytes());
    }
    out.extend_from_slice(img);
    out.extend(noise(3000));
    out
}

fn check(fs: &mut Erofs<OffsetSource<SliceSource<'_>>>, manifest: &str, cx: &mut SubstrateCtx<'_>) {
    for line in manifest.lines() {
        let mut it = line.splitn(3, ' ');
        let (want, size, path) = (it.next().unwrap(), it.next().unwrap(), it.next().unwrap());
        let data = read_path(fs, cx, path).unwrap_or_else(|e| panic!("{path}: {e:?}"));
        let got: String = Sha256::digest(&data)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert!(got == want && data.len().to_string() == size, "{path}");
    }
}

#[cfg(any(feature = "lz4", feature = "lzma"))]
fn each_offset(img: &'static [u8], manifest: &str) {
    for off in OFFSETS {
        let big = embed(img, off);
        with_cx(|cx| {
            let mut fs =
                Erofs::open_at(SliceSource::new(&big), off as u64, ReadPolicy::default()).unwrap();
            check(&mut fs, manifest, cx);
        });
    }
}

#[cfg(feature = "lz4")]
#[test]
fn a_compressed_image_with_fragments_at_every_offset() {
    each_offset(fixture!("frag_lz4.erofs"), FRAGMENTS);
}

#[cfg(feature = "lzma")]
#[test]
fn a_48bit_image_with_encoded_extents_at_every_offset() {
    each_offset(fixture!("bits48_dev_lzma_C1M.erofs"), FRAGMENTS);
}

#[cfg(feature = "lz4")]
#[test]
fn a_metabox_image_at_every_offset() {
    each_offset(fixture!("metabox_94_lz4hc.erofs"), FRAGMENTS);
}

#[test]
fn an_image_and_its_device_each_embedded() {
    let (main, blob) = (
        fixture!("devices_94_c8k.erofs"),
        fixture!("devices_94_c8k.blob"),
    );
    for (a, b) in [(0usize, 512usize), (4097, 1000), (100_001, 4096)] {
        let (big, big_blob) = (embed(main, a), embed(blob, b));
        with_cx(|cx| {
            let mut fs =
                Erofs::open_at(SliceSource::new(&big), a as u64, ReadPolicy::default()).unwrap();
            let dev = OffsetSource::new(SliceSource::new(&big_blob), b as u64).unwrap();
            fs.attach_device(1, dev).unwrap();
            check(&mut fs, DEVICES, cx);
        });
    }
}

/// Records the lowest and highest byte any read touched.
struct Spy<'a> {
    inner: SliceSource<'a>,
    lo: Rc<Cell<u64>>,
    hi: Rc<Cell<u64>>,
}

impl BlockSource for Spy<'_> {
    fn len(&self) -> u64 {
        self.inner.len()
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<()> {
        self.lo.set(self.lo.get().min(offset));
        self.hi.set(self.hi.get().max(offset + buf.len() as u64));
        self.inner.read_at(offset, buf)
    }
}

#[test]
fn nothing_outside_the_image_is_read() {
    let img = fixture!("erofs.img");
    let (off, lo, hi) = (
        4097usize,
        Rc::new(Cell::new(u64::MAX)),
        Rc::new(Cell::new(0)),
    );
    let big = embed(img, off);
    let spy = Spy {
        inner: SliceSource::new(&big),
        lo: Rc::clone(&lo),
        hi: Rc::clone(&hi),
    };
    with_cx(|cx| {
        let mut fs = Erofs::open_at(spy, off as u64, ReadPolicy::default()).unwrap();
        let root = fs.root();
        for e in fs.read_dir(root, cx).unwrap() {
            if let Ok(Some(_)) = fs.read_link(e.node, cx) {
                continue;
            }
            let mut buf = vec![0u8; 1 << 16];
            let _ = fs.read_at(e.node, 0, &mut buf, cx);
        }
    });
    assert!(
        lo.get() >= off as u64,
        "read at {} below the image",
        lo.get()
    );
    assert!(
        hi.get() <= (off + img.len()) as u64,
        "read to {} past the image",
        hi.get()
    );
}

#[test]
fn the_offset_is_bounds_checked() {
    let img = fixture!("erofs.img");
    let big = embed(img, 512);
    let len = big.len() as u64;
    for off in [len + 1, u64::MAX] {
        let r = OffsetSource::new(SliceSource::new(&big), off);
        assert!(matches!(r, Err(FoldError::Corrupt(m)) if m.contains("offset")));
        let r = Erofs::open_at(SliceSource::new(&big), off, ReadPolicy::default());
        assert!(r.is_err());
    }
    // At the end the window is empty and there is no superblock in it.
    let r = Erofs::open_at(SliceSource::new(&big), len, ReadPolicy::default());
    assert!(matches!(r, Err(FoldError::Corrupt(_))));
    // A window reads only what it holds.
    let mut w = OffsetSource::new(SliceSource::new(&big), 512).unwrap();
    assert_eq!(w.len(), len - 512);
    let mut buf = [0u8; 8];
    assert!(w.read_at(w.len() - 7, &mut buf).is_err());
    assert!(w.read_at(u64::MAX, &mut buf).is_err());
    assert!(w.read_at(w.len() - 8, &mut buf).is_ok());
    assert_eq!(w.offset(), 512);
}

#[test]
fn probe_sees_the_image_through_the_window() {
    let img = fixture!("erofs.img");
    let big = embed(img, 512);
    let mut plain = SliceSource::new(&big);
    assert!(!Erofs::<SliceSource<'_>>::probe(&mut plain).unwrap());
    let mut w = OffsetSource::new(SliceSource::new(&big), 512).unwrap();
    assert!(Erofs::<OffsetSource<SliceSource<'_>>>::probe(&mut w).unwrap());
}
