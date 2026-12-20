//! A crafted LZ4 legacy stream costs work in proportion to its own size, not
//! to the size of the largest block the format allows.
//!
//! The cost of the old code was a zero-fill of up to 8 MiB for every block,
//! which a 5-byte block that decodes to nothing could trigger. The test counts
//! what the decoder asks the allocator for instead of timing it, so it doesn't
//! depend on the machine: The zero-fill is always sized by the room reserved.

#![cfg(feature = "codec-lz4")]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use lamfold::{decode_stream, FoldError, StreamCodec};

struct CountingAllocator;

static LARGEST_REQUEST: AtomicUsize = AtomicUsize::new(0);
static REQUESTED: AtomicUsize = AtomicUsize::new(0);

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
        System.dealloc(ptr, layout)
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note(new_size);
        System.realloc(ptr, layout, new_size)
    }
}

fn note(size: usize) {
    LARGEST_REQUEST.fetch_max(size, Ordering::Relaxed);
    REQUESTED.fetch_add(size, Ordering::Relaxed);
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

const MAGIC: [u8; 4] = [0x02, 0x21, 0x4c, 0x18];
const MAX_EXPANSION: usize = 255;

fn legacy_stream(blocks: &[Vec<u8>]) -> Vec<u8> {
    let mut stream = MAGIC.to_vec();
    for block in blocks {
        stream.extend_from_slice(&(block.len() as u32).to_le_bytes());
        stream.extend_from_slice(block);
    }
    stream
}

/// One test function: The counters are global to the binary.
#[test]
fn work_is_bounded_per_input_byte() {
    // A thousand 5-byte records, each a block of one token byte that decodes
    // to nothing.
    let empty_blocks = legacy_stream(&vec![vec![0x00]; 1000]);
    LARGEST_REQUEST.store(0, Ordering::Relaxed);
    REQUESTED.store(0, Ordering::Relaxed);
    let (out, used) = decode_stream(StreamCodec::Lz4Legacy, &empty_blocks, 512 << 20).unwrap();
    let (largest, requested) = (
        LARGEST_REQUEST.load(Ordering::Relaxed),
        REQUESTED.load(Ordering::Relaxed),
    );
    assert!(out.is_empty());
    assert_eq!(used, empty_blocks.len());
    assert!(
        largest <= 64 << 10,
        "a {}-byte stream made a single {largest}-byte request",
        empty_blocks.len()
    );
    assert!(
        requested <= empty_blocks.len() * MAX_EXPANSION * 4,
        "a {}-byte stream requested {requested} bytes in total",
        empty_blocks.len()
    );

    // The most a block can expand still decodes: 8 MiB of zeros is about 33 KiB.
    let zeros = vec![0u8; 8 << 20];
    let block = lz4_flex::block::compress(&zeros);
    assert!(block.len() * MAX_EXPANSION >= zeros.len());
    let stream = legacy_stream(&[block.clone(), block]);
    let (out, used) = decode_stream(StreamCodec::Lz4Legacy, &stream, 512 << 20).unwrap();
    assert_eq!(out.len(), 2 * zeros.len());
    assert!(out.iter().all(|&b| b == 0));
    assert_eq!(used, stream.len());

    // The caller's cap still refuses a block that would exceed it, and a block
    // that's corrupt under a roomy cap isn't reported as too large.
    assert!(matches!(
        decode_stream(StreamCodec::Lz4Legacy, &stream, 1 << 20),
        Err(FoldError::FileTooLarge { .. })
    ));
    let garbage = legacy_stream(&[vec![0xf0, 0xff, 0xff]]);
    assert!(matches!(
        decode_stream(StreamCodec::Lz4Legacy, &garbage, 512 << 20),
        Err(FoldError::Decompress(_))
    ));
}
