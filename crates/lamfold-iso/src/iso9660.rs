//! ISO9660 / ECMA-119 base reader (the foundation of the optical frontend).
//!
//! Clean-roomed from the public ECMA-119 specification. Reads the Primary Volume
//! Descriptor, walks Directory Records, and reads file extents over a lamfold
//! [`BlockSource`]. Rock Ridge (real names/symlinks/POSIX), Joliet (UCS-2
//! names), El Torito (boot catalog), and zisofs (transparent Deflate) are
//! layered on separately; this module is the base every one of them extends.
//!
//! No `unsafe`: every on-disk field is read through bounds-checked little-endian
//! helpers (ISO9660 stores integers "both-endian" — LE followed by BE; we read
//! the LE half), and every allocation goes through the substrate's read cap.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use lamfold::{
    BlockSource, DirEntry, FileKind, FoldError, FoldFrontend, Metadata, NodeId, Result,
    SubstrateCtx,
};

#[cfg(feature = "zisofs")]
use lamfold::checked_full_read_len;

use crate::{el_torito, rock_ridge};

/// The system area is a fixed 32 768 bytes (16 logical sectors of 2048), so the
/// Volume Descriptor Set always begins at sector 16 regardless of the volume's
/// own logical block size.
const VD_REGION_OFFSET: u64 = 16 * 2048;
const VD_SIZE: usize = 2048;
const VD_TYPE_BOOT_RECORD: u8 = 0;
const VD_TYPE_PRIMARY: u8 = 1;
const VD_TYPE_SUPPLEMENTARY: u8 = 2;
const VD_TYPE_TERMINATOR: u8 = 255;
const STANDARD_ID: &[u8; 5] = b"CD001";
/// Joliet escape sequences (at SVD offset 88): "%/@" (UCS-2 L1), "%/C" (L2),
/// "%/E" (L3). The third byte distinguishes the level; all three are Joliet.
const JOLIET_ESCAPE_PREFIX: [u8; 2] = [0x25, 0x2F]; // "%/"
const JOLIET_ESCAPE_OFFSET: usize = 88;
/// Boot System Identifier marking an El Torito boot-record volume descriptor.
const EL_TORITO_ID: &[u8] = b"EL TORITO SPECIFICATION";
/// Absolute pointer to the El Torito boot catalog (LE u32) in the boot-record VD.
const ET_CATALOG_PTR_OFFSET: usize = 71;
/// zisofs file-data header magic (8 bytes).
#[cfg(feature = "zisofs")]
const ZISOFS_MAGIC: [u8; 8] = [0x37, 0xE4, 0x53, 0x96, 0xC9, 0xDB, 0xD6, 0x07];
/// Bound on the descriptor scan — a real volume has a handful, never this many.
const MAX_VD_SCAN: u64 = 64;
/// Bound on a record's chain of Rock Ridge continuation areas. Real long names
/// and link targets need one or two.
const MAX_CONTINUATIONS: usize = 16;
/// The largest directory read into memory, as in `lamfold-erofs`.
const MAX_DIR_BYTES: u64 = 64 << 20;
/// The most entries one directory listing returns.
const MAX_DIR_ENTRIES: usize = 1 << 20;
/// The most bytes of names and link targets one directory listing holds.
/// Records can share Rock Ridge continuation areas, so the directory's own size
/// doesn't bound them.
const MAX_LISTING_BYTES: usize = 16 << 20;
/// The largest logical block ECMA-119 allows: The logical sector size.
const MAX_BLOCK_SIZE: usize = 2048;
/// The interning key of the root, which no directory record names.
const ROOT_KEY: (u32, u32) = (u32::MAX, u32::MAX);

/// Directory-record field offsets (ECMA-119 §9.1).
mod dr {
    pub const EXTENT_LBA_LE: usize = 2; // both-endian u32, LE half
    pub const DATA_LEN_LE: usize = 10; // both-endian u32, LE half
    pub const FILE_FLAGS: usize = 25;
    pub const LEN_FI: usize = 32;
    pub const FILE_ID: usize = 33;
    pub const FLAG_DIRECTORY: u8 = 0x02;
    /// Another record of the same file follows with the next extent
    /// (ECMA-119 §9.1.6): How a file of 4 GiB or more is recorded.
    pub const FLAG_MULTI_EXTENT: u8 = 0x80;
}

/// Most extents one file may have. A 2048-byte directory sector holds at most
/// about 60 records, so this allows a file of several TiB while bounding a
/// hostile directory.
const MAX_EXTENTS: usize = 4096;

#[derive(Clone)]
struct Inode {
    /// The directory record this node came from: its directory's extent LBA
    /// and its byte offset there. xorriso gives every empty file and every
    /// symlink the same extent LBA, so the record, not the extent, is what
    /// makes a node distinct.
    key: (u32, u32),
    lba: u32,
    /// The data length: The sum of `extents` for a multi-extent file.
    size: u64,
    /// Every extent in order, `(lba, length)`. A single-extent file has one.
    extents: Vec<(u32, u32)>,
    kind: FileKind,
    /// Symlink target bytes (Rock Ridge `SL`), `None` for non-symlinks.
    link_target: Option<Vec<u8>>,
    /// Rock Ridge `ZF`, `None` for uncompressed files. When set, `size` is the
    /// *compressed* extent size and the entry holds the logical file size.
    compressed: Option<rock_ridge::Compressed>,
    /// Permission bits from Rock Ridge `PX`; 0 where the volume records none.
    mode: u32,
}

/// The two records that head a directory's extent.
struct DotRecords {
    /// The directory's own data length, from `.`.
    size: u32,
    dot: rock_ridge::RrInfo,
    dot_dot: rock_ridge::RrInfo,
}

/// What one listing has returned so far.
#[derive(Default)]
struct Tally {
    entries: usize,
    bytes: usize,
}

impl Tally {
    fn add(&mut self, name: &str, inode: &Inode) -> Result<()> {
        self.entries += 1;
        self.bytes += name.len() + inode.link_target.as_ref().map_or(0, Vec::len);
        let (size, max) = if self.entries > MAX_DIR_ENTRIES {
            (self.entries, MAX_DIR_ENTRIES)
        } else if self.bytes > MAX_LISTING_BYTES {
            (self.bytes, MAX_LISTING_BYTES)
        } else {
            return Ok(());
        };
        Err(FoldError::FileTooLarge {
            size: size as u64,
            max: max as u64,
        })
    }
}

/// A mounted ISO9660 volume.
pub struct Iso9660<S: BlockSource> {
    src: S,
    block_size: u32,
    nodes: Vec<Inode>,
    /// Intern table: directory record → node index, so repeated walks don't
    /// grow the node list without bound.
    by_record: BTreeMap<(u32, u32), NodeId>,
    /// Rock Ridge present on this volume (SUSP `SP` found in the root).
    rock_ridge: bool,
    /// SUSP skip length (bytes to ignore at the start of each System Use area).
    susp_skip: usize,
    /// This volume's chosen name tree is the Joliet SVD ⇒ decode file identifiers
    /// as UCS-2 (UTF-16BE). Mutually exclusive with `rock_ridge`.
    joliet: bool,
    /// El Torito boot catalog LBA, captured from the boot-record VD (if any).
    el_torito_catalog_lba: Option<u32>,
}

impl<S: BlockSource> Iso9660<S> {
    fn intern(&mut self, inode: Inode) -> Result<NodeId> {
        if let Some(&id) = self.by_record.get(&inode.key) {
            return Ok(id);
        }
        self.nodes.try_reserve(1).map_err(|_| out_of_memory())?;
        let key = inode.key;
        let id = self.nodes.len() as NodeId;
        self.nodes.push(inode);
        self.by_record.insert(key, id);
        Ok(id)
    }

    fn inode(&self, node: NodeId) -> Result<Inode> {
        self.nodes
            .get(node as usize)
            .cloned()
            .ok_or(FoldError::NotFound)
    }

    /// Read a directory's whole extent into memory. The length is the image's
    /// claim, so it is bounded by the cap and the volume before allocating.
    fn read_dir_extent(&mut self, inode: &Inode) -> Result<Vec<u8>> {
        if inode.size > MAX_DIR_BYTES {
            return Err(FoldError::FileTooLarge {
                size: inode.size,
                max: MAX_DIR_BYTES,
            });
        }
        let off = u64::from(inode.lba) * u64::from(self.block_size);
        if off + inode.size > self.src.len() {
            return Err(FoldError::Corrupt("iso: directory past the volume"));
        }
        let mut buf = zeroed(inode.size as usize)?;
        self.src.read_at(off, &mut buf)?;
        Ok(buf)
    }

    /// Read the root directory's "." record and detect the SUSP `SP` indicator,
    /// returning the per-record skip length if Rock Ridge is present.
    fn detect_susp(&mut self, root: &Inode) -> Result<Option<usize>> {
        let buf = self.read_dir_extent(root)?;
        if buf.is_empty() {
            return Ok(None);
        }
        let len = buf[0] as usize;
        let rec = buf
            .get(..len)
            .ok_or(FoldError::Corrupt("iso: short root record"))?;
        let fi_len = *rec
            .get(dr::LEN_FI)
            .ok_or(FoldError::Corrupt("iso: short root record"))? as usize;
        let pad = usize::from(fi_len.is_multiple_of(2));
        let su_start = dr::FILE_ID + fi_len + pad;
        let su = rec.get(su_start..).unwrap_or(&[]);
        Ok(rock_ridge::detect_sp(su))
    }

    /// Read the `.` and `..` records of the directory at block `lba`. Both fit
    /// in its first block.
    fn read_dot_records(&mut self, lba: u32) -> Result<DotRecords> {
        let bs = self.block_size as usize;
        let at = u64::from(lba) * u64::from(self.block_size);
        if at + bs as u64 > self.src.len() {
            return Err(FoldError::Corrupt("iso: directory past the volume"));
        }
        let mut block = [0u8; MAX_BLOCK_SIZE];
        self.src.read_at(at, &mut block[..bs])?;
        let dot = record_at(&block[..bs], 0)?;
        let dot_dot = record_at(&block[..bs], dot.len())?;
        if first_fi(&block, 0)? != [0] || first_fi(&block, dot.len())? != [1] {
            return Err(FoldError::Corrupt("iso: directory without . and .."));
        }
        // The root's `.` starts with `SP`, which the skip length doesn't apply to.
        let skip = self.susp_skip;
        let system_use = |rec: &[u8]| {
            let su = rec.get(dr::FILE_ID + 1..).unwrap_or(&[]);
            su.get(skip..).unwrap_or(&[]).to_vec()
        };
        Ok(DotRecords {
            size: le_u32(dot, dr::DATA_LEN_LE)?,
            dot: self.parse_rock_ridge(&system_use(dot))?,
            dot_dot: self.parse_rock_ridge(&system_use(dot_dot))?,
        })
    }

    /// The directory a `CL` record stands for (RRIP 4.1.5). Its `PL` has to
    /// name the directory the `CL` record is in, so a `CL` can't point back up
    /// the tree.
    fn follow_child_link(&mut self, child: u32, parent: u32, inode: &mut Inode) -> Result<()> {
        let records = self.read_dot_records(child)?;
        if records.dot_dot.parent_link != Some(parent) {
            return Err(FoldError::Corrupt(
                "iso: relocated directory doesn't name its parent",
            ));
        }
        inode.lba = child;
        inode.size = u64::from(records.size);
        inode.extents.clear();
        inode.extents.push((child, records.size));
        inode.kind = FileKind::Directory;
        inode.mode = records.dot.mode.unwrap_or(inode.mode);
        Ok(())
    }

    /// Iterate the records in a directory extent, invoking `f` for each non-dot
    /// entry with (name, child Inode). The records of a multi-extent file are
    /// gathered into one entry, named and keyed by its first record.
    fn for_each_entry(
        &mut self,
        dir: Inode,
        mut f: impl FnMut(String, Inode) -> Result<()>,
    ) -> Result<()> {
        let dir_lba = dir.lba;
        let buf = self.read_dir_extent(&dir)?;
        let mut tally = Tally::default();
        let bs = self.block_size as usize;
        let mut pos = 0usize;
        // The first record and the extents so far of a multi-extent file.
        let mut pending: Option<(String, Inode)> = None;
        while pos < buf.len() {
            let len = buf[pos] as usize;
            if len == 0 {
                // Padding to the next logical-sector boundary.
                let next = (pos / bs + 1) * bs;
                if next <= pos {
                    break;
                }
                pos = next;
                continue;
            }
            let rec = buf
                .get(pos..pos + len)
                .ok_or(FoldError::Corrupt("iso: directory record overruns extent"))?;
            let fi_len = *rec
                .get(dr::LEN_FI)
                .ok_or(FoldError::Corrupt("iso: short record"))? as usize;
            let fi = rec
                .get(dr::FILE_ID..dr::FILE_ID + fi_len)
                .ok_or(FoldError::Corrupt("iso: file id overruns record"))?;
            // Skip "." (0x00) and ".." (0x01).
            let is_dot = fi_len == 1 && (fi[0] == 0x00 || fi[0] == 0x01);
            if !is_dot {
                let flags = *rec
                    .get(dr::FILE_FLAGS)
                    .ok_or(FoldError::Corrupt("iso: short flags"))?;
                let is_dir = flags & dr::FLAG_DIRECTORY != 0;
                let lba = data_lba(rec)?;
                let size = le_u32(rec, dr::DATA_LEN_LE)?;
                let more = flags & dr::FLAG_MULTI_EXTENT != 0;

                // A later record of a multi-extent file adds its extent.
                if let Some((first, mut inode)) = pending.take() {
                    if is_dir || fi != first_fi(&buf, inode.key.1 as usize)? {
                        return Err(FoldError::Corrupt("iso: broken multi-extent chain"));
                    }
                    if inode.extents.len() >= MAX_EXTENTS {
                        return Err(FoldError::Corrupt("iso: too many extents"));
                    }
                    inode.extents.push((lba, size));
                    inode.size += u64::from(size);
                    if more {
                        pending = Some((first, inode));
                    } else {
                        tally.add(&first, &inode)?;
                        f(first, inode)?;
                    }
                    pos += len;
                    continue;
                }

                let mut name = if self.joliet {
                    decode_name_joliet(fi, is_dir)?
                } else {
                    decode_name(fi, is_dir)?
                };
                let mut kind = if is_dir {
                    FileKind::Directory
                } else {
                    FileKind::Regular
                };
                let mut link_target = None;
                let mut compressed = None;
                let mut mode = 0;
                let mut child_link = None;

                if self.rock_ridge {
                    // System Use area: after the file id (+ a pad byte when LEN_FI
                    // is even), minus the SUSP skip length.
                    let pad = usize::from(fi_len.is_multiple_of(2));
                    let su_start = dr::FILE_ID + fi_len + pad;
                    if let Some(su) = rec.get(su_start..) {
                        let su = su.get(self.susp_skip..).unwrap_or(&[]);
                        let rr = self.parse_rock_ridge(su)?;
                        if rr.relocated {
                            pos += len;
                            continue;
                        }
                        child_link = rr.child_link;
                        mode = rr.mode.unwrap_or(0);
                        if let Some(n) = rr.name {
                            name = n;
                        }
                        if let Some(target) = rr.symlink_target {
                            kind = FileKind::Symlink;
                            link_target = Some(target);
                        }
                        compressed = rr.compressed;
                    }
                }
                let mut inode = Inode {
                    key: (dir_lba, pos as u32),
                    lba,
                    size: u64::from(size),
                    extents: vec![(lba, size)],
                    kind,
                    link_target,
                    compressed,
                    mode,
                };
                if let Some(child) = child_link {
                    self.follow_child_link(child, dir_lba, &mut inode)?;
                }
                if more && inode.kind != FileKind::Directory {
                    pending = Some((name, inode));
                } else {
                    tally.add(&name, &inode)?;
                    f(name, inode)?;
                }
            }
            pos += len;
        }
        if pending.is_some() {
            return Err(FoldError::Corrupt(
                "iso: multi-extent file without its last record",
            ));
        }
        Ok(())
    }

    /// Parse a record's Rock Ridge entries, following its chain of continuation
    /// areas (`CE`), which hold what didn't fit in the record: the rest of a
    /// long name or link target, for example. A continuation area that lies
    /// outside the volume is corrupt.
    fn parse_rock_ridge(&mut self, su: &[u8]) -> Result<rock_ridge::RrInfo> {
        let mut parser = rock_ridge::RrParser::default();
        let mut next = parser.feed(su);
        let mut hops = 0;
        while let Some(ce) = next {
            hops += 1;
            if hops > MAX_CONTINUATIONS || ce.len == 0 || ce.len > self.block_size {
                return Err(FoldError::Corrupt("iso: bad Rock Ridge continuation area"));
            }
            let at = u64::from(ce.block) * u64::from(self.block_size) + u64::from(ce.offset);
            if at + u64::from(ce.len) > self.src.len() {
                return Err(FoldError::Corrupt(
                    "iso: Rock Ridge continuation past the volume",
                ));
            }
            // `open` bounds the block size, which bounds `ce.len`.
            let mut area = [0u8; MAX_BLOCK_SIZE];
            let area = &mut area[..ce.len as usize];
            self.src.read_at(at, area)?;
            next = parser.feed(area);
        }
        parser.finish()
    }

    /// The El Torito **UEFI** boot image as a byte-range on this source, or
    /// `None` if the volume has no UEFI boot entry. A side-channel *outside* the
    /// filesystem surface (it has no directory/inode analogue): boot-from-ISO
    /// uses it to locate the embedded UEFI loader. The byte range is
    /// `image.lba * 2048 .. + image.sectors * 512`.
    pub fn el_torito_uefi_image(&mut self) -> Result<Option<el_torito::UefiImage>> {
        let Some(cat_lba) = self.el_torito_catalog_lba else {
            return Ok(None);
        };
        let off = u64::from(cat_lba) * u64::from(self.block_size);
        if off + VD_SIZE as u64 > self.src.len() {
            return Ok(None);
        }
        let mut cat = [0u8; VD_SIZE];
        self.src.read_at(off, &mut cat)?;
        let Some(mut image) = el_torito::parse_catalog(&cat) else {
            return Ok(None);
        };
        // A sector count of 0 or 1 doesn't give the image's size; archiso's
        // appended EFI partition is entered that way. The image is a FAT file
        // system, so its own boot sector does.
        if image.sectors <= 1 {
            let mut boot = [0u8; 512];
            let at = u64::from(image.lba) * u64::from(self.block_size);
            if at + 512 <= self.src.len() {
                self.src.read_at(at, &mut boot)?;
                if let Some(sectors) = el_torito::fat_image_sectors(&boot) {
                    image.sectors = sectors;
                }
            }
        }
        Ok(Some(image))
    }

    /// Read a zisofs (paged-zlib) compressed file: the data extent begins with a
    /// 16-byte header + a block-pointer table; each block is zlib-compressed (a
    /// zero-length pointer span is a hole). Decompression goes through the shared
    /// substrate codec.
    #[cfg(feature = "zisofs")]
    fn read_zisofs(
        &mut self,
        inode: &Inode,
        zi: rock_ridge::Zisofs,
        off: u64,
        buf: &mut [u8],
    ) -> Result<usize> {
        use lamfold::{decode, Codec};

        let uncompressed = u64::from(zi.uncompressed_size);
        if off >= uncompressed {
            return Ok(0);
        }
        // 32, 64 and 128 KiB are the zisofs block sizes; anything else would let
        // the image size the buffers below.
        if !(15..=17).contains(&zi.block_size_log2) {
            return Err(FoldError::Corrupt("zisofs: implausible block size"));
        }
        let block_size = 1u64 << zi.block_size_log2;
        let n_blocks = uncompressed.div_ceil(block_size) as usize;
        let table_bytes = (n_blocks + 1)
            .checked_mul(4)
            .ok_or(FoldError::Corrupt("zisofs: block table overflow"))?;
        let head_len = checked_full_read_len(16u64 + table_bytes as u64)?;
        let extent_off = u64::from(inode.lba) * u64::from(self.block_size);
        let mut head = zeroed(head_len)?;
        self.src.read_at(extent_off, &mut head)?;
        if head[..8] != ZISOFS_MAGIC {
            return Err(FoldError::Corrupt("zisofs: bad magic"));
        }
        let ptr = |i: usize| -> u32 {
            let o = 16 + i * 4;
            u32::from_le_bytes([head[o], head[o + 1], head[o + 2], head[o + 3]])
        };

        let want = core::cmp::min(buf.len() as u64, uncompressed - off) as usize;
        let mut produced = 0;
        let mut cur = off;
        while produced < want {
            let blk = (cur / block_size) as usize;
            let blk_base = blk as u64 * block_size;
            let this_uncomp = core::cmp::min(block_size, uncompressed - blk_base) as usize;
            let cstart = u64::from(ptr(blk));
            let cend = u64::from(ptr(blk + 1));
            let decompressed: Vec<u8> = if cend <= cstart {
                zeroed(this_uncomp)? // a hole
            } else {
                // zlib grows incompressible data by far less than this.
                if cend - cstart > 2 * block_size {
                    return Err(FoldError::Corrupt("zisofs: implausible compressed block"));
                }
                let mut cbuf = zeroed((cend - cstart) as usize)?;
                self.src.read_at(extent_off + cstart, &mut cbuf)?;
                decode(Codec::Zlib, &cbuf, this_uncomp)?
            };
            let in_blk = (cur - blk_base) as usize;
            let avail = decompressed.len().saturating_sub(in_blk);
            let take = core::cmp::min(avail, want - produced);
            if take == 0 {
                break;
            }
            buf[produced..produced + take].copy_from_slice(&decompressed[in_blk..in_blk + take]);
            produced += take;
            cur += take as u64;
        }
        Ok(produced)
    }
}

impl<S: BlockSource> FoldFrontend<S> for Iso9660<S> {
    const TAG: &'static str = "iso9660";

    fn probe(src: &mut S) -> Result<bool> {
        let mut hdr = [0u8; 8];
        if src.len() < VD_REGION_OFFSET + hdr.len() as u64 {
            return Ok(false);
        }
        src.read_at(VD_REGION_OFFSET, &mut hdr)?;
        // "CD001" at offset 1 of the first volume descriptor.
        Ok(&hdr[1..6] == STANDARD_ID)
    }

    fn open(src: S, _cx: &mut SubstrateCtx<'_>) -> Result<Self> {
        let mut me = Iso9660 {
            src,
            block_size: 2048,
            nodes: Vec::new(),
            by_record: BTreeMap::new(),
            rock_ridge: false,
            susp_skip: 0,
            joliet: false,
            el_torito_catalog_lba: None,
        };
        let mut vd = [0u8; VD_SIZE];
        let mut pvd_root: Option<Inode> = None;
        let mut joliet_root: Option<Inode> = None;
        for i in 0..MAX_VD_SCAN {
            let off = VD_REGION_OFFSET + i * VD_SIZE as u64;
            if off + VD_SIZE as u64 > me.src.len() {
                break;
            }
            me.src.read_at(off, &mut vd)?;
            if &vd[1..6] != STANDARD_ID {
                return Err(FoldError::Corrupt("iso: missing CD001 standard id"));
            }
            match vd[0] {
                VD_TYPE_PRIMARY => {
                    // Logical block size: both-endian u16 at offset 128 (LE half).
                    me.block_size = u32::from(le_u16(&vd, 128)?);
                    if me.block_size == 0 {
                        return Err(FoldError::Corrupt("iso: zero logical block size"));
                    }
                    if !matches!(me.block_size, 512 | 1024 | 2048) {
                        return Err(FoldError::Corrupt("iso: bad logical block size"));
                    }
                    pvd_root = Some(root_record(&vd)?);
                    // Don't break — boot-record / supplementary descriptors follow.
                }
                VD_TYPE_BOOT_RECORD => {
                    if vd.get(7..7 + EL_TORITO_ID.len()) == Some(EL_TORITO_ID) {
                        me.el_torito_catalog_lba = Some(le_u32(&vd, ET_CATALOG_PTR_OFFSET)?);
                    }
                }
                VD_TYPE_SUPPLEMENTARY => {
                    // A Supplementary VD with a Joliet escape sequence carries the
                    // UCS-2 name tree.
                    let esc = &vd[JOLIET_ESCAPE_OFFSET..JOLIET_ESCAPE_OFFSET + 3];
                    if esc[..2] == JOLIET_ESCAPE_PREFIX && matches!(esc[2], 0x40 | 0x43 | 0x45) {
                        joliet_root = Some(root_record(&vd)?);
                    }
                }
                VD_TYPE_TERMINATOR => break,
                _ => continue,
            }
        }
        let pvd_root = pvd_root.ok_or(FoldError::Corrupt("iso: no primary volume descriptor"))?;

        // Name-tree preference: Rock Ridge (full POSIX) > Joliet (UCS-2) > base.
        // Rock Ridge lives on the PVD tree; detect it via the root "." SP entry.
        let root = if let Some(skip) = me.detect_susp(&pvd_root)? {
            me.rock_ridge = true;
            me.susp_skip = skip;
            let mut root = pvd_root;
            // The root's own mode. Failing to read it doesn't fail the mount.
            let saved = core::mem::replace(&mut me.susp_skip, 0);
            if let Ok(records) = me.read_dot_records(root.lba) {
                root.mode = records.dot.mode.unwrap_or(0);
            }
            me.susp_skip = saved;
            root
        } else if let Some(jr) = joliet_root {
            me.joliet = true;
            jr
        } else {
            pvd_root
        };
        me.intern(root)?; // node 0 = root
        Ok(me)
    }

    fn root(&self) -> NodeId {
        0
    }

    fn lookup(
        &mut self,
        dir: NodeId,
        name: &str,
        _cx: &mut SubstrateCtx<'_>,
    ) -> Result<Option<NodeId>> {
        let dir_inode = self.inode(dir)?;
        if dir_inode.kind != FileKind::Directory {
            return Err(FoldError::NotDirectory);
        }
        let mut found: Option<Inode> = None;
        self.for_each_entry(dir_inode, |n, inode| {
            if found.is_none() && n == name {
                found = Some(inode);
            }
            Ok(())
        })?;
        found.map(|i| self.intern(i)).transpose()
    }

    fn read_dir(&mut self, dir: NodeId, _cx: &mut SubstrateCtx<'_>) -> Result<Vec<DirEntry>> {
        let dir_inode = self.inode(dir)?;
        if dir_inode.kind != FileKind::Directory {
            return Err(FoldError::NotDirectory);
        }
        let mut collected: Vec<(String, Inode)> = Vec::new();
        self.for_each_entry(dir_inode, |n, inode| {
            collected.try_reserve(1).map_err(|_| out_of_memory())?;
            collected.push((n, inode));
            Ok(())
        })?;
        let mut out = Vec::new();
        out.try_reserve_exact(collected.len())
            .map_err(|_| out_of_memory())?;
        for (name, inode) in collected {
            let kind = inode.kind;
            let node = self.intern(inode)?;
            out.push(DirEntry { name, node, kind });
        }
        Ok(out)
    }

    fn metadata(&mut self, node: NodeId, _cx: &mut SubstrateCtx<'_>) -> Result<Metadata> {
        let inode = self.inode(node)?;
        // A zisofs file's logical size is its *uncompressed* length, not the
        // compressed extent recorded in the directory record.
        let size = match inode.compressed {
            Some(rock_ridge::Compressed::Zisofs(z)) => u64::from(z.uncompressed_size),
            Some(rock_ridge::Compressed::Unknown { uncompressed_size }) => {
                uncompressed_size.unwrap_or(inode.size)
            }
            None => inode.size,
        };
        Ok(Metadata {
            kind: inode.kind,
            size,
            mode: inode.mode,
        })
    }

    fn read_at(
        &mut self,
        node: NodeId,
        off: u64,
        buf: &mut [u8],
        _cx: &mut SubstrateCtx<'_>,
    ) -> Result<usize> {
        let inode = self.inode(node)?;
        if inode.kind == FileKind::Directory {
            return Err(FoldError::IsDirectory);
        }
        match inode.compressed {
            #[cfg(feature = "zisofs")]
            Some(rock_ridge::Compressed::Zisofs(zi)) => {
                return self.read_zisofs(&inode, zi, off, buf)
            }
            #[cfg(not(feature = "zisofs"))]
            Some(rock_ridge::Compressed::Zisofs(_)) => {
                return Err(FoldError::Unsupported(
                    "zisofs-compressed file: enable the `zisofs` feature",
                ))
            }
            Some(rock_ridge::Compressed::Unknown { .. }) => {
                return Err(FoldError::Unsupported(
                    "iso: unsupported zisofs version or algorithm",
                ))
            }
            None => {}
        }
        if off >= inode.size {
            return Ok(0);
        }
        let n = core::cmp::min(buf.len() as u64, inode.size - off) as usize;
        // Walk the extents in order; a read may span from one into the next.
        let bs = u64::from(self.block_size);
        let mut done = 0usize;
        let mut start = 0u64; // file offset where the current extent begins
        for &(lba, len) in &inode.extents {
            let len = u64::from(len);
            let pos = off + done as u64;
            if done == n {
                break;
            }
            if pos < start + len {
                let within = pos - start;
                let take = core::cmp::min((n - done) as u64, len - within) as usize;
                let at = u64::from(lba) * bs + within;
                self.src.read_at(at, &mut buf[done..done + take])?;
                done += take;
            }
            start += len;
        }
        Ok(done)
    }

    fn read_link(&mut self, node: NodeId, _cx: &mut SubstrateCtx<'_>) -> Result<Option<Vec<u8>>> {
        Ok(self.inode(node)?.link_target)
    }
}

fn out_of_memory() -> FoldError {
    FoldError::Io("iso: out of memory")
}

/// A zero-filled buffer of an image-declared, already bounded length.
fn zeroed(len: usize) -> Result<Vec<u8>> {
    // Filled a chunk at a time: `resize` writes byte by byte under fuzzer
    // instrumentation, which slows a directory walk several times over.
    const ZEROS: [u8; 512] = [0; 512];
    let mut v = Vec::new();
    v.try_reserve_exact(len).map_err(|_| out_of_memory())?;
    while v.len() < len {
        v.extend_from_slice(&ZEROS[..(len - v.len()).min(ZEROS.len())]);
    }
    Ok(v)
}

/// The whole directory record at `pos` of `buf`.
fn record_at(buf: &[u8], pos: usize) -> Result<&[u8]> {
    let len = usize::from(
        *buf.get(pos)
            .ok_or(FoldError::Corrupt("iso: short record"))?,
    );
    if len < dr::FILE_ID + 1 {
        return Err(FoldError::Corrupt("iso: short record"));
    }
    buf.get(pos..pos + len)
        .ok_or(FoldError::Corrupt("iso: directory record overruns extent"))
}

/// The block a record's data starts at: Its extent begins with the extended
/// attribute record, when it has one (ECMA-119 §9.1.2).
fn data_lba(rec: &[u8]) -> Result<u32> {
    let xar = *rec.get(1).ok_or(FoldError::Corrupt("iso: short record"))?;
    le_u32(rec, dr::EXTENT_LBA_LE)?
        .checked_add(u32::from(xar))
        .ok_or(FoldError::Corrupt("iso: extent past the volume"))
}

/// The file identifier of the directory record at `pos` of `buf`.
fn first_fi(buf: &[u8], pos: usize) -> Result<&[u8]> {
    let len = usize::from(
        *buf.get(pos)
            .ok_or(FoldError::Corrupt("iso: short record"))?,
    );
    let rec = buf
        .get(pos..pos + len)
        .ok_or(FoldError::Corrupt("iso: directory record overruns extent"))?;
    let fi_len = usize::from(
        *rec.get(dr::LEN_FI)
            .ok_or(FoldError::Corrupt("iso: short record"))?,
    );
    rec.get(dr::FILE_ID..dr::FILE_ID + fi_len)
        .ok_or(FoldError::Corrupt("iso: file id overruns record"))
}

/// Extract the root directory record (offset 156, 34 bytes) of a volume
/// descriptor (PVD or Joliet SVD) as an [`Inode`].
fn root_record(vd: &[u8]) -> Result<Inode> {
    let rdr = vd
        .get(156..156 + 34)
        .ok_or(FoldError::Corrupt("iso: short root directory record"))?;
    let lba = data_lba(rdr)?;
    let size = le_u32(rdr, dr::DATA_LEN_LE)?;
    Ok(Inode {
        key: ROOT_KEY,
        lba,
        size: u64::from(size),
        extents: vec![(lba, size)],
        kind: FileKind::Directory,
        link_target: None,
        compressed: None,
        mode: 0,
    })
}

/// Decode a Joliet (UCS-2 / UTF-16BE) file identifier, stripping the `;version`
/// suffix from file names.
fn decode_name_joliet(fi: &[u8], is_dir: bool) -> Result<String> {
    let units = fi.as_chunks::<2>().0.iter().map(|&c| u16::from_be_bytes(c));
    let mut s = String::new();
    for ch in char::decode_utf16(units) {
        s.push(ch.map_err(|_| FoldError::InvalidPath("iso: bad UTF-16 in joliet name"))?);
    }
    if is_dir {
        Ok(s)
    } else {
        let base = s.split(';').next().unwrap_or(&s);
        let base = base.strip_suffix('.').unwrap_or(base);
        Ok(String::from(base))
    }
}

/// Read the little-endian half of a "both-endian" u16 (ECMA-119 §7.2.3).
fn le_u16(b: &[u8], off: usize) -> Result<u16> {
    b.get(off..off + 2)
        .and_then(|s| s.try_into().ok())
        .map(u16::from_le_bytes)
        .ok_or(FoldError::Corrupt("iso: truncated u16 field"))
}

/// Read the little-endian half of a "both-endian" u32 (ECMA-119 §7.3.3).
fn le_u32(b: &[u8], off: usize) -> Result<u32> {
    b.get(off..off + 4)
        .and_then(|s| s.try_into().ok())
        .map(u32::from_le_bytes)
        .ok_or(FoldError::Corrupt("iso: truncated u32 field"))
}

/// Decode an ISO9660 file identifier: ASCII d-characters, with the `;version`
/// suffix stripped from file names (directories carry no version). Rock Ridge /
/// Joliet supply real-case / Unicode names separately; the base name is the raw
/// (uppercase) identifier.
fn decode_name(fi: &[u8], is_dir: bool) -> Result<String> {
    let raw =
        core::str::from_utf8(fi).map_err(|_| FoldError::InvalidPath("iso: non-utf8 file id"))?;
    let name = if is_dir {
        raw
    } else {
        // Strip ";version"; also drop a trailing '.' on extensionless names.
        let base = raw.split(';').next().unwrap_or(raw);
        base.strip_suffix('.').unwrap_or(base)
    };
    Ok(String::from(name))
}
