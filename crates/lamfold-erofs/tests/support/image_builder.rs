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
        let first_inode = (table + 128 * devices.len() + 31) & !31;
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

/// Write `img` to `$LAMFOLD_DUMP_IMAGES/name` when the variable is set, so a
/// second reader (fsck.erofs) can check what the test built.
pub fn dump(name: &str, img: &[u8]) {
    if let Ok(dir) = std::env::var("LAMFOLD_DUMP_IMAGES") {
        std::fs::write(std::path::Path::new(&dir).join(name), img).unwrap();
    }
}
