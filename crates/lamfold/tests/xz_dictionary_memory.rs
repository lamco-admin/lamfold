//! A stream that declares a huge dictionary costs no huge allocation.
//!
//! One test function, because the allocator counts for the whole binary and the
//! test harness runs functions on parallel threads.

#![cfg(feature = "codec-xz")]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use lamfold::{decode, decode_stream, microlzma_block_decode, Codec, StreamCodec};

struct CountingAllocator;

/// The largest single request since the last reset, and the peak of live bytes.
static LARGEST_REQUEST: AtomicUsize = AtomicUsize::new(0);
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK_LIVE: AtomicUsize = AtomicUsize::new(0);

// SAFETY: Every method forwards to `System` with the caller's layout, so
// `System`'s contract is upheld; the counters are atomics.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note(layout.size());
        System.alloc(layout)
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note(layout.size());
        System.alloc_zeroed(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        System.dealloc(ptr, layout)
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        note(new_size);
        System.realloc(ptr, layout, new_size)
    }
}

fn note(size: usize) {
    LARGEST_REQUEST.fetch_max(size, Ordering::Relaxed);
    let live = LIVE.fetch_add(size, Ordering::Relaxed) + size;
    PEAK_LIVE.fetch_max(live, Ordering::Relaxed);
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn measure<T>(what: &str, f: impl FnOnce() -> T) -> T {
    LARGEST_REQUEST.store(0, Ordering::Relaxed);
    PEAK_LIVE.store(LIVE.load(Ordering::Relaxed), Ordering::Relaxed);
    let out = f();
    let largest = LARGEST_REQUEST.load(Ordering::Relaxed);
    let peak = PEAK_LIVE.load(Ordering::Relaxed);
    assert!(
        largest < (4 << 20) && peak < (8 << 20),
        "{what}: largest request {largest} bytes, peak {peak} bytes"
    );
    out
}

const ONE_GIB: &[u8] = include_bytes!("fixtures/xz-dict-1gib.xz");
const FOUR_GIB: &[u8] = include_bytes!("fixtures/xz-dict-4gib.xz");

#[test]
fn a_declared_gigabyte_dictionary_is_refused_without_allocating_it() {
    for (name, file) in [("1 GiB", ONE_GIB), ("4 GiB", FOUR_GIB)] {
        let r = measure(name, || decode_stream(StreamCodec::Xz, file, 1 << 20));
        assert!(r.is_err(), "{name} stream");
        let r = measure(name, || decode(Codec::Xz, file, 4096));
        assert!(r.is_err(), "{name} block");
    }
    let r = measure("microlzma", || {
        microlzma_block_decode(&[0xa2, 0, 0, 0, 0, 0, 0], 0x5d, u32::MAX, 64)
    });
    assert!(r.is_err());
}
