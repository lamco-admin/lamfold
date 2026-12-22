//! Looping and oversized images, and the mode a header records. The images are
//! built here.

use std::cell::Cell;

use lamfold::{
    BlockSource, DirEntry, FoldError, FoldFrontend, NoVerifier, Result, SliceSource, SubstrateCtx,
};
use lamfold_romfs::Romfs;

const HARD_LINK: u32 = 0;
const DIRECTORY: u32 = 1;
const REGULAR: u32 = 2;
const SYMLINK: u32 = 3;
const EXEC: u32 = 8;
/// Where the root's own header starts: After the 16-byte preamble and a
/// 16-byte volume name.
const ROOT: u32 = 32;

fn cx() -> SubstrateCtx<'static> {
    SubstrateCtx {
        verifier: &NoVerifier,
    }
}

/// A header with a name of at most 15 bytes: 32 bytes of image.
fn header(next: u32, kind: u32, info: u32, size: u32, name: &str) -> [u8; 32] {
    let mut h = [0u8; 32];
    h[..4].copy_from_slice(&(next | kind).to_be_bytes());
    h[4..8].copy_from_slice(&info.to_be_bytes());
    h[8..12].copy_from_slice(&size.to_be_bytes());
    h[16..16 + name.len()].copy_from_slice(name.as_bytes());
    h
}

fn image(headers: &[[u8; 32]]) -> Vec<u8> {
    let mut out = b"-rom1fs-".to_vec();
    out.resize(ROOT as usize, 0);
    out[16] = b'v';
    out.extend(headers.iter().flatten());
    out
}

/// The offset of the `i`th header of an image.
fn at(i: usize) -> u32 {
    ROOT + 32 * i as u32
}

/// A root directory holding `files` empty files, the last of which links back to
/// the `back_to`th header (0 ends the chain).
fn chain(files: usize, back_to: u32) -> Vec<u8> {
    let mut headers = vec![header(0, DIRECTORY | EXEC, at(1), 0, ".")];
    for i in 1..=files {
        let next = if i == files { back_to } else { at(i + 1) };
        headers.push(header(next, REGULAR, 0, 0, "f"));
    }
    image(&headers)
}

fn list(bytes: &[u8]) -> Result<Vec<DirEntry>> {
    let mut fs = Romfs::open(SliceSource::new(bytes), &mut cx())?;
    let root = fs.root();
    fs.read_dir(root, &mut cx())
}

struct Counting<'a> {
    inner: SliceSource<'a>,
    reads: &'a Cell<usize>,
}

impl BlockSource for Counting<'_> {
    fn len(&self) -> u64 {
        self.inner.len()
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<()> {
        self.reads.set(self.reads.get() + 1);
        self.inner.read_at(offset, buf)
    }
}

#[test]
fn a_loop_is_found_without_walking_the_whole_image() {
    for (files, back_to) in [(1, at(1)), (5, at(1)), (100, at(60))] {
        // The image is far larger than the directory, as a hostile one can be.
        let mut bytes = chain(files, back_to);
        bytes.resize(1 << 20, 0);
        let reads = Cell::new(0);
        let source = Counting {
            inner: SliceSource::new(&bytes),
            reads: &reads,
        };
        let mut fs = Romfs::open(source, &mut cx()).unwrap();
        let root = fs.root();
        reads.set(0);
        let got = fs.read_dir(root, &mut cx());
        assert!(
            matches!(got, Err(FoldError::Corrupt("romfs: directory chain loops"))),
            "{files} files: {got:?}"
        );
        assert!(
            reads.get() <= 4 * files + 8,
            "{files} files cost {} reads",
            reads.get()
        );
    }
}

#[test]
fn long_chains_that_end_list_every_entry() {
    for files in [1, 2, 3, 64, 1000] {
        assert_eq!(list(&chain(files, 0)).unwrap().len(), files);
    }
}

#[test]
fn a_directory_is_capped_at_a_million_entries() {
    let max = 1 << 20;
    assert_eq!(list(&chain(max - 1, 0)).unwrap().len(), max - 1);
    let got = list(&chain(max + 1, 0)).map(|e| e.len());
    assert!(
        matches!(got, Err(FoldError::FileTooLarge { max: 1_048_576, .. })),
        "{got:?}"
    );
}

/// A symlink whose header claims `size` bytes of target.
fn symlink_claiming(size: u32) -> Vec<u8> {
    let mut bytes = image(&[
        header(0, DIRECTORY | EXEC, at(1), 0, "."),
        header(0, SYMLINK, 0, size, "l"),
    ]);
    bytes.resize(bytes.len() + 8192, b'x');
    bytes
}

#[test]
fn a_symlink_target_is_capped_at_4096_bytes() {
    let read = |bytes: &[u8]| {
        let mut fs = Romfs::open(SliceSource::new(bytes), &mut cx()).unwrap();
        fs.read_link(u64::from(at(1)), &mut cx())
            .map(|t| t.unwrap().len())
    };
    assert!(matches!(read(&symlink_claiming(4096)), Ok(4096)));
    for size in [4097, 512 << 20] {
        let got = read(&symlink_claiming(size));
        assert!(
            matches!(got, Err(FoldError::FileTooLarge { max: 4096, .. })),
            "{size}: {got:?}"
        );
    }
}

#[test]
fn mode_reports_permissions_with_the_exec_bit() {
    let bytes = image(&[
        header(at(1), DIRECTORY | EXEC, ROOT, 0, "."),
        header(at(2), REGULAR, 0, 0, "plain"),
        header(at(3), REGULAR | EXEC, 0, 0, "tool"),
        header(at(4), HARD_LINK, at(2), 0, "alias"),
        header(at(5), SYMLINK, 0, 0, "l"),
        header(at(6), 4, 0, 0, "blk"),
        header(at(7), 5, 0, 0, "chr"),
        header(at(8), 6, 0, 0, "sock"),
        header(0, 7, 0, 0, "fifo"),
    ]);
    let mut fs = Romfs::open(SliceSource::new(&bytes), &mut cx()).unwrap();
    let root = fs.root();
    assert_eq!(fs.metadata(root, &mut cx()).unwrap().mode, 0o755);
    let got: Vec<(String, u32)> = fs
        .read_dir(root, &mut cx())
        .unwrap()
        .into_iter()
        .map(|e| (e.name, fs.metadata(e.node, &mut cx()).unwrap().mode))
        .collect();
    let want = [
        ("plain", 0o644),
        ("tool", 0o755),
        ("alias", 0o755),
        ("l", 0o777),
        ("blk", 0o644),
        ("chr", 0o644),
        ("sock", 0o644),
        ("fifo", 0o644),
    ];
    assert_eq!(got, want.map(|(n, m)| (n.to_string(), m)));
}
