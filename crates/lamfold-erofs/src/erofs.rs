//! EROFS reader, clean-roomed from the public on-disk format (kernel
//! `erofs_fs.h` is SPDX MIT).
//!
//! Layout: a 128-byte superblock at byte 1024; inodes addressed by `nid`
//! (`inode = (meta_blkaddr << blkszbits) + nid*32`), in a 32-byte compact or
//! 64-byte extended form; file/dir data in `FLAT_PLAIN` (contiguous at a block
//! address) or `FLAT_INLINE` (whole blocks at a block address, the final partial
//! block packed in-line right after the inode), `CHUNK_BASED` (a table of chunk
//! addresses) or one of the compressed layouts (see `zmap`). Directory data is
//! an array of 12-byte dirents followed by their names.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;

use lamfold::{
    BlockSource, DirEntry, FileKind, FoldError, FoldFrontend, Metadata, NodeId, Result,
    SubstrateCtx,
};

use crate::crc32c;
use crate::device::{self, DeviceInfo, ExtraDevice};
use crate::extent_cache::{ExtentCache, IndexWindow};
use crate::pcluster::{decode_extent, zeroed_buffer, DecodeContext};
use crate::policy::{CompressionAlgorithm, ReadPolicy};
use crate::xattr::{find_external_data, Area, ExternalData, InlineXattrs, XattrAreas};
use crate::zmap::{Cursor, Extent, Origin, ZGeometry, LC_PLAIN, PCLUSTER_MAX_ENCODED};

const SUPER_OFFSET: u64 = 1024;
/// Block sizes run from 512 bytes. erofs-utils accepts up to a limit it is built
/// with (4 KiB unless configured otherwise, 64 KiB is the largest tested here),
/// and the format names none, so this reader reads every block size it can test
/// and refuses larger ones, up to the 16 MiB (`blkszbits` 24) past which a
/// superblock is implausible.
const MIN_BLKSZBITS: u8 = 9;
const MAX_BLKSZBITS: u8 = 16;
const MAGIC: u32 = 0xE0F5_E1E2;

// Superblock fields read at open, as offsets into the 128-byte superblock.
const SB_CHECKSUM: usize = 4;
const SB_FEATURE_COMPAT: usize = 8;
const SB_XATTR_BLKADDR: usize = 44;
const SB_FEATURE_INCOMPAT: usize = 80;
const SB_XATTR_PREFIX_COUNT: usize = 91;
const SB_XATTR_PREFIX_START: usize = 92;
const SB_EXTRA_DEVICES: usize = 86;
const SB_DEVT_SLOTOFF: usize = 88;
const SB_PACKED_NID: usize = 96;
/// With the 48-bit layout: the root's nid when non-zero (else the 16-bit one).
const SB_ROOTNID_8B: usize = 112;
/// The METABOX inode's nid, in the first superblock extension slot, which only a
/// superblock with `sb_extslots` of 1 or more has.
const SB_METABOX_NID: u64 = 128;
/// A nid with this bit set (`EROFS_DIRENT_NID_METABOX_BIT`) names an inode kept
/// in the metabox, at byte `(nid & mask) * 32` of the metabox inode's data.
const NID_METABOX_BIT: u64 = 1 << 63;
const NID_MASK: u64 = NID_METABOX_BIT - 1;

// `feature_incompat` bits. Three values carry two features each (0x2 is
// COMPR_CFGS and BIG_PCLUSTER, 0x8 DEVICE_TABLE and COMPR_HEAD2, 0x20 FRAGMENTS
// and DEDUPE), so for those the superblock fields decide: an extra device
// count for the device table, a packed inode number for fragments.
/// `feature_compat` bit 0: The superblock carries a CRC-32C.
const COMPAT_SB_CHKSUM: u32 = 0x0000_0001;
/// `feature_compat` bit 3: The shared xattr area is in the metabox.
const COMPAT_SHARED_EA_IN_METABOX: u32 = 0x0000_0008;
/// `feature_compat` bit 4: The long xattr prefixes are stored plain on the main device.
const COMPAT_PLAIN_XATTR_PFX: u32 = 0x0000_0010;
/// `Z_EROFS_LZMA_MAX_DICT_SIZE` in `erofs_fs.h`: eight times the 1 MiB pcluster
/// cap. A larger LZMA dictionary in the superblock config is corrupt.
const LZMA_MAX_DICT_SIZE: u32 = 8 << 20;
/// `FRAGMENTS`, which shares its bit with `DEDUPE`: A volume that only
/// deduplicates sets the bit and leaves `packed_nid` zero.
const INCOMPAT_FRAGMENTS: u32 = 0x0020;
/// `COMPR_CFGS`, which shares its bit with `BIG_PCLUSTER`: The superblock's
/// bytes 84 and 85 are a bitmap of algorithms, each with a config after the
/// superblock. Without it they are `lz4_max_distance`.
const INCOMPAT_COMPR_CFGS: u32 = 0x0002;
/// `DEVICE_TABLE`, which shares its bit with `COMPR_HEAD2`: The superblock's
/// `extra_devices` and `devt_slotoff` mean something only when it is set.
const INCOMPAT_DEVICE_TABLE: u32 = 0x0008;
const INCOMPAT_48BIT: u32 = 0x0080;
const INCOMPAT_METABOX: u32 = 0x0100;
const INCOMPAT_KNOWN: u32 = 0x01ff;

// datalayout (bits 1..=3 of i_format)
const FLAT_PLAIN: u8 = 0;
const FLAT_INLINE: u8 = 2;
/// Chunk-based (`mkfs.erofs --chunksize`, composefs): The data sits in chunks
/// of `block size << (format & CHUNK_BLKBITS_MASK)` bytes, located through a
/// table after the inode.
const CHUNK_BASED: u8 = 4;
const CHUNK_BLKBITS_MASK: u16 = 0x001f;
/// 8-byte chunk indexes rather than 4-byte block addresses.
const CHUNK_INDEXES: u16 = 0x0020;
const CHUNK_48BIT: u16 = 0x0040;
const CHUNK_FORMAT_ALL: u16 = 0x007f;
/// A chunk at this block address is a hole: It reads as zeros.
const NULL_BLKADDR: u64 = u64::MAX;
/// Block addresses are 32 bits, or 48 with the 48-bit layout.
const ADDR_MASK_32: u64 = (1 << 32) - 1;
const ADDR_MASK_48: u64 = (1 << 48) - 1;
/// `EROFS_I_ALL`: The `i_format` bits that mean something. Bit 4 is NLINK_1 on
/// non-directories and DOT_OMITTED on directories.
const I_FORMAT_ALL: u16 = 0x1f;
const I_FORMAT_NLINK_1_OR_DOT_OMITTED: u16 = 0x10;
/// The most bytes a directory may claim. A directory of this size lists about
/// five million entries at the format's 12-byte minimum, far more than any real
/// one (a 60,000-entry directory is 2.5 MB).
const MAX_DIR_BYTES: u64 = 64 << 20;
/// The most bytes a symlink target may claim. `PATH_MAX` is 4096; the cap is
/// the largest block size.
const MAX_SYMLINK_BYTES: u64 = 64 << 10;
/// Directory data is read and parsed this many bytes at a time. A multiple of
/// every block size, so each window holds whole directory blocks.
const DIR_WINDOW: u64 = 64 << 10;

/// Compressed bytes one call may read beyond the share its output earns. An
/// extent encodes to at most 1 MiB, so this covers the partly wanted extents at
/// either end of a read, and short ones such as a file's tail.
const ENCODED_FLOOR: u64 = 16 * PCLUSTER_MAX_ENCODED;
/// Parsed inodes kept; the map is cleared when it fills, since a parse is two
/// small reads.
const INODE_CACHE_MAX: usize = 16 << 10;
const COMPRESSED_FULL: u8 = 1;
// COMPRESSED_COMPACT (3) is the bit-packed `mkfs.erofs` default index.
const COMPRESSED_COMPACT: u8 = 3;

// EROFS compression-config region: `available_compr_algs` bitmap, then the per-algo
// config blobs right after the 128-byte superblock.
const COMPR_ALGS_OFF: u64 = 1024 + 84;
/// The superblock is 128 bytes plus `sb_extslots` slots of 16; the configs
/// follow it.
const SB_EXTSLOTS: usize = 13;
const SB_BASE_SIZE: u64 = 128;
const SB_EXTSLOT_SIZE: u64 = 16;
const COMPR_ALG_LZMA_BIT: u16 = 0x0002;
/// Algorithm number of LZMA in the superblock's `available_compr_algs` bitmap.
const ALGO_LZMA_BIT: u32 = 1;

struct ErofsInode {
    kind: FileKind,
    size: u64,
    mode: u16,
    layout: u8,
    /// The inode's `i_u` and, with the 48-bit layout, the block address's high
    /// half from `i_nb`; for a chunk-based inode the low 16 bits are the chunk
    /// format.
    raw_blkaddr: u64,
    inline_off: u64,
    /// The compression map header, parsed on the first read of a compressed inode.
    zgeo: Option<ZGeometry>,
    zcursor: Cursor,
    /// The inode, and so its header, xattrs, index and inline data, is in the
    /// metabox rather than the metadata area.
    in_box: bool,
    /// Where the inline xattr area starts and how long it is (0 for none).
    xattr_off: u64,
    xattr_size: u64,
    /// Whether the file's data is outside the image, once checked.
    external: Option<Option<ExternalData>>,
}

/// A mounted EROFS volume.
pub struct Erofs<S: BlockSource> {
    src: S,
    block_size: u64,
    blkszbits: u8,
    meta_off: u64,
    root_nid: u64,
    /// Inodes parsed so far, keyed by nid. Trimmed only between public calls,
    /// so a call never loses an inode it's working on.
    inodes: BTreeMap<u64, ErofsInode>,
    /// Decoded pclusters, bounded by the policy's byte cap.
    extents: ExtentCache,
    /// Recently read blocks of compression index.
    index: IndexWindow,
    /// One pcluster's encoded blocks, reused between reads (at most 1 MiB).
    scratch: Vec<u8>,
    policy: ReadPolicy,
    /// Bytes decoded since the current public call began.
    decoded_in_call: u64,
    /// The pclusters counted in `decoded_in_call`, as `(nid, start, length)`.
    charged: BTreeSet<(u64, u64, u64)>,
    /// Bytes this call has asked of compressed files.
    asked_in_call: u64,
    /// Compressed bytes this call has read to serve them.
    encoded_in_call: u64,
    /// MicroLZMA window from `z_erofs_lzma_cfgs`, parsed once at open. `None` when
    /// the volume declares no LZMA or an unvalidated config `format`, which makes
    /// any LZMA-head inode surface a clean `Unsupported` rather than a guess.
    lzma_dict_size: Option<u32>,
    /// Where the compression configs start: after the superblock and its
    /// extension slots.
    compr_cfgs_off: u64,
    xattr_areas: XattrAreas,
    /// The packed inode that holds file tails and, with `-E all-fragments`,
    /// whole small files; `None` when the volume has none.
    packed_nid: Option<u64>,
    /// The device table, in device id order (id 1 is index 0), each with the
    /// source the caller attached for it.
    devices: Vec<ExtraDevice<S>>,
    /// Applied to a chunk index's device id before it is used.
    device_id_mask: u16,
    /// The 48-bit layout: block addresses in inodes and chunk indexes have a
    /// high half.
    bits48: bool,
    /// The metabox inode's nid and size, for a volume that has one.
    metabox: Option<(u64, u64)>,
    compat: u32,
}

/// The byte offset of block `blk` of a device. A 48-bit block address times a
/// 64 KiB block overflows 64 bits, which a hostile image can ask for.
fn block_offset(blk: u64, block_size: u64) -> Result<u64> {
    blk.checked_mul(block_size)
        .ok_or(FoldError::Corrupt("erofs: block address out of range"))
}

/// The metadata a compressed inode's index and an inode's xattrs are read from,
/// as a source: The main device, or the metabox. It lets the code that walks
/// those structures stay ignorant of where they are.
struct MetaView<'a, S: BlockSource> {
    fs: &'a mut Erofs<S>,
    in_box: bool,
}

impl<S: BlockSource> BlockSource for MetaView<'_, S> {
    fn len(&self) -> u64 {
        if self.in_box {
            self.fs.metabox.map_or(0, |(_, size)| size)
        } else {
            self.fs.src.len()
        }
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<()> {
        self.fs.read_index(self.in_box, offset, buf)
    }
}

/// Both operands come from the image (a block address and a file offset up to
/// the inode's claimed size), so a hostile volume can make the sum wrap.
fn offset_on_disk(base: u64, delta: u64) -> Result<u64> {
    base.checked_add(delta)
        .ok_or(FoldError::Corrupt("erofs: data offset out of range"))
}

impl<S: BlockSource> Erofs<S> {
    /// Start a public call on `nid`: A fresh decode budget, and room in the
    /// inode cache for the inodes the call parses. The metabox inode stays,
    /// because metadata reads need it without naming it.
    fn begin_call(&mut self, nid: u64) -> Result<()> {
        self.reset_budget();
        if self.inodes.len() >= INODE_CACHE_MAX {
            let metabox = self.metabox.map(|(nid, _)| nid);
            self.inodes.retain(|&nid, _| Some(nid) == metabox);
        }
        self.parse_inode(nid)
    }

    fn reset_budget(&mut self) {
        self.decoded_in_call = 0;
        self.charged.clear();
        self.asked_in_call = 0;
        self.encoded_in_call = 0;
    }

    /// Count the pcluster `ext` of `nid` against the call's decode budget, once
    /// per call and whether or not it's cached, so the cache can't decide
    /// whether a read fits. The metabox is metadata and isn't counted.
    ///
    /// The compressed bytes are held in proportion to the bytes asked for.
    /// Extent records can put every output byte in an extent of its own, each
    /// over 1 MiB of compressed data, so a small image could otherwise cost a
    /// megabyte of device reads per byte of file. A real extent covers at least a
    /// block, which gives the ratio.
    fn charge(&mut self, nid: u64, ext: &Extent) -> Result<()> {
        if self.metabox.is_some_and(|(metabox, _)| metabox == nid)
            || !self.charged.insert((nid, ext.la, ext.llen))
        {
            return Ok(());
        }
        self.encoded_in_call = self.encoded_in_call.saturating_add(ext.plen);
        let per_byte = PCLUSTER_MAX_ENCODED / self.block_size.max(1);
        let earned = self.asked_in_call.saturating_mul(per_byte);
        if self.encoded_in_call > ENCODED_FLOOR.saturating_add(earned) {
            return Err(FoldError::Corrupt(
                "erofs: extents hold far more compressed data than they return",
            ));
        }
        let max = self.policy.max_decoded_bytes_per_call;
        self.decoded_in_call = self.decoded_in_call.saturating_add(ext.llen);
        if self.decoded_in_call > max {
            return Err(FoldError::FileTooLarge {
                size: self.decoded_in_call,
                max,
            });
        }
        Ok(())
    }

    /// [`Self::read_meta`] through the index window.
    fn read_index(&mut self, in_box: bool, off: u64, buf: &mut [u8]) -> Result<()> {
        let limit = if in_box {
            self.metabox.map_or(0, |(_, size)| size)
        } else {
            self.src.len()
        };
        let bs = self.block_size;
        let mut done = 0;
        while done < buf.len() {
            let at = offset_on_disk(off, done as u64)?;
            let start = at - at % bs;
            let skip = (at - start) as usize;
            if self.index.get(in_box, start).is_none() {
                let mut block = Vec::new();
                zeroed_buffer(&mut block, limit.saturating_sub(start).min(bs))?;
                // A block that can't be read whole may still hold the bytes asked for.
                if block.len() <= skip || self.read_meta(in_box, start, &mut block).is_err() {
                    return self.read_meta(in_box, off, buf);
                }
                self.index.insert(in_box, start, block);
            }
            let Some(from) = self.index.get(in_box, start).and_then(|b| b.get(skip..)) else {
                return self.read_meta(in_box, off, buf);
            };
            if from.is_empty() {
                return self.read_meta(in_box, off, buf);
            }
            let out = buf.get_mut(done..).unwrap_or_default();
            let n = from.len().min(out.len());
            out[..n].copy_from_slice(&from[..n]);
            done += n;
        }
        Ok(())
    }

    fn parse_inode(&mut self, nid: u64) -> Result<()> {
        if self.inodes.contains_key(&nid) {
            return Ok(());
        }
        // `nid` is an attacker-controlled `le_u64` straight from a dirent, so guard
        // the inode-offset arithmetic — an out-of-range nid must surface as Corrupt,
        // not panic (debug / overflow-checked builds) or wrap (release).
        let in_box = nid & NID_METABOX_BIT != 0;
        let slot = (nid & NID_MASK)
            .checked_mul(32)
            .ok_or(FoldError::Corrupt("erofs: inode offset overflow"))?;
        let off = if in_box {
            slot
        } else {
            self.meta_off
                .checked_add(slot)
                .ok_or(FoldError::Corrupt("erofs: inode offset overflow"))?
        };
        let mut hdr = [0u8; 64];
        // compact inodes are 32 B; read 32 first, then the rest if extended.
        self.read_meta(in_box, off, &mut hdr[..32])?;
        let format = le_u16(&hdr, 0)?;
        if format & !I_FORMAT_ALL != 0 {
            return Err(FoldError::Unsupported("erofs: unsupported i_format bits"));
        }
        let extended = format & 1 != 0;
        let inode_size = if extended { 64 } else { 32 };
        if extended {
            self.read_meta(in_box, offset_on_disk(off, 32)?, &mut hdr[32..64])?;
        }
        let xattr_icount = le_u16(&hdr, 2)?;
        let xattr_size = if xattr_icount == 0 {
            0u64
        } else {
            12 + (u64::from(xattr_icount) - 1) * 4
        };
        let mode = le_u16(&hdr, 4)?;
        let size = if extended {
            le_u64(&hdr, 8)?
        } else {
            u64::from(le_u32(&hdr, 8)?)
        };
        let layout = ((format >> 1) & 7) as u8;
        let kind = match mode & 0xF000 {
            0x8000 => FileKind::Regular,
            0x4000 => FileKind::Directory,
            0xA000 => FileKind::Symlink,
            _ => FileKind::Other,
        };
        // The high half of a 48-bit block address is `i_nb`. A compact inode keeps
        // its link count there unless it is a non-directory with NLINK_1 set, so
        // those are the only compact ones with a high half (erofs-utils
        // `erofs_read_inode_from_disk`).
        let has_hi = self.bits48
            && (extended
                || (kind != FileKind::Directory && format & I_FORMAT_NLINK_1_OR_DOT_OMITTED != 0));
        let lo = u64::from(le_u32(&hdr, 16)?);
        let mut raw_blkaddr = if has_hi {
            lo | u64::from(le_u16(&hdr, 6)?) << 32
        } else {
            lo
        };
        let addr_mask = if has_hi { ADDR_MASK_48 } else { ADDR_MASK_32 };
        if layout == FLAT_PLAIN
            && matches!(
                kind,
                FileKind::Regular | FileKind::Directory | FileKind::Symlink
            )
            && (raw_blkaddr ^ NULL_BLKADDR) & addr_mask == 0
        {
            raw_blkaddr = NULL_BLKADDR;
        }
        let inline_off = off
            .checked_add(inode_size)
            .and_then(|x| x.checked_add(xattr_size))
            .ok_or(FoldError::Corrupt("erofs: inode offset overflow"))?;
        self.inodes.insert(
            nid,
            ErofsInode {
                kind,
                size,
                mode,
                layout,
                raw_blkaddr,
                inline_off,
                zgeo: None,
                zcursor: Cursor::default(),
                in_box,
                xattr_off: off + inode_size,
                xattr_size,
                external: None,
            },
        );
        Ok(())
    }

    fn inode(&self, nid: u64) -> Result<&ErofsInode> {
        self.inodes.get(&nid).ok_or(FoldError::NotFound)
    }

    /// Fill `buf` from the metadata stream `in_box` selects: The main device, or
    /// the data of the metabox inode, which is an ordinary regular file (and so
    /// may be compressed) that the main device holds.
    fn read_meta(&mut self, in_box: bool, off: u64, buf: &mut [u8]) -> Result<()> {
        if !in_box {
            return self.src.read_at(off, buf);
        }
        let (nid, size) = self.metabox.ok_or(FoldError::Corrupt(
            "erofs: metabox nid on a volume without one",
        ))?;
        off.checked_add(buf.len() as u64)
            .filter(|&end| end <= size)
            .ok_or(FoldError::Corrupt(
                "erofs: metadata past the end of the metabox",
            ))?;
        let n = self.read_inode_data(nid, off, buf)?;
        if n != buf.len() {
            return Err(FoldError::Corrupt("erofs: short read of the metabox"));
        }
        Ok(())
    }

    /// Read from where `area` of an inode (in the metabox or not) is kept.
    fn read_xattr(&mut self, area: Area, in_box: bool, off: u64, buf: &mut [u8]) -> Result<()> {
        match area {
            Area::Inline => self.read_meta(in_box, off, buf),
            Area::Shared => {
                self.read_meta(self.compat & COMPAT_SHARED_EA_IN_METABOX != 0, off, buf)
            }
            // The long prefixes are plain on the main device with PLAIN_XATTR_PFX;
            // else they are data of the metabox, or failing that of the packed
            // inode, if the volume has one (erofs_xattr_prefixes_init).
            Area::Prefixes => {
                if self.compat & COMPAT_PLAIN_XATTR_PFX != 0 {
                    return self.read_meta(false, off, buf);
                }
                if self.metabox.is_some() {
                    return self.read_meta(true, off, buf);
                }
                let Some(packed) = self.packed_nid else {
                    return self.read_meta(false, off, buf);
                };
                self.parse_inode(packed)?;
                let n = self.read_inode_data(packed, off, buf)?;
                if n != buf.len() {
                    return Err(FoldError::Corrupt(
                        "erofs: short read of the xattr prefixes",
                    ));
                }
                Ok(())
            }
        }
    }

    /// Where data at `pa` is: `device_id` 0 is the unified address space, in
    /// which the main device comes first and each extra device with a non-zero
    /// start holds the range `[start, start + len)`; an id from a chunk index
    /// names the extra device directly and `pa` is relative to it. Returns the
    /// device (0 is the main one), the offset in it and the bytes it holds from
    /// there. A device the caller never attached is `Unsupported`.
    fn locate_data(&self, device_id: u16, pa: u64) -> Result<(usize, u64, u64)> {
        let mut device = usize::from(device_id);
        let mut off = pa;
        if device == 0 {
            let hit = self
                .devices
                .iter()
                .enumerate()
                .find(|(_, d)| d.start != 0 && pa >= d.start && pa - d.start < d.len);
            if let Some((i, d)) = hit {
                device = i + 1;
                off = pa - d.start;
            }
        }
        if device == 0 {
            return Ok((0, off, self.src.len().saturating_sub(off)));
        }
        let dev = self.devices.get(device - 1).ok_or(FoldError::Corrupt(
            "erofs: chunk names a device the table doesn't list",
        ))?;
        let src = dev.src.as_ref().ok_or(FoldError::Unsupported(
            "erofs: data is on an extra device that wasn't supplied, see Erofs::extra_devices",
        ))?;
        // A device holds what its table entry says, whatever its source's length.
        let held = if dev.len == 0 {
            src.len()
        } else {
            core::cmp::min(dev.len, src.len())
        };
        Ok((device, off, held.saturating_sub(off)))
    }

    /// Fill `buf` from the data at `pa` of `device_id`, as [`Self::locate_data`] maps it.
    fn read_data(&mut self, device_id: u16, pa: u64, buf: &mut [u8]) -> Result<()> {
        let (device, off, room) = self.locate_data(device_id, pa)?;
        self.read_located(device, off, room, buf)
    }

    fn read_located(&mut self, device: usize, off: u64, room: u64, buf: &mut [u8]) -> Result<()> {
        if device == 0 {
            return self.src.read_at(off, buf);
        }
        if buf.len() as u64 > room {
            return Err(FoldError::Corrupt(
                "erofs: read past the end of an extra device",
            ));
        }
        let src = self
            .devices
            .get_mut(device - 1)
            .and_then(|d| d.src.as_mut())
            .ok_or(FoldError::Unsupported(
                "erofs: data is on an extra device that wasn't supplied, see Erofs::extra_devices",
            ))?;
        src.read_at(off, buf)
    }

    /// Read `buf.len()` bytes of an inode's data starting at logical `off`,
    /// resolving the FLAT_PLAIN / FLAT_INLINE split. Returns bytes read (clamped
    /// to the inode size). Does *not* verify — callers that surface file data
    /// (`read_at`) layer verification on top.
    fn read_inode_data(&mut self, nid: u64, off: u64, buf: &mut [u8]) -> Result<usize> {
        let inode = self.inode(nid)?;
        let layout = inode.layout;
        let size = inode.size;
        let raw_blkaddr = inode.raw_blkaddr;
        let inline_off = inode.inline_off;
        let in_box = inode.in_box;
        if off >= size {
            return Ok(0);
        }
        let end = core::cmp::min(off.saturating_add(buf.len() as u64), size);
        // `end - off` is at most `buf.len()`, so it fits `usize`.
        let total = (end - off) as usize;
        let bs = self.block_size;
        let short = || FoldError::Corrupt("erofs: read buffer shorter than its range");
        match layout {
            FLAT_PLAIN => {
                let out = buf.get_mut(..total).ok_or_else(short)?;
                if raw_blkaddr == NULL_BLKADDR {
                    out.fill(0);
                    return Ok(total);
                }
                let base = block_offset(raw_blkaddr, bs)?;
                self.read_data(0, offset_on_disk(base, off)?, out)?;
                Ok(total)
            }
            FLAT_INLINE => {
                let full_bytes = (size / bs) * bs;
                let base = if full_bytes == 0 {
                    0
                } else {
                    block_offset(raw_blkaddr, bs)?
                };
                let mut p = off;
                while p < end {
                    let in_blocks = p < full_bytes;
                    let (disk, seg_end) = if in_blocks {
                        (offset_on_disk(base, p)?, core::cmp::min(end, full_bytes))
                    } else {
                        (offset_on_disk(inline_off, p - full_bytes)?, end)
                    };
                    let n = (seg_end - p) as usize;
                    let bo = (p - off) as usize;
                    let seg = buf.get_mut(bo..bo.saturating_add(n)).ok_or_else(short)?;
                    if in_blocks {
                        self.read_data(0, disk, seg)?;
                    } else {
                        self.read_meta(in_box, disk, seg)?;
                    }
                    p = seg_end;
                }
                Ok(total)
            }
            COMPRESSED_FULL | COMPRESSED_COMPACT => {
                self.read_compressed(nid, off, end, buf)?;
                Ok(total)
            }
            CHUNK_BASED => self.read_chunked(raw_blkaddr, (inline_off, in_box), off, end, buf),
            _ => Err(FoldError::Unsupported("erofs: unknown datalayout")),
        }
    }

    /// Read `off..end` of a chunk-based inode. Its `i_u` holds the chunk
    /// format; the chunk table follows the inode and its xattrs, aligned to its
    /// entry size: 4-byte block addresses, or 8-byte chunk indexes
    /// (`mkfs.erofs -E force-chunk-indexes`, and chunks on a blob device). A chunk
    /// whose address is all ones is a hole and reads as zeros.
    ///
    /// An 8-byte index carries a device id, masked as erofs-utils does: A volume
    /// with no device table masks it to zero, so every chunk is on the one device,
    /// and one with a table uses it to pick the extra device the chunk is on. A
    /// 4-byte entry has no id, so its address is in the unified address space.
    fn read_chunked(
        &mut self,
        raw_blkaddr: u64,
        (inline_off, in_box): (u64, bool),
        off: u64,
        end: u64,
        buf: &mut [u8],
    ) -> Result<usize> {
        let format = (raw_blkaddr & 0xffff) as u16;
        if format & !CHUNK_FORMAT_ALL != 0 {
            return Err(FoldError::Corrupt("erofs: unknown chunk format bits"));
        }
        // A 4-byte block map has no room for a high half whatever the flag says.
        let addr_mask = if format & CHUNK_INDEXES != 0 && format & CHUNK_48BIT != 0 {
            ADDR_MASK_48
        } else {
            ADDR_MASK_32
        };
        let chunkbits = u32::from(self.blkszbits) + u32::from(format & CHUNK_BLKBITS_MASK);
        if chunkbits > 40 {
            return Err(FoldError::Corrupt("erofs: implausible chunk size"));
        }
        let unit: u64 = if format & CHUNK_INDEXES != 0 { 8 } else { 4 };
        let chunk = 1u64 << chunkbits;
        let table = inline_off
            .checked_add(unit - 1)
            .map(|x| x & !(unit - 1))
            .ok_or(FoldError::Corrupt("erofs: chunk table offset out of range"))?;
        let bs = self.block_size;
        let short = || FoldError::Corrupt("erofs: read buffer shorter than its range");
        let mut p = off;
        while p < end {
            let idx = p / chunk;
            let within = p % chunk;
            let seg_end = idx
                .checked_add(1)
                .and_then(|i| i.checked_mul(chunk))
                .map_or(end, |chunk_end| core::cmp::min(end, chunk_end));
            let n = (seg_end - p) as usize;
            let bo = (p - off) as usize;
            let seg = buf.get_mut(bo..bo.saturating_add(n)).ok_or_else(short)?;
            let entry_pos = idx
                .checked_mul(unit)
                .and_then(|x| x.checked_add(table))
                .ok_or(FoldError::Corrupt("erofs: chunk table offset out of range"))?;
            let (device_id, hole) = if unit == 8 {
                let mut e = [0u8; 8];
                self.read_meta(in_box, entry_pos, &mut e)?;
                // Bytes 0..2 are the high half of a 48-bit address, 2..4 the
                // device id.
                let lo = u64::from(u32::from_le_bytes([e[4], e[5], e[6], e[7]]));
                let hi = u64::from(u16::from_le_bytes([e[0], e[1]]));
                let blkaddr = (lo | hi << 32) & addr_mask;
                let id = u16::from_le_bytes([e[2], e[3]]) & self.device_id_mask;
                (
                    id,
                    ((blkaddr ^ NULL_BLKADDR) & addr_mask != 0).then_some(blkaddr),
                )
            } else {
                let mut e = [0u8; 4];
                self.read_meta(in_box, entry_pos, &mut e)?;
                let blkaddr = u64::from(u32::from_le_bytes(e));
                (0, (blkaddr != ADDR_MASK_32).then_some(blkaddr))
            };
            match hole {
                None => seg.fill(0),
                Some(blkaddr) => {
                    let disk = offset_on_disk(block_offset(blkaddr, bs)?, within)?;
                    self.read_data(device_id, disk, seg)?;
                }
            }
            p = seg_end;
        }
        Ok((end - off) as usize)
    }

    /// Parse the MicroLZMA window from `z_erofs_lzma_cfgs` once at open. Leaves
    /// `lzma_dict_size` `None` when the volume declares no LZMA or an unvalidated
    /// config `format`, so an LZMA-head inode refuses cleanly instead of guessing.
    fn parse_lzma_cfg(&mut self) -> Result<()> {
        let mut algs = [0u8; 2];
        if self.src.read_at(COMPR_ALGS_OFF, &mut algs).is_err() {
            return Ok(());
        }
        let algs = u16::from_le_bytes(algs);
        if algs & COMPR_ALG_LZMA_BIT == 0 {
            return Ok(());
        }
        // Config blobs follow the superblock in ascending algorithm-bit order,
        // each `{ __le16 size }{ payload[size] }`. Walk to the LZMA (bit 1) blob.
        let mut cur = self.compr_cfgs_off;
        for alg in 0..16u32 {
            if algs & (1 << alg) == 0 {
                continue;
            }
            let mut sz = [0u8; 2];
            if self.src.read_at(cur, &mut sz).is_err() {
                return Ok(());
            }
            let size = u64::from(u16::from_le_bytes(sz));
            if alg == ALGO_LZMA_BIT {
                let mut pay = [0u8; 6];
                if self.src.read_at(cur + 2, &mut pay).is_err() {
                    return Ok(());
                }
                let dict = u32::from_le_bytes([pay[0], pay[1], pay[2], pay[3]]);
                let format = u16::from_le_bytes([pay[4], pay[5]]);
                // A non-zero format would put the props byte on disk (unvalidated).
                if format == 0 {
                    if dict > LZMA_MAX_DICT_SIZE {
                        return Err(FoldError::Corrupt(
                            "erofs: lzma dictionary above the format's 8 MiB cap",
                        ));
                    }
                    self.lzma_dict_size = Some(dict);
                }
                return Ok(());
            }
            cur += 2 + size;
        }
        Ok(())
    }

    /// The compression map header of a compressed inode, parsed once.
    fn z_geometry(&mut self, nid: u64) -> Result<ZGeometry> {
        let inode = self.inode(nid)?;
        if let Some(g) = inode.zgeo {
            return Ok(g);
        }
        let (layout, size) = (inode.layout, inode.size);
        let header_off = inode
            .inline_off
            .checked_add(7)
            .map(|x| x & !7)
            .ok_or(FoldError::Corrupt("erofs: index offset out of range"))?;
        let (blkszbits, in_box) = (self.blkszbits, inode.in_box);
        let mut view = MetaView { fs: self, in_box };
        let geo = ZGeometry::read(&mut view, layout, size, blkszbits, header_off)?;
        if let Some(inode) = self.inodes.get_mut(&nid) {
            inode.zgeo = Some(geo);
        }
        Ok(geo)
    }

    /// Read `off..end` of a compressed inode into `buf` a pcluster at a time:
    /// Each pcluster the index names for an offset in the range is decoded (or
    /// found in the cache), copied from, and left to the cache's eviction. A file's tail
    /// that lives in the packed inode is read from there instead.
    fn read_compressed(&mut self, nid: u64, off: u64, end: u64, buf: &mut [u8]) -> Result<()> {
        if !self.policy.allow_compressed {
            return Err(FoldError::Unsupported(
                "erofs: compressed data refused by the read policy",
            ));
        }
        let geo = self.z_geometry(nid)?;
        self.asked_in_call = self.asked_in_call.saturating_add(end - off);
        let mut p = off;
        while p < end {
            let mut cursor = self.inode(nid)?.zcursor;
            let in_box = self.inode(nid)?.in_box;
            let mapped = geo.map_extent(&mut MetaView { fs: self, in_box }, p, &mut cursor);
            if let Some(inode) = self.inodes.get_mut(&nid) {
                inode.zcursor = cursor;
            }
            let ext = mapped?;
            if ext.origin == Origin::Hole {
                if !self.policy.allow_experimental {
                    return Err(FoldError::Unsupported(
                        "erofs: hole pcluster refused by the read policy (allow_experimental)",
                    ));
                }
                p = zero_hole(&ext, p, end, off, buf)?;
                continue;
            }
            if ext.origin == Origin::Fragment {
                p = self.read_fragment(nid, &ext, p, end, off, buf)?;
                continue;
            }
            self.charge(nid, &ext)?;
            if self.extents.get(nid, &ext).is_none() {
                self.decode_extent_into_cache(nid, &ext)?;
            }
            let la = ext.la;
            let data = self
                .extents
                .get(nid, &ext)
                .ok_or(FoldError::Corrupt("erofs: decode cache miss"))?;
            let from = usize::try_from(p - la)
                .map_err(|_| FoldError::Corrupt("erofs: decoded offset out of range"))?;
            let seg_end = core::cmp::min(end, la.saturating_add(data.len() as u64));
            let n = usize::try_from(seg_end - p)
                .map_err(|_| FoldError::Corrupt("erofs: decoded length out of range"))?;
            let dst = usize::try_from(p - off)
                .map_err(|_| FoldError::Corrupt("erofs: decoded offset out of range"))?;
            let seg = data
                .get(from..from.saturating_add(n))
                .ok_or(FoldError::Corrupt("erofs: decoded read past end"))?;
            buf.get_mut(dst..dst.saturating_add(n))
                .ok_or(FoldError::Corrupt("erofs: decoded read past end"))?
                .copy_from_slice(seg);
            p = seg_end;
        }
        Ok(())
    }

    /// Copy the part of `p..end` that falls in the fragment extent `ext` of
    /// inode `nid` out of the packed inode, and return where the copy stopped.
    /// The packed inode is an ordinary file, so this is a read of it through
    /// the same decoder and cache. It can't hold fragments itself, which keeps
    /// the nesting one deep whatever the image says.
    fn read_fragment(
        &mut self,
        nid: u64,
        ext: &Extent,
        p: u64,
        end: u64,
        off: u64,
        buf: &mut [u8],
    ) -> Result<u64> {
        let packed = self
            .packed_nid
            .ok_or(FoldError::Corrupt("erofs: fragment but no packed inode"))?;
        if nid == packed {
            return Err(FoldError::Corrupt(
                "erofs: fragment inside the packed inode",
            ));
        }
        let seg_end = core::cmp::min(end, ext.la.saturating_add(ext.llen));
        let n = usize::try_from(seg_end - p)
            .map_err(|_| FoldError::Corrupt("erofs: fragment length out of range"))?;
        let dst = usize::try_from(p - off)
            .map_err(|_| FoldError::Corrupt("erofs: fragment offset out of range"))?;
        let from = offset_on_disk(ext.pa, p - ext.la)?;
        let out = buf
            .get_mut(dst..dst.saturating_add(n))
            .ok_or(FoldError::Corrupt("erofs: fragment read past the buffer"))?;
        self.parse_inode(packed)?;
        let packed_size = self.inode(packed)?.size;
        let packed_kind = self.inode(packed)?.kind;
        if packed_kind != FileKind::Regular || offset_on_disk(from, n as u64)? > packed_size {
            return Err(FoldError::Corrupt(
                "erofs: fragment outside the packed inode",
            ));
        }
        self.read_inode_data(packed, from, out)?;
        Ok(seg_end)
    }

    /// Decode the pcluster `ext` of inode `nid` and cache it. The buffers are
    /// sized from the format's caps (1 MiB encoded and 12 MiB decoded, enforced
    /// by the map) and the encoded read from what the source actually holds.
    fn decode_extent_into_cache(&mut self, nid: u64, ext: &Extent) -> Result<()> {
        if ext.ty != LC_PLAIN {
            let allowed = CompressionAlgorithm::from_nibble(ext.algo)
                .is_none_or(|alg| self.policy.allowed_algorithms.contains(alg));
            if !allowed {
                return Err(FoldError::Unsupported(
                    "erofs: compression algorithm refused by the read policy",
                ));
            }
        }
        // A pcluster's blocks may run past the end of a source that stops at the
        // last compressed byte; the stream is right-aligned or padded, so what
        // remains is what the decoder needs.
        // An inline pcluster is in the inode's own metadata, which for an inode
        // in the metabox is the metabox, not the main device.
        let in_box = ext.origin == Origin::Inline && self.inode(nid)?.in_box;
        let (device, pa, room) = if in_box {
            (0, ext.pa, ext.plen)
        } else {
            self.locate_data(0, ext.pa)?
        };
        let avail = core::cmp::min(ext.plen, room);
        if avail == 0 {
            return Err(FoldError::Corrupt("erofs: pcluster span out of range"));
        }
        let mut span = core::mem::take(&mut self.scratch);
        let read = zeroed_buffer(&mut span, avail).and_then(|()| {
            if in_box {
                self.read_meta(true, pa, &mut span)
            } else {
                self.read_located(device, pa, room, &mut span)
            }
        });
        let mut out = Vec::new();
        let decoded = read
            .and_then(|()| zeroed_buffer(&mut out, ext.llen))
            .and_then(|()| {
                let cx = DecodeContext {
                    lzma_dict_size: self.lzma_dict_size,
                    block_size: self.block_size,
                };
                decode_extent(ext, &span, &mut out, &cx)
            });
        self.scratch = span;
        decoded?;
        self.extents.insert(nid, *ext, out);
        Ok(())
    }

    /// Parse the dirents in one directory data block, adding at most `max`
    /// entries to `out` in all.
    fn parse_dir_block(block: &[u8], out: &mut Vec<DirEntry>, max: usize) -> Result<()> {
        if block.len() < 12 {
            return Ok(());
        }
        let first_nameoff = usize::from(le_u16(block, 8)?);
        // The first name sits right after the dirent array, so its offset is a
        // whole number of 12-byte dirents inside the block.
        if first_nameoff % 12 != 0 || first_nameoff > block.len() {
            return Err(FoldError::Corrupt("erofs: dirent array out of range"));
        }
        let count = first_nameoff / 12;
        out.try_reserve(count)
            .map_err(|_| FoldError::Io("erofs: out of memory"))?;
        for i in 0..count {
            let base = i * 12;
            let nid = le_u64(block, base)?;
            let nameoff = usize::from(le_u16(block, base + 8)?);
            let file_type = *block
                .get(base + 10)
                .ok_or(FoldError::Corrupt("erofs: dirent"))?;
            let name_end = if i + 1 < count {
                usize::from(le_u16(block, (i + 1) * 12 + 8)?)
            } else {
                block.len()
            };
            let raw = block
                .get(nameoff..name_end)
                .ok_or(FoldError::Corrupt("erofs: dirent name OOB"))?;
            // A name runs to the next name's offset, so only the block's last name
            // can be followed by zero padding (erofs-utils `lib/namei.c` measures
            // it with `strnlen`). A NUL inside any other name would cut it short
            // and alias a shorter one, and a slash makes an entry no path reaches;
            // POSIX allows neither, so the directory is corrupt.
            let name = if i + 1 == count {
                raw.split(|&b| b == 0).next().unwrap_or(raw)
            } else {
                raw
            };
            if name.contains(&0) || name.contains(&b'/') {
                return Err(FoldError::Corrupt("erofs: NUL or slash in a name"));
            }
            if name.is_empty() || name == b"." || name == b".." {
                continue;
            }
            if out.len() >= max {
                return Err(FoldError::FileTooLarge {
                    size: out.len() as u64 + 1,
                    max: max as u64,
                });
            }
            out.push(DirEntry {
                name: String::from_utf8_lossy(name).into_owned(),
                node: nid,
                kind: ft_kind(file_type),
            });
        }
        Ok(())
    }

    /// Refuse a claimed data size that can't be real before reading for it: A
    /// flat file's bytes lie in the image, so a claim beyond the source is
    /// corrupt, and `cap` bounds what the caller will buffer.
    fn check_buffered_size(&self, size: u64, layout: u8, cap: u64) -> Result<()> {
        if size > cap {
            return Err(FoldError::FileTooLarge { size, max: cap });
        }
        if matches!(layout, FLAT_PLAIN | FLAT_INLINE) && size > self.src.len() {
            return Err(FoldError::Corrupt("erofs: data larger than the image"));
        }
        Ok(())
    }
}

impl<S: BlockSource> Erofs<S> {
    /// Mount `src` with limits other than the defaults. [`FoldFrontend::open`]
    /// is this with [`ReadPolicy::default`].
    pub fn open_with_policy(src: S, policy: ReadPolicy) -> Result<Self> {
        if src.len() < SUPER_OFFSET + 128 {
            return Err(FoldError::Corrupt("erofs: source shorter than superblock"));
        }
        let mut src = src;
        let mut sb = [0u8; 128];
        src.read_at(SUPER_OFFSET, &mut sb)?;
        if le_u32(&sb, 0)? != MAGIC {
            return Err(FoldError::Corrupt("erofs: bad magic"));
        }
        let blkszbits = sb[12];
        if !(MIN_BLKSZBITS..=24).contains(&blkszbits) {
            return Err(FoldError::Corrupt("erofs: implausible blkszbits"));
        }
        if blkszbits > MAX_BLKSZBITS {
            return Err(FoldError::Unsupported(
                "erofs: block size above 64 KiB not supported",
            ));
        }
        let block_size = 1u64 << blkszbits;
        if le_u32(&sb, SB_FEATURE_COMPAT)? & COMPAT_SB_CHKSUM != 0 {
            verify_superblock_checksum(&mut src, block_size, le_u32(&sb, SB_CHECKSUM)?)?;
        }
        let incompat = le_u32(&sb, SB_FEATURE_INCOMPAT)?;
        refuse_unsupported_features(incompat)?;
        if !policy.allow_experimental {
            if incompat & INCOMPAT_METABOX != 0 {
                return Err(FoldError::Unsupported(
                    "erofs: metabox refused by the read policy (allow_experimental)",
                ));
            }
            if incompat & INCOMPAT_48BIT != 0 {
                return Err(FoldError::Unsupported(
                    "erofs: 48-bit layout refused by the read policy (allow_experimental)",
                ));
            }
        }
        let bits48 = incompat & INCOMPAT_48BIT != 0;
        let root_8b = le_u64(&sb, SB_ROOTNID_8B)?;
        let root_nid = if bits48 && root_8b != 0 {
            root_8b
        } else {
            u64::from(le_u16(&sb, 14)?)
        };
        let meta_off = u64::from(le_u32(&sb, 40)?) * block_size;
        let mut me = Erofs {
            src,
            block_size,
            blkszbits,
            meta_off,
            root_nid,
            inodes: BTreeMap::new(),
            extents: ExtentCache::new(policy.cache_bytes),
            scratch: Vec::new(),
            policy,
            decoded_in_call: 0,
            charged: BTreeSet::new(),
            asked_in_call: 0,
            encoded_in_call: 0,
            index: IndexWindow::default(),
            lzma_dict_size: None,
            xattr_areas: XattrAreas {
                shared_base: u64::from(le_u32(&sb, SB_XATTR_BLKADDR)?) * block_size,
                prefix_table: u64::from(le_u32(&sb, SB_XATTR_PREFIX_START)?) * 4,
                prefix_count: sb[SB_XATTR_PREFIX_COUNT],
            },
            packed_nid: (incompat & INCOMPAT_FRAGMENTS != 0)
                .then(|| le_u64(&sb, SB_PACKED_NID))
                .transpose()?
                .filter(|&nid| nid != 0),
            compr_cfgs_off: SUPER_OFFSET
                + SB_BASE_SIZE
                + u64::from(sb[SB_EXTSLOTS]) * SB_EXTSLOT_SIZE,
            devices: Vec::new(),
            device_id_mask: 0,
            bits48,
            metabox: None,
            compat: le_u32(&sb, SB_FEATURE_COMPAT)?,
        };
        // The count counts only with the table bit; erofs-utils reads it that way.
        let extra = if incompat & INCOMPAT_DEVICE_TABLE != 0 {
            usize::from(le_u16(&sb, SB_EXTRA_DEVICES)?)
        } else {
            0
        };
        if extra > me.policy.max_extra_devices {
            return Err(FoldError::Unsupported(
                "erofs: more extra devices than the read policy allows",
            ));
        }
        if extra != 0 {
            let table_off = u64::from(le_u16(&sb, SB_DEVT_SLOTOFF)?) * device::SLOT_SIZE;
            me.devices = device::read_device_table(
                &mut me.src,
                table_off,
                extra,
                incompat & INCOMPAT_48BIT != 0,
                block_size,
            )?;
            me.device_id_mask = device::device_id_mask(extra);
        }
        if incompat & INCOMPAT_COMPR_CFGS != 0 {
            me.parse_lzma_cfg()?;
        }
        if le_u64(&sb, SB_PACKED_NID)? & NID_METABOX_BIT != 0 {
            return Err(FoldError::Corrupt("erofs: packed nid in the metabox"));
        }
        if incompat & INCOMPAT_METABOX != 0 {
            me.open_metabox(sb[SB_EXTSLOTS])?;
        }
        me.parse_inode(root_nid)?;
        Ok(me)
    }

    /// Whether the regular file `node` keeps its data outside the image, as a
    /// composefs file does: marked `overlay.metacopy` and naming its object in
    /// `overlay.redirect`. [`FoldFrontend::read_at`] refuses such a file with
    /// `Unsupported`, because the inode alone reads as zeros; this returns the
    /// redirect so a caller can fetch the bytes from the object store itself.
    /// `None` for every other node.
    pub fn external_data(&mut self, node: NodeId) -> Result<Option<ExternalData>> {
        self.begin_call(node)?;
        let inode = self.inode(node)?;
        if inode.kind != FileKind::Regular || inode.xattr_size == 0 {
            return Ok(None);
        }
        if let Some(known) = &inode.external {
            return Ok(known.clone());
        }
        let inline = InlineXattrs {
            off: inode.xattr_off,
            len: inode.xattr_size,
        };
        let in_box = inode.in_box;
        let areas = self.xattr_areas;
        let mut read =
            |area: Area, off: u64, buf: &mut [u8]| self.read_xattr(area, in_box, off, buf);
        let found = find_external_data(&mut read, &areas, &inline)?;
        if let Some(inode) = self.inodes.get_mut(&node) {
            inode.external = Some(found.clone());
        }
        Ok(found)
    }

    /// Find the metabox inode named in the superblock's first extension slot. It
    /// must be a regular file outside the metabox itself (a nid with the metabox
    /// bit set would make every read of it ask for itself).
    fn open_metabox(&mut self, extslots: u8) -> Result<()> {
        if extslots == 0 {
            return Err(FoldError::Corrupt(
                "erofs: metabox volume without its superblock slot",
            ));
        }
        let mut raw = [0u8; 8];
        self.src.read_at(SUPER_OFFSET + SB_METABOX_NID, &mut raw)?;
        let nid = u64::from_le_bytes(raw);
        if nid & NID_METABOX_BIT != 0 {
            return Err(FoldError::Corrupt(
                "erofs: metabox inode inside the metabox",
            ));
        }
        self.parse_inode(nid)?;
        let inode = self.inode(nid)?;
        if inode.kind != FileKind::Regular {
            return Err(FoldError::Corrupt("erofs: metabox inode is not a file"));
        }
        self.metabox = Some((nid, inode.size));
        Ok(())
    }

    /// How many extra devices the volume's device table lists (0 for an ordinary
    /// image). The main device, the one the volume was opened on, is not counted;
    /// the extra ones have the device ids 1 to this number.
    #[must_use]
    pub fn extra_device_count(&self) -> usize {
        self.devices.len()
    }

    /// The extra devices of the volume's device table: Each one's id, tag, size
    /// and whether a source is attached. Attach what is missing with
    /// [`Erofs::attach_device`]; until then a file whose data is on that device
    /// fails to read with `Unsupported`.
    pub fn extra_devices(&self) -> impl ExactSizeIterator<Item = DeviceInfo> + '_ {
        self.devices.iter().enumerate().map(|(i, d)| DeviceInfo {
            device_id: u16::try_from(i + 1).unwrap_or(u16::MAX),
            tag_bytes: d.tag,
            blocks: d.blocks,
            unified_start_block: d.uniaddr,
            attached: d.src.is_some(),
        })
    }

    /// Give the volume the source of extra device `device_id` (1 to
    /// [`Erofs::extra_device_count`]). The source must hold at least the blocks
    /// the table declares for the device. Attaching again replaces the source.
    ///
    /// A chunk-based file whose chunks are on the device, or whose data address
    /// falls in the device's range of the unified address space, reads from it.
    /// Everything else (directories, inodes, inline tails, the index of a
    /// compressed file) is on the main device.
    pub fn attach_device(&mut self, device_id: u16, src: S) -> Result<()> {
        let dev = usize::from(device_id)
            .checked_sub(1)
            .and_then(|i| self.devices.get_mut(i))
            .ok_or(FoldError::NotFound)?;
        if src.len() < dev.len {
            return Err(FoldError::Corrupt(
                "erofs: device source shorter than its table entry",
            ));
        }
        dev.src = Some(src);
        // A replaced source mustn't be answered for from what the old one held.
        self.forget_decoded();
        Ok(())
    }

    fn forget_decoded(&mut self) {
        self.extents.clear();
        self.index.clear();
    }

    /// The limits this volume reads under.
    pub fn read_policy(&self) -> &ReadPolicy {
        &self.policy
    }

    /// Change the limits; a smaller cache cap takes effect at once.
    pub fn set_read_policy(&mut self, policy: ReadPolicy) {
        // Pclusters decoded under the old policy mustn't outlive a tighter one.
        self.forget_decoded();
        self.extents.set_cap(policy.cache_bytes);
        self.policy = policy;
    }
}

impl<S: BlockSource> FoldFrontend<S> for Erofs<S> {
    const TAG: &'static str = "erofs";

    fn probe(src: &mut S) -> Result<bool> {
        if src.len() < SUPER_OFFSET + 4 {
            return Ok(false);
        }
        let mut m = [0u8; 4];
        src.read_at(SUPER_OFFSET, &mut m)?;
        Ok(u32::from_le_bytes(m) == MAGIC)
    }

    fn open(src: S, _cx: &mut SubstrateCtx<'_>) -> Result<Self> {
        Self::open_with_policy(src, ReadPolicy::default())
    }
    fn root(&self) -> NodeId {
        self.root_nid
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
        self.begin_call(dir)?;
        let inode = self.inode(dir)?;
        if inode.kind != FileKind::Directory {
            return Err(FoldError::NotDirectory);
        }
        let (size, layout) = (inode.size, inode.layout);
        // A chunk table can point many chunks at one block, which would make a
        // small image list a directory of any length. mkfs never writes one.
        if layout == CHUNK_BASED {
            return Err(FoldError::Unsupported(
                "erofs: chunk-based directory not supported",
            ));
        }
        self.check_buffered_size(size, layout, MAX_DIR_BYTES)?;
        let bs = usize::try_from(self.block_size)
            .map_err(|_| FoldError::Corrupt("erofs: block size out of range"))?;
        let max = self.policy.max_dir_entries;
        let mut window = Vec::new();
        zeroed_buffer(&mut window, core::cmp::min(size, DIR_WINDOW))?;
        let mut out = Vec::new();
        let mut off = 0u64;
        while off < size {
            let want = core::cmp::min(size - off, DIR_WINDOW) as usize;
            let buf = window
                .get_mut(..want)
                .ok_or(FoldError::Corrupt("erofs: directory window"))?;
            self.read_inode_data(dir, off, buf)?;
            for block in buf.chunks(bs) {
                Self::parse_dir_block(block, &mut out, max)?;
            }
            off += want as u64;
        }
        Ok(out)
    }

    fn metadata(&mut self, node: NodeId, _cx: &mut SubstrateCtx<'_>) -> Result<Metadata> {
        self.begin_call(node)?;
        let inode = self.inode(node)?;
        Ok(Metadata {
            kind: inode.kind,
            size: inode.size,
            mode: u32::from(inode.mode) & 0o7777,
        })
    }

    fn read_at(
        &mut self,
        node: NodeId,
        off: u64,
        buf: &mut [u8],
        cx: &mut SubstrateCtx<'_>,
    ) -> Result<usize> {
        self.begin_call(node)?;
        let inode = self.inode(node)?;
        if inode.kind == FileKind::Directory {
            return Err(FoldError::IsDirectory);
        }
        let size = inode.size;
        if off >= size {
            return Ok(0);
        }
        if self.external_data(node)?.is_some() {
            return Err(FoldError::Unsupported(
                "erofs: file data is in an external object store (overlay metacopy), see Erofs::external_data",
            ));
        }
        // Looking for the redirect may have decoded xattr prefixes, which an
        // earlier call may have done already.
        self.reset_budget();
        let bs = self.block_size;
        let end = core::cmp::min(off.saturating_add(buf.len() as u64), size);
        let mut block = Vec::new();
        zeroed_buffer(&mut block, bs)?;
        let mut produced = 0;
        let mut block_start = (off / bs) * bs;
        while block_start < end {
            let block_len = core::cmp::min(bs, size - block_start) as usize;
            // Materialise the whole block so it can be verified as a unit, then
            // hand it to the shepherd before any byte is surfaced.
            self.read_inode_data(node, block_start, &mut block[..block_len])?;
            cx.verifier
                .verify_block(node, block_start, &block[..block_len])?;

            let copy_start = core::cmp::max(off, block_start);
            let copy_end = core::cmp::min(end, block_start + block_len as u64);
            if copy_end > copy_start {
                let src_lo = (copy_start - block_start) as usize;
                let dst_lo = (copy_start - off) as usize;
                let cnt = (copy_end - copy_start) as usize;
                buf[dst_lo..dst_lo + cnt].copy_from_slice(&block[src_lo..src_lo + cnt]);
                produced += cnt;
            }
            // A claimed size near u64::MAX puts the last block's successor past
            // the end of the address space; that block was the last one.
            let Some(next) = block_start.checked_add(bs) else {
                break;
            };
            block_start = next;
        }
        Ok(produced)
    }

    fn read_link(&mut self, node: NodeId, _cx: &mut SubstrateCtx<'_>) -> Result<Option<Vec<u8>>> {
        self.begin_call(node)?;
        let inode = self.inode(node)?;
        if inode.kind != FileKind::Symlink {
            return Ok(None);
        }
        let (size, layout) = (inode.size, inode.layout);
        self.check_buffered_size(size, layout, MAX_SYMLINK_BYTES)?;
        let mut target = Vec::new();
        zeroed_buffer(&mut target, size)?;
        self.read_inode_data(node, 0, &mut target)?;
        Ok(Some(target))
    }
}

/// Zero the part of `p..end` that falls in the hole `ext` and return where it
/// stopped.
fn zero_hole(ext: &Extent, p: u64, end: u64, off: u64, buf: &mut [u8]) -> Result<u64> {
    let seg_end = core::cmp::min(end, ext.la.saturating_add(ext.llen));
    let n = usize::try_from(seg_end - p)
        .map_err(|_| FoldError::Corrupt("erofs: hole length out of range"))?;
    let dst = usize::try_from(p - off)
        .map_err(|_| FoldError::Corrupt("erofs: hole offset out of range"))?;
    buf.get_mut(dst..dst.saturating_add(n))
        .ok_or(FoldError::Corrupt("erofs: hole read past the buffer"))?
        .fill(0);
    Ok(seg_end)
}

/// Check the superblock's CRC-32C. It covers the block that holds the
/// superblock from byte 1024 (the boot area before it is left to boot
/// sectors), or, for blocks of 1024 bytes or less, one block's worth of bytes
/// from byte 1024, with the checksum field read as zero. Initial value `!0`, no
/// final inversion (erofs-utils `lib/super.c`, v1.9.4, MIT option).
fn verify_superblock_checksum<S: BlockSource>(
    src: &mut S,
    block_size: u64,
    stored: u32,
) -> Result<()> {
    let len = if block_size > SUPER_OFFSET {
        block_size - SUPER_OFFSET
    } else {
        block_size
    };
    if src.len() < SUPER_OFFSET + len {
        return Err(FoldError::Corrupt("erofs: superblock block truncated"));
    }
    let mut crc = !0u32;
    let mut done = 0u64;
    let mut chunk = [0u8; 1024];
    while done < len {
        let n = core::cmp::min(len - done, chunk.len() as u64) as usize;
        let part = chunk
            .get_mut(..n)
            .ok_or(FoldError::Corrupt("erofs: superblock chunk"))?;
        src.read_at(SUPER_OFFSET + done, part)?;
        if done == 0 {
            if let Some(field) = part.get_mut(SB_CHECKSUM..SB_CHECKSUM + 4) {
                field.fill(0);
            }
        }
        crc = crc32c::update(crc, part);
        done += n as u64;
    }
    if crc != stored {
        return Err(FoldError::Corrupt("erofs: superblock checksum mismatch"));
    }
    Ok(())
}

/// Refuse at open what this reader can't read correctly anywhere in the
/// volume, rather than misreading files one by one.
fn refuse_unsupported_features(incompat: u32) -> Result<()> {
    if incompat & !INCOMPAT_KNOWN != 0 {
        return Err(FoldError::Unsupported(
            "erofs: unknown incompatible feature",
        ));
    }
    Ok(())
}

fn ft_kind(file_type: u8) -> FileKind {
    match file_type {
        1 => FileKind::Regular,
        2 => FileKind::Directory,
        7 => FileKind::Symlink,
        _ => FileKind::Other,
    }
}

fn le_u16(b: &[u8], o: usize) -> Result<u16> {
    b.get(o..o + 2)
        .and_then(|s| s.try_into().ok())
        .map(u16::from_le_bytes)
        .ok_or(FoldError::Corrupt("erofs: truncated u16"))
}
fn le_u32(b: &[u8], o: usize) -> Result<u32> {
    b.get(o..o + 4)
        .and_then(|s| s.try_into().ok())
        .map(u32::from_le_bytes)
        .ok_or(FoldError::Corrupt("erofs: truncated u32"))
}
fn le_u64(b: &[u8], o: usize) -> Result<u64> {
    b.get(o..o + 8)
        .and_then(|s| s.try_into().ok())
        .map(u64::from_le_bytes)
        .ok_or(FoldError::Corrupt("erofs: truncated u64"))
}
