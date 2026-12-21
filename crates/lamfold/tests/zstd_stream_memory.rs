//! A zstd stream is decoded into one buffer, so decoding it costs about the
//! size of the output rather than twice that.
//!
//! One test function, because the allocator counts for the whole binary and the
//! test harness runs functions on parallel threads.

#![cfg(any(feature = "codec-zstd", feature = "codec-zstd-zrip"))]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use lamfold::{decode_stream, FoldError, StreamCodec};

struct CountingAllocator;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK_LIVE: AtomicUsize = AtomicUsize::new(0);

// SAFETY: Every method forwards to `System` with the caller's layout, so
// `System`'s contract is upheld; the counters are atomics.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note(layout.size());
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        System.dealloc(ptr, layout)
    }
    // Old and new are counted together: An allocator that grows by copying, as
    // UEFI pool allocators do, holds both.
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note(new_size);
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        System.realloc(ptr, layout, new_size)
    }
}

fn note(size: usize) {
    let live = LIVE.fetch_add(size, Ordering::Relaxed) + size;
    PEAK_LIVE.fetch_max(live, Ordering::Relaxed);
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

const BLOCK: usize = 128 * 1024;

/// A frame of `blocks` run-length blocks of 128 KiB each, with a 128 KiB window
/// and no checksum, and a content size when `sized`.
fn frame(blocks: usize, sized: bool) -> Vec<u8> {
    let mut f = vec![0x28, 0xb5, 0x2f, 0xfd, if sized { 0x80 } else { 0 }, 0x38];
    if sized {
        f.extend_from_slice(&((blocks * BLOCK) as u32).to_le_bytes());
    }
    for i in 0..blocks {
        let header = (BLOCK << 3) | (1 << 1) | usize::from(i + 1 == blocks);
        f.extend_from_slice(&header.to_le_bytes()[..3]);
        f.push(i as u8);
    }
    f
}

/// A frame with no content size whose compressed blocks each hold far less
/// than the block maximum, as `zstd` writes when it reads a pipe and splits
/// blocks: Raw literals and no sequences.
#[cfg(not(feature = "codec-zstd-zrip"))]
fn short_block_frame(blocks: usize) -> Vec<u8> {
    let mut f = vec![0x28, 0xb5, 0x2f, 0xfd, 0, 0x38];
    for i in 0..blocks {
        // Literals header: Raw, 12-bit size.
        let literals = [0x04 | ((SHORT & 0xf) << 4) as u8, (SHORT >> 4) as u8];
        let header = ((SHORT + 3) << 3) | (2 << 1) | usize::from(i + 1 == blocks);
        f.extend_from_slice(&header.to_le_bytes()[..3]);
        f.extend_from_slice(&literals);
        f.resize(f.len() + SHORT, i as u8);
        f.push(0);
    }
    f
}

#[cfg(not(feature = "codec-zstd-zrip"))]
const SHORT: usize = 4095;

fn peak_of<T>(f: impl FnOnce() -> T) -> (T, usize) {
    let base = LIVE.load(Ordering::Relaxed);
    PEAK_LIVE.store(base, Ordering::Relaxed);
    let out = f();
    (out, PEAK_LIVE.load(Ordering::Relaxed) - base)
}

#[test]
fn a_stream_costs_about_its_output() {
    const BLOCKS: usize = 256;
    let skippable = [0x50, 0x2a, 0x4d, 0x18, 1, 0, 0, 0, 0xaa];
    let several: Vec<u8> = [
        frame(BLOCKS / 4, false),
        skippable.to_vec(),
        frame(BLOCKS / 4, true),
        frame(BLOCKS / 2, false),
    ]
    .concat();
    for (name, input) in [
        ("no content size", frame(BLOCKS, false)),
        ("content size", frame(BLOCKS, true)),
        ("several frames", several),
    ] {
        let len = BLOCKS * BLOCK;
        let (got, peak) = peak_of(|| decode_stream(StreamCodec::Zstd, &input, 2 * len).unwrap());
        assert_eq!((got.0.len(), got.1), (len, input.len()), "{name}");
        drop(got);
        // The decoder's window and scratch come on top of the output.
        assert!(peak < len + len / 8, "{name}: peak {peak} for {len} bytes");
    }

    // zrip has no way to size such a frame without decoding it into the result.
    #[cfg(not(feature = "codec-zstd-zrip"))]
    {
        let input = short_block_frame(8192);
        let len = 8192 * SHORT;
        // A cap far over the output, as a caller with a memory budget passes.
        let (got, peak) = peak_of(|| decode_stream(StreamCodec::Zstd, &input, 8 * len).unwrap());
        assert_eq!((got.0.len(), got.1), (len, input.len()), "short blocks");
        assert!(
            peak < len + len / 8,
            "short blocks: peak {peak} for {len} bytes"
        );
    }

    // A size the frame only claims reserves no more than the caller's cap.
    let mut claim = frame(1, true);
    claim[6..10].copy_from_slice(&u32::MAX.to_le_bytes());
    let (got, peak) = peak_of(|| decode_stream(StreamCodec::Zstd, &claim, 1 << 20));
    assert!(matches!(got, Err(FoldError::FileTooLarge { .. })));
    assert!(peak < 2 << 20, "claimed size: peak {peak}");
}
