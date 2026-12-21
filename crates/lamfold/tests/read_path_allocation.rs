//! `read_path` allocates in proportion to the bytes a file actually yields, not
//! to the size its inode claims.
//!
//! A hostile image can claim a file of up to the whole-file cap (512 MiB) while
//! holding a few kilobytes. Sizing the output buffer from the claim made the
//! first allocation 512 MiB and aborted a process with a smaller address-space
//! limit, where an error was due. The test counts what is asked of the allocator
//! instead of limiting memory, so it doesn't depend on the machine. One test
//! function, because the counter is for the whole binary.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use lamfold::{
    read_path, BlockCache, DirEntry, FileKind, FoldError, FoldFrontend, Metadata, NoVerifier,
    NodeId, Result, SliceSource, SubstrateCtx, MAX_BOOT_FILE_BYTES,
};

struct CountingAllocator;

static LARGEST_REQUEST: AtomicUsize = AtomicUsize::new(0);

// SAFETY: Every method forwards to `System` with the caller's layout, so
// `System`'s contract is upheld; the counter is an atomic.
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
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

/// One regular file at node 1 that claims `claimed` bytes and yields `real`.
struct Claimant {
    claimed: u64,
    real: u64,
    fail_after_real: bool,
}

impl FoldFrontend<SliceSource<'static>> for Claimant {
    const TAG: &'static str = "claimant";

    fn probe(_: &mut SliceSource<'static>) -> Result<bool> {
        Ok(true)
    }
    fn open(_: SliceSource<'static>, _: &mut SubstrateCtx<'_>) -> Result<Self> {
        Err(FoldError::Unsupported("not opened"))
    }
    fn root(&self) -> NodeId {
        0
    }
    fn lookup(&mut self, _: NodeId, _: &str, _: &mut SubstrateCtx<'_>) -> Result<Option<NodeId>> {
        Ok(Some(1))
    }
    fn read_dir(&mut self, _: NodeId, _: &mut SubstrateCtx<'_>) -> Result<Vec<DirEntry>> {
        Ok(Vec::new())
    }
    fn metadata(&mut self, node: NodeId, _: &mut SubstrateCtx<'_>) -> Result<Metadata> {
        Ok(Metadata {
            kind: if node == 0 {
                FileKind::Directory
            } else {
                FileKind::Regular
            },
            size: self.claimed,
            mode: 0o644,
        })
    }
    fn read_at(
        &mut self,
        _: NodeId,
        off: u64,
        buf: &mut [u8],
        _: &mut SubstrateCtx<'_>,
    ) -> Result<usize> {
        if off >= self.real {
            return if self.fail_after_real {
                Err(FoldError::Corrupt("past the data"))
            } else {
                Ok(0)
            };
        }
        let n = buf.len().min((self.real - off) as usize);
        for (i, b) in buf.iter_mut().take(n).enumerate() {
            *b = ((off as usize + i) % 251) as u8;
        }
        Ok(n)
    }
}

fn read(claimed: u64, real: u64, fail_after_real: bool) -> (Result<Vec<u8>>, usize) {
    LARGEST_REQUEST.store(0, Ordering::Relaxed);
    let mut fs = Claimant {
        claimed,
        real,
        fail_after_real,
    };
    let mut cache = BlockCache::new(0);
    let verifier = NoVerifier;
    let mut cx = SubstrateCtx {
        cache: &mut cache,
        verifier: &verifier,
    };
    let out = read_path(&mut fs, &mut cx, "/f");
    (out, LARGEST_REQUEST.load(Ordering::Relaxed))
}

#[test]
fn the_buffer_follows_the_data_not_the_claim() {
    const SMALL: usize = 8 << 20;

    // A claim at the cap, a file that ends at once: An error, and no allocation
    // near the claim.
    let (out, largest) = read(MAX_BOOT_FILE_BYTES, 4096, true);
    assert!(out.is_err());
    assert!(
        largest < SMALL,
        "largest request {largest} for a 4 KiB file"
    );

    // The same claim where the frontend says end-of-file: A file that stops
    // short of its size is corrupt, whole or not at all.
    let (out, largest) = read(MAX_BOOT_FILE_BYTES, 4096, false);
    assert!(
        matches!(out, Err(FoldError::Corrupt("read_path: file ends early"))),
        "{:?}",
        out.map(|v| v.len())
    );
    assert!(
        largest < SMALL,
        "largest request {largest} for a 4 KiB file"
    );

    // Over the cap stays refused before any read.
    let (out, _) = read(MAX_BOOT_FILE_BYTES + 1, 0, false);
    assert!(matches!(out, Err(FoldError::FileTooLarge { .. })));
    let (out, _) = read(u64::MAX, 0, false);
    assert!(matches!(out, Err(FoldError::FileTooLarge { .. })));

    // An honest multi-megabyte file still reads whole and byte-exact.
    let size = 5 * (1 << 20) + 123;
    let (out, _) = read(size as u64, size as u64, true);
    let out = out.expect("honest file reads");
    assert_eq!(out.len(), size);
    assert!(out.iter().enumerate().all(|(i, &b)| b == (i % 251) as u8));

    // One byte short is as corrupt as most of the file missing.
    let (out, _) = read(size as u64, size as u64 - 1, false);
    assert!(matches!(out, Err(FoldError::Corrupt(_))));

    // An empty file.
    let (out, _) = read(0, 0, true);
    assert_eq!(out.expect("empty file").len(), 0);
}
