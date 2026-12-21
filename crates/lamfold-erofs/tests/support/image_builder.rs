//! A minimal EROFS image builder for tests that need a layout no released mkfs
//! writes, or a hostile one. Images built here are HAND-BUILT: They show the
//! reader follows the format as the header and erofs-utils describe it, not that
//! a producer writes it. Tests that use it say so, and where an oracle can read
//! the layout (`fsck.erofs --extract`) the image is dumped for it with
//! `LAMFOLD_DUMP_IMAGES=DIR`.
//!
//! Layout: block 0 holds the boot area, the superblock at byte 1024, the device
//! table right after it, then the inodes; `meta_blocks` blocks of metadata in all,
//! then data blocks appended by [`Builder::data_blocks`]. Included with `#[path]`.

#![allow(dead_code)]

pub const MAGIC: u32 = 0xE0F5_E1E2;
pub const INCOMPAT_DEVICE_TABLE: u32 = 0x0008;
pub const INCOMPAT_CHUNKED: u32 = 0x0004;
pub const INCOMPAT_48BIT: u32 = 0x0080;
pub const INCOMPAT_METABOX: u32 = 0x0100;

pub const FLAT_PLAIN: u8 = 0;
pub const FLAT_INLINE: u8 = 2;
pub const CHUNK_BASED: u8 = 4;
pub const S_IFREG: u16 = 0o100_000;
pub const S_IFDIR: u16 = 0o040_000;

pub struct DeviceSlot {
    pub tag: Vec<u8>,
    pub blocks: u64,
    pub uniaddr: u64,
}

pub struct Builder {
    pub bs: usize,
    pub img: Vec<u8>,
    pub next_inode: usize,
    pub data: Vec<u8>,
    pub meta_blocks: usize,
    pub incompat: u32,
    pub root_nid: u64,
    pub devices: Vec<DeviceSlot>,
    pub sb_patches: Vec<(usize, Vec<u8>)>,
}

pub fn put(buf: &mut [u8], at: usize, bytes: &[u8]) {
    buf[at..at + bytes.len()].copy_from_slice(bytes);
}

impl Builder {
    pub fn new(blkszbits: u8, meta_blocks: usize, incompat: u32, devices: Vec<DeviceSlot>) -> Self {
        let bs = 1usize << blkszbits;
        let table = 1024 + 128;
        // Leave the 144-byte superblock (one extension slot) clear of the inodes.
        let first_inode = ((1024 + 144).max(table + 128 * devices.len()) + 31) & !31;
        assert!(first_inode < meta_blocks * bs, "metadata area too small");
        let mut b = Self {
            bs,
            img: vec![0; meta_blocks * bs],
            next_inode: first_inode,
            data: Vec::new(),
            meta_blocks,
            incompat,
            root_nid: 0,
            devices,
            sb_patches: Vec::new(),
        };
        b.sb_patches.push((12, vec![blkszbits]));
        b
    }

    /// Overwrite bytes of inode `nid` (offset from the inode's start).
    pub fn patch_inode(&mut self, nid: u64, at: usize, bytes: &[u8]) {
        put(&mut self.img, nid as usize * 32 + at, bytes);
    }

    /// A raw patch of the superblock (offset from the superblock's start), applied last.
    pub fn patch_sb(&mut self, at: usize, bytes: &[u8]) {
        self.sb_patches.push((at, bytes.to_vec()));
    }

    /// Append `bytes` padded to whole blocks; returns the first block's address
    /// on the main device.
    pub fn data_blocks(&mut self, bytes: &[u8]) -> u32 {
        let blk = self.meta_blocks + self.data.len() / self.bs;
        self.data.extend_from_slice(bytes);
        let pad = (self.bs - self.data.len() % self.bs) % self.bs;
        self.data.extend(std::iter::repeat_n(0, pad));
        blk as u32
    }

    /// Write an inode (compact, or extended when `extended`) followed by `tail`;
    /// returns its nid.
    pub fn inode(
        &mut self,
        extended: bool,
        mode: u16,
        size: u64,
        layout: u8,
        i_u: u32,
        tail: &[u8],
    ) -> u64 {
        let at = self.next_inode;
        let isize = if extended { 64 } else { 32 };
        let format = (u16::from(layout) << 1) | u16::from(extended);
        put(&mut self.img, at, &format.to_le_bytes());
        put(&mut self.img, at + 4, &mode.to_le_bytes());
        if extended {
            put(&mut self.img, at + 8, &size.to_le_bytes());
            put(&mut self.img, at + 44, &1u32.to_le_bytes());
        } else {
            put(&mut self.img, at + 6, &1u16.to_le_bytes());
            put(
                &mut self.img,
                at + 8,
                &u32::try_from(size).unwrap().to_le_bytes(),
            );
        }
        put(&mut self.img, at + 16, &i_u.to_le_bytes());
        put(&mut self.img, at + isize, tail);
        self.next_inode = (at + isize + tail.len() + 31) & !31;
        assert!(
            self.next_inode <= self.meta_blocks * self.bs,
            "out of metadata"
        );
        (at / 32) as u64
    }

    /// A regular file stored as chunks: `entries` are 4-byte block addresses
    /// (`indexes` false) or 8-byte indexes `(device_id, block address)`.
    /// `chunkbits` is log2 of blocks per chunk.
    pub fn chunked_file(
        &mut self,
        size: u64,
        chunkbits: u8,
        indexes: bool,
        entries: &[(u16, u64)],
    ) -> u64 {
        let mut format = u32::from(chunkbits);
        if indexes {
            format |= 0x20;
        }
        let mut tail = Vec::new();
        for &(dev, blk) in entries {
            if indexes {
                // startblk_hi, device_id, startblk_lo
                tail.extend_from_slice(&((blk >> 32) as u16).to_le_bytes());
                tail.extend_from_slice(&dev.to_le_bytes());
                tail.extend_from_slice(&(blk as u32).to_le_bytes());
            } else {
                tail.extend_from_slice(&(blk as u32).to_le_bytes());
            }
        }
        // The table is aligned to its entry size, and the inode (32 or 64 bytes)
        // is aligned to 32, so a compact inode needs 4 bytes of alignment only
        // when the unit is 8; the reader and mkfs both align from the inode end.
        let unit = if indexes { 8 } else { 4 };
        let end = self.next_inode + 32;
        let pad = (unit - end % unit) % unit;
        let mut padded = vec![0u8; pad];
        padded.extend_from_slice(&tail);
        self.inode(false, S_IFREG | 0o644, size, CHUNK_BASED, format, &padded)
    }

    /// A one-block directory of `entries` `(name, nid, file_type)`, `.` and `..`
    /// added; `self_nid` is the directory's own nid if known, else patched by the
    /// caller. Returns the nid.
    pub fn directory(&mut self, parent: Option<u64>, entries: &[(&str, u64, u8)]) -> u64 {
        // The nid isn't known until the inode is written; reserve it.
        let nid = (self.next_inode / 32) as u64;
        let mut all: Vec<(String, u64, u8)> = vec![
            (".".into(), nid, 2),
            ("..".into(), parent.unwrap_or(nid), 2),
        ];
        all.extend(entries.iter().map(|&(n, i, t)| (n.to_string(), i, t)));
        all.sort_by(|a, b| a.0.cmp(&b.0));
        let mut block = vec![0u8; self.bs];
        let mut nameoff = all.len() * 12;
        for (i, (name, id, ft)) in all.iter().enumerate() {
            put(&mut block, i * 12, &id.to_le_bytes());
            put(&mut block, i * 12 + 8, &(nameoff as u16).to_le_bytes());
            block[i * 12 + 10] = *ft;
            put(&mut block, nameoff, name.as_bytes());
            nameoff += name.len();
        }
        let blk = self.data_blocks(&block);
        let got = self.inode(false, S_IFDIR | 0o755, self.bs as u64, FLAT_PLAIN, blk, &[]);
        assert_eq!(got, nid);
        nid
    }

    /// A full-index compressed regular file with an encoded-extents index
    /// (`Z_EROFS_ADVISE_EXTENTS`). `records` are the raw record bytes, `recsz` 4,
    /// 8, 16 or 32; `count` goes in the header for the two larger sizes, and
    /// `lcbits_extra` (header byte 7) gives the lcluster size for the two smaller.
    pub fn ext_file(
        &mut self,
        size: u64,
        recsz: usize,
        count: u32,
        lcbits_extra: u8,
        extra_advise: u16,
        records: &[u8],
    ) -> u64 {
        let advise = 1u16 | (((recsz / 4).trailing_zeros() as u16) << 1) | extra_advise;
        let mut tail = vec![0u8; 8];
        put(&mut tail, 0, &count.to_le_bytes());
        put(&mut tail, 4, &advise.to_le_bytes());
        tail[7] = lcbits_extra;
        // The header starts at the next multiple of 8 after the inode, which the
        // inode already is; records follow at a multiple of recsz. A size past
        // 32 bits needs the extended inode.
        let extended = size > u64::from(u32::MAX);
        let header_end = self.next_inode + if extended { 64 } else { 32 } + 8;
        let pad = (recsz - header_end % recsz) % recsz;
        tail.extend(std::iter::repeat_n(0, pad));
        tail.extend_from_slice(records);
        self.inode(extended, S_IFREG | 0o644, size, 1, 0, &tail)
    }

    /// A full-index (legacy) compressed regular file: `records` are the 8-byte
    /// lcluster index entries, `advise` the map header's advise bits.
    pub fn full_index_file(&mut self, size: u64, advise: u16, records: &[u8]) -> u64 {
        let mut tail = vec![0u8; 16];
        put(&mut tail, 4, &advise.to_le_bytes());
        tail.extend_from_slice(records);
        self.inode(false, S_IFREG | 0o644, size, 1, 0, &tail)
    }

    pub fn finish(mut self) -> Vec<u8> {
        let blocks = (self.meta_blocks + self.data.len() / self.bs) as u32;
        let mut img = std::mem::take(&mut self.img);
        img.extend_from_slice(&self.data);
        let sb = 1024;
        put(&mut img, sb, &MAGIC.to_le_bytes());
        put(&mut img, sb + 14, &(self.root_nid as u16).to_le_bytes());
        put(&mut img, sb + 36, &blocks.to_le_bytes());
        put(&mut img, sb + 80, &self.incompat.to_le_bytes());
        if !self.devices.is_empty() {
            put(
                &mut img,
                sb + 86,
                &(self.devices.len() as u16).to_le_bytes(),
            );
            put(&mut img, sb + 88, &9u16.to_le_bytes());
            for (i, d) in self.devices.iter().enumerate() {
                let at = 1152 + i * 128;
                put(&mut img, at, &d.tag);
                put(&mut img, at + 64, &(d.blocks as u32).to_le_bytes());
                put(&mut img, at + 68, &(d.uniaddr as u32).to_le_bytes());
                if self.incompat & INCOMPAT_48BIT != 0 {
                    put(&mut img, at + 72, &((d.blocks >> 32) as u16).to_le_bytes());
                    put(&mut img, at + 74, &((d.uniaddr >> 32) as u16).to_le_bytes());
                }
            }
        }
        for (at, bytes) in &self.sb_patches {
            put(&mut img, sb + at, bytes);
        }
        img
    }
}

/// A source of `len` bytes that is zero except for the `(offset, bytes)` pieces,
/// so a test can put data at a 48-bit block address without 30 TiB of memory.
pub struct SparseSource {
    pub len: u64,
    pub pieces: Vec<(u64, Vec<u8>)>,
}

impl lamfold::BlockSource for SparseSource {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> lamfold::Result<()> {
        let end = offset
            .checked_add(buf.len() as u64)
            .filter(|&e| e <= self.len)
            .ok_or(lamfold::FoldError::Io("read past the end"))?;
        buf.fill(0);
        for (at, bytes) in &self.pieces {
            let (lo, hi) = (offset.max(*at), end.min(*at + bytes.len() as u64));
            if lo < hi {
                buf[(lo - offset) as usize..(hi - offset) as usize]
                    .copy_from_slice(&bytes[(lo - at) as usize..(hi - at) as usize]);
            }
        }
        Ok(())
    }
}

/// An LZ4 block that is one literal run: what a compressor emits for data it
/// couldn't shrink.
pub fn lz4_literals(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let n = data.len();
    out.push((n.min(15) as u8) << 4);
    if n >= 15 {
        let mut rest = n - 15;
        while rest >= 255 {
            out.push(255);
            rest -= 255;
        }
        out.push(rest as u8);
    }
    out.extend_from_slice(data);
    out
}

/// Write `img` to `$LAMFOLD_DUMP_IMAGES/name` when the variable is set, so a
/// second reader (fsck.erofs) can check what the test built.
pub fn dump(name: &str, img: &[u8]) {
    if let Ok(dir) = std::env::var("LAMFOLD_DUMP_IMAGES") {
        std::fs::write(std::path::Path::new(&dir).join(name), img).unwrap();
    }
}

/// One 8-byte full-index entry: `kind` 0 PLAIN, 1 HEAD1, 2 NONHEAD, 3 HEAD2.
pub fn lcluster_entry(
    kind: u16,
    flags: u16,
    clusterofs: u16,
    blkaddr_or_delta: [u16; 2],
) -> [u8; 8] {
    let mut e = [0u8; 8];
    put(&mut e, 0, &(kind | flags).to_le_bytes());
    put(&mut e, 2, &clusterofs.to_le_bytes());
    put(&mut e, 4, &blkaddr_or_delta[0].to_le_bytes());
    put(&mut e, 6, &blkaddr_or_delta[1].to_le_bytes());
    e
}
