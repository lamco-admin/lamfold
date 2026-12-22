//! Linux romfs reader, clean-roomed from the public `-rom1fs-` format.
//!
//! Layout: an 8-byte magic, big-endian 32-bit size + checksum, a NUL-terminated
//! volume name padded to 16 bytes; then a chain of file headers, each 16-byte
//! aligned: `next` (low 4 bits = type/exec, high bits = next header offset),
//! `info` (first child for a directory), `size`, checksum, a NUL-terminated name
//! padded to 16, then the file data. Everything is big-endian and uncompressed.

use alloc::string::String;
use alloc::vec::Vec;

use lamfold::{
    BlockSource, DirEntry, FileKind, FoldError, FoldFrontend, Metadata, NodeId, Result,
    SubstrateCtx,
};

const MAGIC: &[u8; 8] = b"-rom1fs-";
const MAX_NAME: usize = 256;
/// genromfs writes a hard link to a non-link header, so one hop is normal;
/// a longer chain is corrupt (and might be a loop).
const MAX_LINK_HOPS: usize = 8;
/// A symlink target is a path, and `PATH_MAX` on Linux is 4096. The header's
/// size field would otherwise size the allocation.
const MAX_SYMLINK: u64 = 4096;
/// The most headers one directory listing returns, as in `lamfold-erofs`.
const MAX_DIR_ENTRIES: u64 = 1 << 20;
/// The top bit of the type nibble in `next`.
const EXEC: u32 = 8;

// file types (low 3 bits of `next`); devices/fifo/socket (4..=7) fall
// through to FileKind::Other. A hard link (0) names its target's header in
// `info` and is resolved to it.
const FT_HARDLINK: u32 = 0;
const FT_DIRECTORY: u32 = 1;
const FT_REGULAR: u32 = 2;
const FT_SYMLINK: u32 = 3;

struct Header {
    next_off: u64,
    ftype: u32,
    executable: bool,
    info: u64,
    size: u64,
    name: String,
    data_off: u64,
}

/// A mounted romfs volume.
pub struct Romfs<S: BlockSource> {
    src: S,
    first_hdr: u64,
}

impl<S: BlockSource> Romfs<S> {
    fn read_header(&mut self, off: u64) -> Result<Header> {
        let avail = core::cmp::min((16 + MAX_NAME) as u64, self.src.len().saturating_sub(off));
        if avail < 16 {
            return Err(FoldError::Corrupt("romfs: truncated header"));
        }
        let mut buf = [0u8; 16 + MAX_NAME];
        let win = &mut buf[..avail as usize];
        self.src.read_at(off, win)?;
        let next_raw = be_u32(win, 0)?;
        let info = u64::from(be_u32(win, 4)?);
        let size = u64::from(be_u32(win, 8)?);
        let name_bytes = &win[16..];
        let nul = name_bytes
            .iter()
            .position(|&b| b == 0)
            .ok_or(FoldError::Corrupt("romfs: unterminated name"))?;
        let name = String::from_utf8_lossy(&name_bytes[..nul]).into_owned();
        Ok(Header {
            next_off: u64::from(next_raw & 0xFFFF_FFF0),
            ftype: next_raw & 7,
            executable: next_raw & EXEC != 0,
            info,
            size,
            data_off: off + 16 + align16(nul + 1) as u64,
            name,
        })
    }

    /// The header at `off`, with a hard link resolved to its target. Returns
    /// the target's offset too, which is the node a link stands for.
    fn resolved_header(&mut self, mut off: u64) -> Result<(u64, Header)> {
        for _ in 0..=MAX_LINK_HOPS {
            let h = self.read_header(off)?;
            if h.ftype != FT_HARDLINK {
                return Ok((off, h));
            }
            off = h.info;
        }
        Err(FoldError::Corrupt("romfs: hard link chain too long"))
    }

    /// The offset the header at `off` links to; 0 ends the chain.
    fn next_header(&mut self, off: u64) -> Result<u64> {
        if self.src.len().saturating_sub(off) < 16 {
            return Err(FoldError::Corrupt("romfs: truncated header"));
        }
        let mut raw = [0u8; 4];
        self.src.read_at(off, &mut raw)?;
        Ok(u64::from(u32::from_be_bytes(raw) & 0xFFFF_FFF0))
    }

    /// Follow the chain from `first` to its end without collecting anything, so
    /// a chain that loops or is too long is refused before the listing grows.
    /// Brent's cycle detection: Constant memory, and a loop costs a small
    /// multiple of its own length however large the image is.
    fn check_chain(&mut self, first: u64) -> Result<()> {
        let too_long = |count| FoldError::FileTooLarge {
            size: count,
            max: MAX_DIR_ENTRIES,
        };
        let (mut mark, mut o) = (first, first);
        let (mut power, mut lap, mut count) = (1u64, 0u64, 0u64);
        while o != 0 {
            o = self.next_header(o)?;
            count += 1;
            lap += 1;
            if o == mark && o != 0 {
                return Err(FoldError::Corrupt("romfs: directory chain loops"));
            }
            // Brent finds any loop of up to `MAX_DIR_ENTRIES` headers within
            // three times that many steps.
            if count > 3 * MAX_DIR_ENTRIES {
                return Err(too_long(count));
            }
            if lap == power {
                mark = o;
                power *= 2;
                lap = 0;
            }
        }
        if count > MAX_DIR_ENTRIES {
            return Err(too_long(count));
        }
        Ok(())
    }

    /// Permission bits. The format records the type and an executable flag
    /// and no permissions, so the rest is read for all, write for the owner.
    fn mode(h: &Header) -> u32 {
        let perm = if h.ftype == FT_SYMLINK { 0o777 } else { 0o644 };
        perm | if h.executable { 0o111 } else { 0 }
    }

    fn kind(ftype: u32) -> FileKind {
        match ftype {
            FT_DIRECTORY => FileKind::Directory,
            FT_REGULAR => FileKind::Regular,
            FT_SYMLINK => FileKind::Symlink,
            _ => FileKind::Other,
        }
    }
}

impl<S: BlockSource> FoldFrontend<S> for Romfs<S> {
    const TAG: &'static str = "romfs";

    fn probe(src: &mut S) -> Result<bool> {
        if src.len() < 16 {
            return Ok(false);
        }
        let mut m = [0u8; 8];
        src.read_at(0, &mut m)?;
        Ok(&m == MAGIC)
    }

    fn open(src: S, _cx: &mut SubstrateCtx<'_>) -> Result<Self> {
        let mut src = src;
        if src.len() < 16 {
            return Err(FoldError::Corrupt("romfs: shorter than header"));
        }
        let mut head = [0u8; 16 + MAX_NAME];
        let avail = core::cmp::min((16 + MAX_NAME) as u64, src.len()) as usize;
        src.read_at(0, &mut head[..avail])?;
        if &head[..8] != MAGIC {
            return Err(FoldError::Corrupt("romfs: bad magic"));
        }
        // volume name: NUL-terminated from byte 16, padded to 16.
        let nul = head[16..avail]
            .iter()
            .position(|&b| b == 0)
            .ok_or(FoldError::Corrupt("romfs: unterminated volume name"))?;
        let first_hdr = 16 + align16(nul + 1) as u64;
        Ok(Romfs { src, first_hdr })
    }

    fn root(&self) -> NodeId {
        // The first file header is the root directory's first entry ("."), and
        // its own `info` points back here — so it serves as the root node.
        self.first_hdr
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
        let (_, head) = self.resolved_header(dir)?;
        if head.ftype != FT_DIRECTORY {
            return Err(FoldError::NotDirectory);
        }
        let mut out = Vec::new();
        let mut o = head.info; // first child header
        self.check_chain(o)?;
        while o != 0 {
            let h = self.read_header(o)?;
            if h.name != "." && h.name != ".." {
                // A hard link stands for its target: Same node, same data.
                let (node, target) = self.resolved_header(o)?;
                out.try_reserve(1)
                    .map_err(|_| FoldError::Io("romfs: out of memory"))?;
                out.push(DirEntry {
                    name: h.name,
                    node,
                    kind: Self::kind(target.ftype),
                });
            }
            o = h.next_off;
        }
        Ok(out)
    }

    fn metadata(&mut self, node: NodeId, _cx: &mut SubstrateCtx<'_>) -> Result<Metadata> {
        let (_, h) = self.resolved_header(node)?;
        Ok(Metadata {
            kind: Self::kind(h.ftype),
            size: h.size,
            mode: Self::mode(&h),
        })
    }

    fn read_at(
        &mut self,
        node: NodeId,
        off: u64,
        buf: &mut [u8],
        _cx: &mut SubstrateCtx<'_>,
    ) -> Result<usize> {
        let (_, h) = self.resolved_header(node)?;
        if h.ftype == FT_DIRECTORY {
            return Err(FoldError::IsDirectory);
        }
        if off >= h.size {
            return Ok(0);
        }
        let n = core::cmp::min(buf.len() as u64, h.size - off) as usize;
        self.src.read_at(h.data_off + off, &mut buf[..n])?;
        Ok(n)
    }

    fn read_link(&mut self, node: NodeId, _cx: &mut SubstrateCtx<'_>) -> Result<Option<Vec<u8>>> {
        let (_, h) = self.resolved_header(node)?;
        if h.ftype != FT_SYMLINK {
            return Ok(None);
        }
        if h.size > MAX_SYMLINK {
            return Err(FoldError::FileTooLarge {
                size: h.size,
                max: MAX_SYMLINK,
            });
        }
        let mut target = Vec::new();
        target
            .try_reserve_exact(h.size as usize)
            .map_err(|_| FoldError::Io("romfs: out of memory"))?;
        target.resize(h.size as usize, 0);
        self.src.read_at(h.data_off, &mut target)?;
        Ok(Some(target))
    }
}

fn align16(n: usize) -> usize {
    (n + 15) & !15
}

fn be_u32(b: &[u8], o: usize) -> Result<u32> {
    b.get(o..o + 4)
        .and_then(|s| s.try_into().ok())
        .map(u32::from_be_bytes)
        .ok_or(FoldError::Corrupt("romfs: truncated u32"))
}
