//! Hand-assembled SquashFS 4.0 images with stored (uncompressed) blocks, so a
//! test can state any claim an image might make, and a source that records what
//! the reader asked it for.

#![allow(
    dead_code,
    reason = "each test binary uses its own part of the builder"
)]

use std::cell::RefCell;
use std::rc::Rc;

use lamfold::{BlockSource, FoldFrontend, NoVerifier, SliceSource, SubstrateCtx};
use lamfold_squash::SquashFs;

pub const BS: u32 = 4096;
pub const META: usize = 8192;
pub const NO_FRAG: u32 = 0xFFFF_FFFF;
pub const STORED: u32 = 1 << 24;
pub const DIR: u16 = 1;
pub const FILE: u16 = 2;
pub const LINK: u16 = 3;

/// One attribute as a list stores it.
pub fn attribute(kind: u16, name: &[u8], value: &[u8]) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend(kind.to_le_bytes());
    b.extend(u16::try_from(name.len()).unwrap().to_le_bytes());
    b.extend(name);
    b.extend(u32::try_from(value.len()).unwrap().to_le_bytes());
    b.extend(value);
    b
}

pub struct Entry {
    pub name: Vec<u8>,
    pub inode: u64,
    pub kind: u16,
}

pub fn entry(name: impl Into<Vec<u8>>, inode: u64, kind: u16) -> Entry {
    Entry {
        name: name.into(),
        inode,
        kind,
    }
}

/// One entry of a directory index.
#[derive(Clone)]
pub struct Point {
    pub at: u32,
    pub block: u32,
    pub name: Vec<u8>,
}

pub struct Image {
    pub block_size: u32,
    data: Vec<u8>,
    inodes: Vec<u8>,
    dirs: Vec<u8>,
    frags: Vec<(u64, u32)>,
    /// The xattr lists and shared values, and (reference, count) of each id.
    pub xattr_lists: Vec<u8>,
    pub xattr_ids: Vec<(u64, u32)>,
    /// The export table's references, for inode numbers from 1.
    pub exports: Vec<u64>,
    /// The id table.
    pub ids: Vec<u32>,
}

/// Where the metadata block holding logical byte `at` starts, relative to its
/// table: Every block before it is stored whole.
fn meta_block(at: usize) -> u32 {
    u32::try_from(at / META * (META + 2)).unwrap()
}

fn meta_table(out: &mut Vec<u8>, table: &[u8]) {
    for chunk in table.chunks(META) {
        out.extend((0x8000u16 | u16::try_from(chunk.len()).unwrap()).to_le_bytes());
        out.extend(chunk);
    }
}

impl Image {
    pub fn new() -> Self {
        Self {
            block_size: BS,
            data: Vec::new(),
            inodes: Vec::new(),
            dirs: Vec::new(),
            frags: Vec::new(),
            xattr_lists: Vec::new(),
            xattr_ids: Vec::new(),
            exports: Vec::new(),
            ids: vec![0],
        }
    }

    /// Append stored bytes to the data area and return their offset in the image.
    pub fn data(&mut self, bytes: &[u8]) -> u64 {
        let at = 96 + self.data.len() as u64;
        self.data.extend(bytes);
        at
    }

    pub fn fragment(&mut self, bytes: &[u8]) -> u32 {
        let at = self.data(bytes);
        self.frags
            .push((at, STORED | u32::try_from(bytes.len()).unwrap()));
        u32::try_from(self.frags.len() - 1).unwrap()
    }

    /// Append raw inode bytes and return the reference to them.
    pub fn inode(&mut self, bytes: &[u8]) -> u64 {
        let at = self.inodes.len();
        self.inodes.extend(bytes);
        (u64::from(meta_block(at)) << 16) | (at % META) as u64
    }

    fn header(kind: u16) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend(kind.to_le_bytes());
        b.extend(0o644u16.to_le_bytes());
        b.extend([0u8; 12]); // uid, gid, mtime, inode number
        b
    }

    /// A regular file with the basic inode. `sizes` are the block list words.
    pub fn file_inode(&mut self, size: u32, start: u64, frag: (u32, u32), sizes: &[u32]) -> u64 {
        let mut b = Self::header(2);
        b.extend(u32::try_from(start).unwrap().to_le_bytes());
        b.extend(frag.0.to_le_bytes());
        b.extend(frag.1.to_le_bytes());
        b.extend(size.to_le_bytes());
        for s in sizes {
            b.extend(s.to_le_bytes());
        }
        self.inode(&b)
    }

    /// A file stored as whole blocks, no fragment.
    pub fn file(&mut self, content: &[u8]) -> u64 {
        let mut sizes = Vec::new();
        let start = 96 + self.data.len() as u64;
        for chunk in content.chunks(self.block_size as usize) {
            self.data(chunk);
            sizes.push(STORED | u32::try_from(chunk.len()).unwrap());
        }
        self.file_inode(
            u32::try_from(content.len()).unwrap(),
            start,
            (NO_FRAG, 0),
            &sizes,
        )
    }

    pub fn symlink_inode(&mut self, claimed: u32, target: &[u8]) -> u64 {
        let mut b = Self::header(3);
        b.extend(1u32.to_le_bytes());
        b.extend(claimed.to_le_bytes());
        b.extend(target);
        self.inode(&b)
    }

    /// Append a listing; returns (block, offset, inode size field).
    pub fn listing(&mut self, entries: &[Entry]) -> (u32, u16, u32) {
        self.listing_with_points(entries).0
    }

    /// [`Image::listing`], and an index point for the first header that starts
    /// in each further metadata block, as a producer writes them.
    pub fn listing_with_points(&mut self, entries: &[Entry]) -> ((u32, u16, u32), Vec<Point>) {
        let at = self.dirs.len();
        let mut points = Vec::new();
        let mut indexed = at / META;
        let mut i = 0;
        while i < entries.len() {
            let start = entries[i].inode >> 16;
            let run = entries[i..]
                .iter()
                .take(256)
                .take_while(|e| e.inode >> 16 == start)
                .count();
            if self.dirs.len() / META > indexed {
                indexed = self.dirs.len() / META;
                points.push(Point {
                    at: u32::try_from(self.dirs.len() - at).unwrap(),
                    block: meta_block(self.dirs.len()),
                    name: entries[i].name.clone(),
                });
            }
            self.dirs
                .extend(u32::try_from(run - 1).unwrap().to_le_bytes());
            self.dirs
                .extend(u32::try_from(start).unwrap().to_le_bytes());
            self.dirs.extend(1u32.to_le_bytes());
            for e in &entries[i..i + run] {
                self.dirs.extend(((e.inode & 0xFFFF) as u16).to_le_bytes());
                self.dirs.extend(0u16.to_le_bytes());
                self.dirs.extend(e.kind.to_le_bytes());
                self.dirs
                    .extend(u16::try_from(e.name.len() - 1).unwrap().to_le_bytes());
                self.dirs.extend(&e.name);
            }
            i += run;
        }
        let place = (
            meta_block(at),
            (at % META) as u16,
            u32::try_from(self.dirs.len() - at + 3).unwrap(),
        );
        (place, points)
    }

    /// An extended directory inode with `points` as its index.
    pub fn indexed_dir(&mut self, (block, offset, size): (u32, u16, u32), points: &[Point]) -> u64 {
        let mut b = Self::header(8);
        b.extend(2u32.to_le_bytes());
        b.extend(size.to_le_bytes());
        b.extend(block.to_le_bytes());
        b.extend(1u32.to_le_bytes());
        b.extend(u16::try_from(points.len()).unwrap().to_le_bytes());
        b.extend(offset.to_le_bytes());
        b.extend(NO_FRAG.to_le_bytes());
        for p in points {
            b.extend(p.at.to_le_bytes());
            b.extend(p.block.to_le_bytes());
            b.extend(u32::try_from(p.name.len() - 1).unwrap().to_le_bytes());
            b.extend(&p.name);
        }
        self.inode(&b)
    }

    /// The reference the next inode appended will have.
    pub fn next_inode(&self) -> u64 {
        let at = self.inodes.len();
        (u64::from(meta_block(at)) << 16) | (at % META) as u64
    }

    /// Append listing bytes as given; returns (block, offset).
    pub fn raw_listing(&mut self, bytes: &[u8]) -> (u32, u16) {
        let at = self.dirs.len();
        self.dirs.extend(bytes);
        (meta_block(at), (at % META) as u16)
    }

    /// An extended directory inode over a listing described by the caller.
    pub fn dir_inode(&mut self, listing: (u32, u16, u32)) -> u64 {
        self.xattr_dir(listing, NO_FRAG)
    }

    /// The same with an xattr index.
    pub fn xattr_dir(&mut self, (block, offset, size): (u32, u16, u32), xattr: u32) -> u64 {
        let mut b = Self::header(8);
        b.extend(2u32.to_le_bytes()); // nlink
        b.extend(size.to_le_bytes());
        b.extend(block.to_le_bytes());
        b.extend(1u32.to_le_bytes()); // parent
        b.extend(0u16.to_le_bytes()); // index count
        b.extend(offset.to_le_bytes());
        b.extend(xattr.to_le_bytes());
        self.inode(&b)
    }

    /// Overwrite bytes of the inode at `inode_ref`, `field` bytes into it.
    fn patch(&mut self, inode_ref: u64, field: usize, bytes: &[u8]) {
        let block = (inode_ref >> 16) as usize / (META + 2);
        let at = block * META + (inode_ref & 0xFFFF) as usize + field;
        self.inodes[at..at + bytes.len()].copy_from_slice(bytes);
    }

    /// Give the inode at `inode_ref` the number `number`.
    pub fn number(&mut self, inode_ref: u64, number: u32) {
        self.patch(inode_ref, 12, &number.to_le_bytes());
    }

    /// Set the id table indexes of the inode at `inode_ref`.
    pub fn owner(&mut self, inode_ref: u64, uid: u16, gid: u16) {
        self.patch(inode_ref, 4, &uid.to_le_bytes());
        self.patch(inode_ref, 6, &gid.to_le_bytes());
    }

    /// Append `bytes` to the xattr lists and return the reference to them.
    pub fn xattr_bytes(&mut self, bytes: &[u8]) -> u64 {
        let at = self.xattr_lists.len();
        self.xattr_lists.extend(bytes);
        (u64::from(meta_block(at)) << 16) | (at % META) as u64
    }

    /// A list of `count` attributes; returns its xattr id.
    pub fn xattr_id(&mut self, list: &[u8], count: u32) -> u32 {
        let reference = self.xattr_bytes(list);
        self.xattr_ids.push((reference, count));
        u32::try_from(self.xattr_ids.len() - 1).unwrap()
    }

    pub fn dir(&mut self, entries: &[Entry]) -> u64 {
        let listing = self.listing(entries);
        self.dir_inode(listing)
    }

    pub fn finish(&self, root: u64) -> Vec<u8> {
        let mut img = vec![0u8; 96];
        img.extend(&self.data);
        let inode_start = img.len() as u64;
        meta_table(&mut img, &self.inodes);
        let dir_start = img.len() as u64;
        meta_table(&mut img, &self.dirs);

        let mut pointers = Vec::new();
        for chunk in self.frags.chunks(512) {
            pointers.push(img.len() as u64);
            let mut table = Vec::new();
            for (at, size) in chunk {
                table.extend(at.to_le_bytes());
                table.extend(size.to_le_bytes());
                table.extend([0u8; 4]);
            }
            meta_table(&mut img, &table);
        }
        let frag_start = img.len() as u64;
        for p in &pointers {
            img.extend(p.to_le_bytes());
        }

        let mut export_table = u64::MAX;
        if !self.exports.is_empty() {
            let mut pointers = Vec::new();
            for chunk in self.exports.chunks(1024) {
                pointers.push(img.len() as u64);
                let table: Vec<u8> = chunk.iter().flat_map(|r| r.to_le_bytes()).collect();
                meta_table(&mut img, &table);
            }
            export_table = img.len() as u64;
            for p in pointers {
                img.extend(p.to_le_bytes());
            }
        }

        let mut pointers = Vec::new();
        for chunk in self.ids.chunks(2048) {
            pointers.push(img.len() as u64);
            let table: Vec<u8> = chunk.iter().flat_map(|id| id.to_le_bytes()).collect();
            meta_table(&mut img, &table);
        }
        let id_start = img.len() as u64;
        for p in pointers {
            img.extend(p.to_le_bytes());
        }

        let mut xattr_table = u64::MAX;
        if !self.xattr_ids.is_empty() {
            let lists = img.len() as u64;
            meta_table(&mut img, &self.xattr_lists);
            let mut pointers = Vec::new();
            for chunk in self.xattr_ids.chunks(512) {
                pointers.push(img.len() as u64);
                let mut table = Vec::new();
                for (reference, count) in chunk {
                    table.extend(reference.to_le_bytes());
                    table.extend(count.to_le_bytes());
                    table.extend([0u8; 4]);
                }
                meta_table(&mut img, &table);
            }
            xattr_table = img.len() as u64;
            img.extend(lists.to_le_bytes());
            img.extend(u32::try_from(self.xattr_ids.len()).unwrap().to_le_bytes());
            img.extend([0u8; 4]);
            for p in pointers {
                img.extend(p.to_le_bytes());
            }
        }

        let used = img.len() as u64;
        let mut sb = Vec::new();
        sb.extend(0x7371_7368u32.to_le_bytes());
        let inodes = u32::try_from(self.exports.len()).unwrap().max(1);
        sb.extend(inodes.to_le_bytes());
        sb.extend(0u32.to_le_bytes()); // mtime
        sb.extend(self.block_size.to_le_bytes());
        sb.extend(u32::try_from(self.frags.len()).unwrap().to_le_bytes());
        sb.extend(1u16.to_le_bytes()); // gzip
        sb.extend((self.block_size.trailing_zeros() as u16).to_le_bytes());
        sb.extend(0u16.to_le_bytes()); // flags
        sb.extend(u16::try_from(self.ids.len()).unwrap().to_le_bytes());
        sb.extend(4u16.to_le_bytes());
        sb.extend(0u16.to_le_bytes());
        for v in [
            root,
            used,
            id_start,
            xattr_table,
            inode_start,
            dir_start,
            frag_start,
            export_table,
        ] {
            sb.extend(v.to_le_bytes());
        }
        img[..96].copy_from_slice(&sb);
        img
    }
}

/// Every read the reader made, as (offset, length).
pub type ReadLog = Rc<RefCell<Vec<(u64, usize)>>>;

pub struct Recorded<'a> {
    inner: SliceSource<'a>,
    log: ReadLog,
}

impl BlockSource for Recorded<'_> {
    fn len(&self) -> u64 {
        self.inner.len()
    }
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> lamfold::Result<()> {
        self.log.borrow_mut().push((offset, buf.len()));
        self.inner.read_at(offset, buf)
    }
}

pub fn with_cx<T>(f: impl FnOnce(&mut SubstrateCtx<'_>) -> T) -> T {
    f(&mut SubstrateCtx {
        verifier: &NoVerifier,
    })
}

pub fn open(img: &[u8]) -> lamfold::Result<SquashFs<Recorded<'_>>> {
    open_logged(img).map(|(fs, _)| fs)
}

pub fn open_logged(img: &[u8]) -> lamfold::Result<(SquashFs<Recorded<'_>>, ReadLog)> {
    let log = ReadLog::default();
    let src = Recorded {
        inner: SliceSource::new(img),
        log: log.clone(),
    };
    with_cx(|cx| SquashFs::open(src, cx)).map(|fs| (fs, log))
}

/// An image whose last inode block runs one byte past the inode table's claimed
/// end, and a fragment table that points at that block. Under the root, `g` is a
/// file whose fragment entry is read from the block, and `x` a file whose inode
/// is in it.
pub fn block_past_the_inode_table() -> Vec<u8> {
    let mut b = Image::new();
    let data: Vec<u8> = vec![7; 100];
    let frag = b.fragment(&data);
    // `x` lands in the second inode block, the last one in the table.
    let x = (META as u64 + 2) << 16;
    let g_at = b.next_inode();
    let g = b.file_inode(10, 0, (frag, 0), &[]);
    assert_eq!(g, g_at);
    let (block, offset, size) = b.listing(&[entry("g", g, FILE), entry("x", x, FILE)]);
    // The directory table is claimed to start a byte early, inside the last
    // inode block, and the listing's block makes up for it.
    let root = b.dir_inode((block + 1, offset, size));
    let used = b.next_inode() as usize;
    b.inode(&vec![0; META - used]);
    assert_eq!(b.file(b"y"), x);
    let mut img = b.finish(root);
    let field = |img: &[u8], at: usize| u64::from_le_bytes(img[at..at + 8].try_into().unwrap());
    let directories = field(&img, 72);
    img[72..80].copy_from_slice(&(directories - 1).to_le_bytes());
    // The fragment table points at that inode block.
    let pointers = field(&img, 80) as usize;
    let last = field(&img, 64) + META as u64 + 2;
    img[pointers..pointers + 8].copy_from_slice(&last.to_le_bytes());

    img
}
