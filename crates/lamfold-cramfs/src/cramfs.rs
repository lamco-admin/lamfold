//! cramfs reader, clean-roomed from the public format (`cramfs_fs.h`).
//!
//! Layout: a 64-byte superblock whose tail is the 12-byte root inode; inodes are
//! bitfield-packed (`mode`/`uid` in word 0, `size`/`gid` in word 1, `namelen`
//! and `offset` — both in 4-byte units — in word 2); a name follows each inode.
//! A directory's data is a run of `inode + name` records; a file's data is a
//! per-page block index (one u32 end-offset per 4 KiB page) followed by the
//! zlib-compressed pages.

use alloc::string::String;
use alloc::vec::Vec;

use lamfold::{
    checked_block_len, checked_full_read_len, decode, BlockSource, Codec, DirEntry, FileKind,
    FoldError, FoldFrontend, Metadata, NodeId, Result, SubstrateCtx,
};

const MAGIC: u32 = 0x28CD_3D45;
const ROOT_INODE_OFF: u64 = 64;
const PAGE: u64 = 4096;
const FLAG_EXT_BLOCK_POINTERS: u32 = 0x0000_0800;
/// Flags that don't change how this reader has to parse: the low byte, holes,
/// wrong signature and shifted root offset. `cramfs_fs.h` says a reader refuses
/// any flag it doesn't know, because the layout may differ.
const SUPPORTED_FLAGS: u32 = 0x0000_00FF | 0x0000_0100 | 0x0000_0200 | 0x0000_0400;

/// A zero-filled buffer of an image-declared, already capped length.
fn zeroed(len: usize) -> Result<Vec<u8>> {
    // Filled a chunk at a time: `resize` writes byte by byte under fuzzer
    // instrumentation, which slows a directory walk several times over.
    const ZEROS: [u8; 512] = [0; 512];
    let mut v = Vec::new();
    v.try_reserve_exact(len)
        .map_err(|_| FoldError::Io("cramfs: out of memory"))?;
    while v.len() < len {
        v.extend_from_slice(&ZEROS[..(len - v.len()).min(ZEROS.len())]);
    }
    Ok(v)
}

struct CrInode {
    mode: u16,
    size: u64,
    namelen: usize,
    data_off: u64,
}

/// A mounted cramfs volume.
pub struct Cramfs<S: BlockSource> {
    src: S,
}

impl<S: BlockSource> Cramfs<S> {
    fn parse_inode(&mut self, off: u64) -> Result<CrInode> {
        let mut b = [0u8; 12];
        self.src.read_at(off, &mut b)?;
        let w0 = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        let w1 = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
        let w2 = u32::from_le_bytes([b[8], b[9], b[10], b[11]]);
        Ok(CrInode {
            mode: (w0 & 0xFFFF) as u16,
            size: u64::from(w1 & 0x00FF_FFFF),
            namelen: (w2 & 0x3F) as usize * 4,
            data_off: u64::from(w2 >> 6) * 4,
        })
    }

    fn kind(mode: u16) -> FileKind {
        match mode & 0xF000 {
            0x8000 => FileKind::Regular,
            0x4000 => FileKind::Directory,
            0xA000 => FileKind::Symlink,
            _ => FileKind::Other,
        }
    }

    /// Copy the file or symlink data at `off` into `buf` and return how many
    /// bytes were filled. Only the pages that cover the window are inflated, so
    /// reading a file in pieces costs what reading it in one call does.
    ///
    /// A page that inflates to less than its share of the inode's size ends the
    /// read at its last byte: Nothing from a later page follows a gap.
    fn read_pages(&mut self, inode: &CrInode, off: u64, buf: &mut [u8]) -> Result<usize> {
        let size = checked_full_read_len(inode.size)? as u64;
        let window = size.saturating_sub(off).min(buf.len() as u64) as usize;
        if window == 0 {
            return Ok(0);
        }
        let first = off / PAGE;
        let last = (off + window as u64 - 1) / PAGE;

        // Block index: One u32 end-offset per page, and a page starts where the
        // one before it ends. Only the window's entries are read.
        let from = first.saturating_sub(1);
        let mut idx = zeroed((last - from + 1) as usize * 4)?;
        self.src.read_at(inode.data_off + from * 4, &mut idx)?;
        let (entries, _) = idx.as_chunks::<4>();
        let mut ends = entries.iter().map(|&e| u64::from(u32::from_le_bytes(e)));
        let mut start = if first == 0 {
            inode.data_off + inode.size.div_ceil(PAGE) * 4
        } else {
            ends.next()
                .ok_or(FoldError::Corrupt("cramfs: short block index"))?
        };

        let mut filled = 0;
        for (page, end) in (first..=last).zip(ends) {
            let page_off = page * PAGE;
            let page_len = (size - page_off).min(PAGE) as usize;
            let skip = (off + filled as u64 - page_off) as usize;
            let take = (page_len - skip).min(window - filled);
            let out = &mut buf[filled..filled + take];
            if end < start {
                return Err(FoldError::Corrupt("cramfs: block pointer runs backward"));
            }
            if end == start {
                // a hole: the page is all zeros
                out.fill(0);
            } else {
                // `end` is an on-disk pointer: bound the buffer by the image and by
                // the substrate's block cap before allocating for it.
                if end > self.src.len() {
                    return Err(FoldError::Corrupt("cramfs: block past end of image"));
                }
                let mut comp = zeroed(checked_block_len(end - start)?)?;
                self.src.read_at(start, &mut comp)?;
                let data = decode(Codec::Zlib, &comp, page_len)?;
                // The inode's size is a claim, so `skip` may lie past the data.
                let have = data.get(skip..).unwrap_or(&[]);
                let n = take.min(have.len());
                out[..n].copy_from_slice(&have[..n]);
                if data.len() < page_len {
                    return Ok(filled + n);
                }
            }
            filled += take;
            start = end;
        }
        Ok(filled)
    }
}

impl<S: BlockSource> FoldFrontend<S> for Cramfs<S> {
    const TAG: &'static str = "cramfs";

    fn probe(src: &mut S) -> Result<bool> {
        if src.len() < ROOT_INODE_OFF + 12 {
            return Ok(false);
        }
        let mut m = [0u8; 4];
        src.read_at(0, &mut m)?;
        Ok(u32::from_le_bytes(m) == MAGIC)
    }

    fn open(src: S, _cx: &mut SubstrateCtx<'_>) -> Result<Self> {
        let mut src = src;
        if src.len() < ROOT_INODE_OFF + 12 {
            return Err(FoldError::Corrupt("cramfs: shorter than superblock"));
        }
        let mut head = [0u8; 12];
        src.read_at(0, &mut head)?;
        let magic = u32::from_le_bytes([head[0], head[1], head[2], head[3]]);
        if magic != MAGIC {
            return Err(if magic.swap_bytes() == MAGIC {
                FoldError::Unsupported("cramfs: big-endian image")
            } else {
                FoldError::Corrupt("cramfs: bad magic")
            });
        }
        let flags = u32::from_le_bytes([head[8], head[9], head[10], head[11]]);
        if flags & FLAG_EXT_BLOCK_POINTERS != 0 {
            return Err(FoldError::Unsupported(
                "cramfs: EXT_BLOCK_POINTERS extension",
            ));
        }
        if flags & !SUPPORTED_FLAGS != 0 {
            return Err(FoldError::Unsupported("cramfs: unknown superblock flags"));
        }
        Ok(Cramfs { src })
    }

    fn root(&self) -> NodeId {
        ROOT_INODE_OFF
    }

    fn lookup(
        &mut self,
        dir: NodeId,
        name: &str,
        cx: &mut SubstrateCtx<'_>,
    ) -> Result<Option<NodeId>> {
        Ok(self
            .read_dir(dir, cx)?
            .into_iter()
            .find(|e| e.name == name)
            .map(|e| e.node))
    }

    fn read_dir(&mut self, dir: NodeId, _cx: &mut SubstrateCtx<'_>) -> Result<Vec<DirEntry>> {
        let inode = self.parse_inode(dir)?;
        if Self::kind(inode.mode) != FileKind::Directory {
            return Err(FoldError::NotDirectory);
        }
        let end = inode.data_off + inode.size;
        let mut out = Vec::new();
        let mut p = inode.data_off;
        while p < end {
            let child = self.parse_inode(p)?;
            let mut name = zeroed(child.namelen)?;
            self.src.read_at(p + 12, &mut name)?;
            let name = name.split(|&b| b == 0).next().unwrap_or(&name);
            if name.contains(&b'/') {
                return Err(FoldError::Corrupt("cramfs: slash in a name"));
            }
            if !matches!(name, b"" | b"." | b"..") {
                out.try_reserve(1)
                    .map_err(|_| FoldError::Io("cramfs: out of memory"))?;
                out.push(DirEntry {
                    name: String::from_utf8_lossy(name).into_owned(),
                    node: p,
                    kind: Self::kind(child.mode),
                });
            }
            p += 12 + child.namelen as u64;
        }
        Ok(out)
    }

    fn metadata(&mut self, node: NodeId, _cx: &mut SubstrateCtx<'_>) -> Result<Metadata> {
        let inode = self.parse_inode(node)?;
        Ok(Metadata {
            kind: Self::kind(inode.mode),
            size: inode.size,
            mode: u32::from(inode.mode) & 0o7777,
        })
    }

    fn read_at(
        &mut self,
        node: NodeId,
        off: u64,
        buf: &mut [u8],
        _cx: &mut SubstrateCtx<'_>,
    ) -> Result<usize> {
        let inode = self.parse_inode(node)?;
        if Self::kind(inode.mode) == FileKind::Directory {
            return Err(FoldError::IsDirectory);
        }
        self.read_pages(&inode, off, buf)
    }

    fn read_link(&mut self, node: NodeId, _cx: &mut SubstrateCtx<'_>) -> Result<Option<Vec<u8>>> {
        let inode = self.parse_inode(node)?;
        if Self::kind(inode.mode) != FileKind::Symlink {
            return Ok(None);
        }
        let mut target = zeroed(checked_full_read_len(inode.size)?)?;
        let n = self.read_pages(&inode, 0, &mut target)?;
        target.truncate(n);
        Ok(Some(target))
    }
}
