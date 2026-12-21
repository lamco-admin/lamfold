//! UDF reader (ECMA-167 / OSTA UDF), clean-roomed from the free specs.
//!
//! Descriptor chain: Anchor VD Pointer → Main Volume Descriptor Sequence
//! (Partition Descriptor → partition start; Logical Volume Descriptor → block
//! size, partition map and the File Set Descriptor long_ad) → File Set
//! Descriptor → root ICB. Inodes are File Entries (tag 261), or Extended File
//! Entries (tag 266) from UDF 2.00 on; directory entries are File Identifier
//! Descriptors; file and directory data is inline, short_ad or long_ad.
//!
//! No `unsafe`: Every on-disk field is read through bounds-checked
//! little-endian helpers, descriptor tags are verified before use, and buffers
//! sized by the image are capped and allocated fallibly.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use lamfold::{
    checked_full_read_len, BlockSource, DirEntry, FileKind, FoldError, FoldFrontend, Metadata,
    NodeId, Result, SubstrateCtx,
};

/// The sector of the first anchor, and the distance of the second from the
/// last sector; the third is the last sector itself (OSTA UDF 2.2.3).
const ANCHOR_SECTOR: u32 = 256;
/// Descriptor tag identifiers (ECMA-167 §3 / §4).
const TAG_AVDP: u16 = 2;
const TAG_PARTITION: u16 = 5;
const TAG_LOGICAL_VOLUME: u16 = 6;
const TAG_TERMINATING: u16 = 8;
const TAG_FILE_SET: u16 = 256;
const TAG_FID: u16 = 257;
const TAG_ALLOCATION_EXTENT: u16 = 258;
const TAG_FILE_ENTRY: u16 = 261;
const TAG_EXTENDED_FILE_ENTRY: u16 = 266;
/// ICBTag FileType values.
const FT_DIRECTORY: u8 = 4;
const FT_REGULAR: u8 = 5;
const FT_SYMLINK: u8 = 12;
const MAX_VDS_SECTORS: u32 = 64;
/// The logical block sizes UDF volumes are written with.
const BLOCK_SIZES: [u32; 4] = [2048, 512, 1024, 4096];
/// A directory is read whole, so what it claims is capped before any of it is.
const MAX_DIR_BYTES: u64 = 64 << 20;
/// A link's data is path components, read whole; a Linux path is 4 KiB.
const MAX_SYMLINK_BYTES: u64 = 64 << 10;
/// Overlapping extents can repeat one block, so the byte cap alone doesn't
/// bound how many entries a small image lists.
const MAX_DIR_ENTRIES: usize = 1 << 20;
/// A chain of Allocation Extent Descriptors can loop, so its length and what
/// it describes are both capped.
const MAX_CONTINUATIONS: u32 = 1 << 16;
const MAX_EXTENTS: usize = 1 << 20;

#[derive(Clone, Copy)]
struct Extent {
    /// Partition block, or `None` for an unrecorded/sparse extent (reads as zeros).
    lbn: Option<u32>,
    len: u32,
}

enum FileData {
    Inline(Vec<u8>),
    Extents(Vec<Extent>),
}

/// What a listing needs of a File Entry. Where its data is gets read on use:
/// An allocation list can be long, and most listed files are never opened.
#[derive(Clone, Copy)]
struct Node {
    /// Partition block of the File Entry.
    lbn: u32,
    kind: FileKind,
    size: u64,
    /// POSIX permission, setuid, setgid and sticky bits, without the type.
    mode: u32,
}

struct FileEntry {
    block: Vec<u8>,
    kind: FileKind,
    size: u64,
    mode: u32,
    /// Where the allocation descriptors, or the inline data, are in `block`.
    ads: core::ops::Range<usize>,
    ad_type: u16,
}

/// A mounted UDF volume.
pub struct Udf<S: BlockSource> {
    src: S,
    block_size: u32,
    partition_start: u32,
    nodes: Vec<Node>,
    by_lbn: BTreeMap<u32, NodeId>,
    /// The data location of the node read last, so that reading a file in
    /// pieces walks its allocation list once.
    loaded: Option<(NodeId, FileData)>,
}

/// An Anchor Volume Descriptor Pointer, and the block size it was found with.
struct Anchor {
    block_size: u32,
    mvds_len: u32,
    mvds_loc: u32,
}

/// Look for an anchor at every place one can be, for every block size. The
/// sector number in its tag is what tells the block sizes apart.
fn find_anchor<S: BlockSource>(src: &mut S) -> Result<Option<Anchor>> {
    let mut buf = [0u8; 4096];
    // `None` is sector 256; `Some(back)` counts back from the last sector.
    for back in [None, Some(ANCHOR_SECTOR), Some(0)] {
        for block_size in BLOCK_SIZES {
            let size = u64::from(block_size);
            let sector = match back {
                None => Some(ANCHOR_SECTOR),
                Some(back) => (src.len() / size)
                    .checked_sub(1 + u64::from(back))
                    .and_then(|n| u32::try_from(n).ok()),
            };
            let Some(sector) = sector else { continue };
            let off = u64::from(sector) * size;
            if off + size > src.len() {
                continue;
            }
            let Some(block) = buf.get_mut(..block_size as usize) else {
                continue;
            };
            src.read_at(off, block)?;
            if verify_tag(block, TAG_AVDP, sector).is_ok() {
                return Ok(Some(Anchor {
                    block_size,
                    mvds_len: le_u32(block, 16)?,
                    mvds_loc: le_u32(block, 20)?,
                }));
            }
        }
    }
    Ok(None)
}

impl<S: BlockSource> Udf<S> {
    fn read_block(&mut self, lba: u32) -> Result<Vec<u8>> {
        let off = u64::from(lba) * u64::from(self.block_size);
        if off + u64::from(self.block_size) > self.src.len() {
            return Err(FoldError::Corrupt("udf: block past end of source"));
        }
        let mut b = zeroed(self.block_size as usize)?;
        self.src.read_at(off, &mut b)?;
        Ok(b)
    }

    /// Read partition block `lbn`, which must hold a descriptor.
    fn read_descriptor(&mut self, lbn: u32) -> Result<Vec<u8>> {
        self.read_block(address_in_partition(self.partition_start, lbn)?)
    }

    fn intern(&mut self, node: Node) -> Result<NodeId> {
        if let Some(&id) = self.by_lbn.get(&node.lbn) {
            return Ok(id);
        }
        let id = self.nodes.len() as NodeId;
        reserve(&mut self.nodes, 1)?;
        self.nodes.push(node);
        self.by_lbn.insert(node.lbn, id);
        Ok(id)
    }

    fn node(&self, node: NodeId) -> Result<Node> {
        usize::try_from(node)
            .ok()
            .and_then(|i| self.nodes.get(i))
            .copied()
            .ok_or(FoldError::NotFound)
    }

    /// The node for the File Entry at `lbn`. One that can't be read becomes
    /// an `Other` node, so that it doesn't take its directory down with it;
    /// reading it reports why.
    fn child(&mut self, lbn: u32) -> Result<NodeId> {
        if let Some(&id) = self.by_lbn.get(&lbn) {
            return Ok(id);
        }
        let node = match self.read_fe(lbn) {
            Ok(fe) => Node {
                lbn,
                kind: fe.kind,
                size: fe.size,
                mode: fe.mode,
            },
            Err(FoldError::Corrupt(_) | FoldError::Unsupported(_)) => Node {
                lbn,
                kind: FileKind::Other,
                size: 0,
                mode: 0,
            },
            Err(e) => return Err(e),
        };
        self.intern(node)
    }

    /// Run `f` with where a node's data is. The location is kept for the next
    /// call on the same node, and a `Send` type can't share it, so it's lent.
    fn with_data<R>(
        &mut self,
        node: NodeId,
        f: impl FnOnce(&mut Self, &FileData) -> Result<R>,
    ) -> Result<R> {
        let data = match self.loaded.take() {
            Some((id, data)) if id == node => data,
            _ => {
                let fe = self.read_fe(self.node(node)?.lbn)?;
                self.file_data(&fe)?
            }
        };
        let result = f(self, &data);
        self.loaded = Some((node, data));
        result
    }

    /// Read the File Entry (tag 261) or Extended File Entry (tag 266) at
    /// partition block `lbn`.
    fn read_fe(&mut self, lbn: u32) -> Result<FileEntry> {
        let buf = self.read_descriptor(lbn)?;
        // The Extended File Entry (ECMA-167 4/14.17), which UDF 2.00 and later
        // write, matches the File Entry up to the information length and adds
        // object size, creation time, a stream directory and a reserved field
        // before the extended-attribute and allocation-descriptor lengths.
        let id = le_u16(&buf, 0)?;
        let (l_ea_at, l_ad_at, ea_start) = match id {
            TAG_FILE_ENTRY => (168, 172, 176usize),
            TAG_EXTENDED_FILE_ENTRY => (208, 212, 216usize),
            _ => return Err(FoldError::Corrupt("udf: expected a File Entry")),
        };
        verify_tag(&buf, id, lbn)?;
        let file_type = *buf.get(27).ok_or(FoldError::Corrupt("udf: short ICBTag"))?;
        let ad_type = le_u16(&buf, 34)? & 0x7;
        let size = le_u64(&buf, 56)?;
        let mode = posix_mode(le_u32(&buf, 44)?, le_u16(&buf, 34)?);
        let l_ea = le_u32(&buf, l_ea_at)? as usize;
        let l_ad = le_u32(&buf, l_ad_at)? as usize;
        let ad_off = ea_start
            .checked_add(l_ea)
            .ok_or(FoldError::Corrupt("udf: L_EA overflow"))?;
        let ad_end = ad_off
            .checked_add(l_ad)
            .filter(|&end| end <= buf.len())
            .ok_or(FoldError::Corrupt(
                "udf: allocation descriptors out of bounds",
            ))?;

        let kind = match file_type {
            FT_DIRECTORY => FileKind::Directory,
            FT_REGULAR => FileKind::Regular,
            FT_SYMLINK => FileKind::Symlink,
            _ => FileKind::Other,
        };
        Ok(FileEntry {
            block: buf,
            kind,
            size,
            mode,
            ads: ad_off..ad_end,
            ad_type,
        })
    }

    fn file_data(&mut self, fe: &FileEntry) -> Result<FileData> {
        let ads = fe.block.get(fe.ads.clone()).ok_or(FoldError::Corrupt(
            "udf: allocation descriptors out of bounds",
        ))?;
        match fe.ad_type {
            0 => self.extents(ads, 8),
            1 => self.extents(ads, 16),
            3 => {
                // Inline: The data is the AD area itself.
                let n = checked_full_read_len(fe.size)?;
                let bytes = fe
                    .ads
                    .start
                    .checked_add(n)
                    .and_then(|end| fe.block.get(fe.ads.start..end))
                    .ok_or(FoldError::Corrupt("udf: inline data out of bounds"))?;
                let mut inline = Vec::new();
                reserve(&mut inline, n)?;
                inline.extend_from_slice(bytes);
                Ok(FileData::Inline(inline))
            }
            _ => Err(FoldError::Unsupported(
                "udf: extended_ad allocation descriptors not supported",
            )),
        }
    }

    /// Parse a short_ad (`stride` 8) or long_ad (`stride` 16) list into extents,
    /// following it into Allocation Extent Descriptors (ECMA-167 4/14.5). Both
    /// forms address blocks of the one partition.
    fn extents(&mut self, first: &[u8], stride: usize) -> Result<FileData> {
        let mut ex = Vec::new();
        let mut continuation = self.descriptors(first, stride, &mut ex)?;
        let mut hops = 0;
        while let Some(lbn) = continuation {
            hops += 1;
            if hops > MAX_CONTINUATIONS {
                return Err(FoldError::Corrupt(
                    "udf: allocation descriptor chain too long",
                ));
            }
            let block = self.read_descriptor(lbn)?;
            verify_tag(&block, TAG_ALLOCATION_EXTENT, lbn)?;
            let l_ad = le_u32(&block, 20)? as usize;
            let ads = l_ad
                .checked_add(24)
                .and_then(|end| block.get(24..end))
                .ok_or(FoldError::Corrupt(
                    "udf: allocation descriptors out of bounds",
                ))?;
            continuation = self.descriptors(ads, stride, &mut ex)?;
        }
        Ok(FileData::Extents(ex))
    }

    /// Add one area's extents to `ex`, and return the block the list continues
    /// in, if it does.
    fn descriptors(&self, ads: &[u8], stride: usize, ex: &mut Vec<Extent>) -> Result<Option<u32>> {
        for c in ads.chunks_exact(stride) {
            let raw = le_u32(c, 0)?;
            let len = raw & 0x3FFF_FFFF;
            let etype = raw >> 30;
            if len == 0 {
                break; // ECMA-167 4/12: A zero length ends the list.
            }
            // short_ad: Position @4; long_ad: Logical block @4, partition @8.
            let block = le_u32(c, 4)?;
            let recorded = etype == 0 || etype == 3;
            if recorded && stride == 16 {
                check_partition_ref(c, 8)?;
            }
            if etype == 3 {
                return Ok(Some(block));
            }
            if ex.len() >= MAX_EXTENTS {
                return Err(FoldError::Unsupported("udf: file has too many extents"));
            }
            reserve(ex, 1)?;
            ex.push(Extent {
                lbn: recorded.then_some(block),
                len,
            });
        }
        Ok(None)
    }

    fn symlink_target(&mut self, node: NodeId) -> Result<Vec<u8>> {
        let size = self.node(node)?.size;
        let bytes = self.with_data(node, |me, data| {
            me.read_whole(size, MAX_SYMLINK_BYTES, data)
        })?;
        parse_path_components(&bytes)
    }

    /// A directory's names and the File Entry block each one points at, from
    /// the directory's own data.
    fn entries(&mut self, dir: NodeId) -> Result<Vec<(String, u32)>> {
        let node = self.node(dir)?;
        let block_size = self.block_size;
        let (bytes, blocks) = self.with_data(dir, |me, data| {
            if node.kind != FileKind::Directory {
                return Err(FoldError::NotDirectory);
            }
            let bytes = me.read_whole(node.size, MAX_DIR_BYTES, data)?;
            Ok((bytes, BlockMap::new(node.lbn, data, block_size)?))
        })?;
        parse_fids(&bytes, MAX_DIR_ENTRIES, |p| blocks.block_of(p))
    }

    /// Byte offset in the source of partition block `lbn`.
    fn extent_offset(&self, lbn: u32) -> Result<u64> {
        let block = address_in_partition(self.partition_start, lbn)?;
        Ok(u64::from(block) * u64::from(self.block_size))
    }

    /// Read the whole data of a directory or symlink, which must cover the
    /// size it claims and be no more than `max`.
    fn read_whole(&mut self, size: u64, max: u64, data: &FileData) -> Result<Vec<u8>> {
        if size > max {
            return Err(FoldError::FileTooLarge { size, max });
        }
        let total = checked_full_read_len(size)?;
        let mut out = Vec::new();
        reserve(&mut out, total)?;
        match data {
            FileData::Inline(b) => out.extend_from_slice(b),
            FileData::Extents(ex) => {
                for e in ex {
                    let start = out.len();
                    if start >= total {
                        break;
                    }
                    let take = core::cmp::min(e.len as usize, total - start);
                    let lbn = e
                        .lbn
                        .ok_or(FoldError::Corrupt("udf: unrecorded extent in metadata"))?;
                    let at = self.extent_offset(lbn)?;
                    out.resize(start + take, 0);
                    self.src.read_at(at, &mut out[start..])?;
                }
            }
        }
        if out.len() < total {
            return Err(FoldError::Corrupt("udf: extents end early"));
        }
        Ok(out)
    }
}

impl<S: BlockSource> FoldFrontend<S> for Udf<S> {
    const TAG: &'static str = "udf";

    fn probe(src: &mut S) -> Result<bool> {
        Ok(find_anchor(src)?.is_some())
    }

    fn open(mut src: S, _cx: &mut SubstrateCtx<'_>) -> Result<Self> {
        let Anchor {
            block_size,
            mvds_len,
            mvds_loc,
        } = find_anchor(&mut src)?.ok_or(FoldError::Corrupt(
            "udf: no Anchor Volume Descriptor Pointer",
        ))?;
        let mut me = Udf {
            src,
            block_size,
            partition_start: 0,
            nodes: Vec::new(),
            by_lbn: BTreeMap::new(),
            loaded: None,
        };
        // Walk the Main VDS for the Partition + Logical Volume descriptors.
        let mut partitions: Vec<(u16, u32)> = Vec::new(); // (number, start)
        let mut lvd = None; // (logical_block_size, fsd_lb, partition number)
        let n_sectors = (mvds_len / block_size).min(MAX_VDS_SECTORS);
        for i in 0..n_sectors {
            let at = mvds_loc
                .checked_add(i)
                .ok_or(FoldError::Corrupt("udf: block address out of range"))?;
            let b = me.read_block(at)?;
            match le_u16(&b, 0)? {
                TAG_PARTITION => {
                    verify_tag(&b, TAG_PARTITION, at)?;
                    reserve(&mut partitions, 1)?;
                    partitions.push((le_u16(&b, 22)?, le_u32(&b, 188)?));
                }
                TAG_LOGICAL_VOLUME => {
                    verify_tag(&b, TAG_LOGICAL_VOLUME, at)?;
                    let lbs = le_u32(&b, 212)?;
                    let partition = physical_partition(&b)?;
                    check_partition_ref(&b, 256)?;
                    let fsd_lb = le_u32(&b, 252)?; // LogicalVolumeContentsUse long_ad
                    lvd = Some((lbs, fsd_lb, partition));
                }
                TAG_TERMINATING => break,
                _ => {}
            }
        }
        let (lbs, fsd_lb, partition) =
            lvd.ok_or(FoldError::Corrupt("udf: no Logical Volume Descriptor"))?;
        let partition_start = partitions
            .iter()
            .rev()
            .find_map(|&(number, start)| (number == partition).then_some(start))
            .ok_or(FoldError::Corrupt("udf: no Partition Descriptor"))?;
        me.partition_start = partition_start;
        if !BLOCK_SIZES.contains(&lbs) {
            return Err(FoldError::Unsupported(
                "udf: unsupported logical block size",
            ));
        }
        // UDF makes the sector and logical block sizes the same, and the anchor
        // was found by sector.
        if lbs != block_size {
            return Err(FoldError::Unsupported(
                "udf: logical block size differs from the sector size",
            ));
        }

        // File Set Descriptor → root directory ICB.
        let fsd = me.read_descriptor(fsd_lb)?;
        if le_u16(&fsd, 0)? != TAG_FILE_SET {
            return Err(FoldError::Corrupt("udf: no File Set Descriptor"));
        }
        verify_tag(&fsd, TAG_FILE_SET, fsd_lb)?;
        check_partition_ref(&fsd, 408)?;
        let root_icb_lb = le_u32(&fsd, 404)?; // Root Directory ICB long_ad
        let root = me.read_fe(root_icb_lb)?;
        me.intern(Node {
            lbn: root_icb_lb,
            kind: root.kind,
            size: root.size,
            mode: root.mode,
        })?; // node 0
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
        let Some((_, lbn)) = self.entries(dir)?.into_iter().find(|e| e.0 == name) else {
            return Ok(None);
        };
        let node = self.child(lbn)?;
        if self.node(node)?.kind == FileKind::Other {
            // Reports why, if this is an entry that couldn't be read.
            self.with_data(node, |_, _| Ok(()))?;
        }
        Ok(Some(node))
    }

    fn read_dir(&mut self, dir: NodeId, _cx: &mut SubstrateCtx<'_>) -> Result<Vec<DirEntry>> {
        let fids = self.entries(dir)?;
        let mut out = Vec::new();
        reserve(&mut out, fids.len())?;
        for (name, child_lbn) in fids {
            let node = self.child(child_lbn)?;
            let kind = self.node(node)?.kind;
            out.push(DirEntry { name, node, kind });
        }
        Ok(out)
    }

    fn metadata(&mut self, node: NodeId, _cx: &mut SubstrateCtx<'_>) -> Result<Metadata> {
        let inode = self.node(node)?;
        let mut size = inode.size;
        if inode.kind == FileKind::Symlink {
            // The recorded size is that of the path components. A link that
            // can't be decoded keeps it, and `read_link` says why.
            match self.symlink_target(node) {
                Ok(target) => size = target.len() as u64,
                Err(e @ FoldError::Io(_)) => return Err(e),
                Err(_) => {}
            }
        }
        Ok(Metadata {
            kind: inode.kind,
            size,
            mode: inode.mode,
        })
    }

    fn read_link(&mut self, node: NodeId, _cx: &mut SubstrateCtx<'_>) -> Result<Option<Vec<u8>>> {
        if self.node(node)?.kind != FileKind::Symlink {
            return Ok(None);
        }
        self.symlink_target(node).map(Some)
    }

    fn read_at(
        &mut self,
        node: NodeId,
        off: u64,
        buf: &mut [u8],
        _cx: &mut SubstrateCtx<'_>,
    ) -> Result<usize> {
        let inode = self.node(node)?;
        self.with_data(node, |me, data| me.read_data_at(inode, data, off, buf))
    }
}

impl<S: BlockSource> Udf<S> {
    fn read_data_at(
        &mut self,
        inode: Node,
        data: &FileData,
        off: u64,
        buf: &mut [u8],
    ) -> Result<usize> {
        if inode.kind == FileKind::Directory {
            return Err(FoldError::IsDirectory);
        }
        if off >= inode.size {
            return Ok(0);
        }
        let want = core::cmp::min(buf.len() as u64, inode.size - off) as usize;
        match data {
            FileData::Inline(b) => {
                // The recorded size is a claim; the inline bytes can be fewer.
                let tail = usize::try_from(off)
                    .ok()
                    .and_then(|start| b.get(start..))
                    .unwrap_or(&[]);
                let n = core::cmp::min(want, tail.len());
                buf[..n].copy_from_slice(&tail[..n]);
                Ok(n)
            }
            FileData::Extents(ex) => {
                let mut file_pos = 0u64;
                let mut produced = 0usize;
                for e in ex {
                    if produced >= want {
                        break;
                    }
                    let ext_start = file_pos;
                    let ext_end = file_pos + u64::from(e.len);
                    file_pos = ext_end;
                    let cur = off + produced as u64;
                    if cur >= ext_end {
                        continue;
                    }
                    let intra = (cur - ext_start) as usize;
                    let avail = (e.len as usize).saturating_sub(intra);
                    let take = core::cmp::min(avail, want - produced);
                    match e.lbn {
                        Some(lbn) => {
                            let at = self.extent_offset(lbn)? + intra as u64;
                            self.src.read_at(at, &mut buf[produced..produced + take])?;
                        }
                        None => buf[produced..produced + take].fill(0),
                    }
                    produced += take;
                }
                Ok(produced)
            }
        }
    }
}

/// The POSIX mode of a File Entry. Its permissions field (ECMA-167 4/14.9.5)
/// has the other, group and owner classes at bit 0, 5 and 10, each with
/// execute, write and read in bits 0 to 2, the order the mode bits use. The
/// setuid, setgid and sticky bits are in the ICB tag's flags (4/14.6.8).
fn posix_mode(permissions: u32, icb_flags: u16) -> u32 {
    let class = |shift: u32| (permissions >> shift) & 0o7;
    let special = [(1 << 6, 0o4000), (1 << 7, 0o2000), (1 << 8, 0o1000)]
        .iter()
        .filter(|&&(flag, _)| icb_flags & flag != 0)
        .fold(0, |bits, &(_, mode)| bits | mode);
    (class(10) << 6 | class(5) << 3 | class(0) | special) & 0o7777
}

/// Join a symlink's path components (ECMA-167 4/14.16.1) into a `/`-separated
/// target.
fn parse_path_components(mut data: &[u8]) -> Result<Vec<u8>> {
    let mut target = String::new();
    let mut after_name = false;
    while !data.is_empty() {
        let bad = FoldError::Corrupt("udf: malformed symlink");
        let Some((&[kind, len, _, _], rest)) = data.split_first_chunk::<4>() else {
            return Err(bad);
        };
        let Some((ident, rest)) = rest.split_at_checked(usize::from(len)) else {
            return Err(bad);
        };
        data = rest;
        let name;
        let part = match (kind, ident) {
            // 1 with no identifier and 2 are roots: What came before is moot.
            (1 | 2, []) => {
                target.clear();
                after_name = false;
                "/"
            }
            (3, []) => "..",
            (4, []) => ".",
            (5, _) => {
                name = decode_udf_name(ident)
                    .filter(|n| !n.is_empty() && !n.contains(['/', '\0']))
                    .ok_or(bad)?;
                &name
            }
            _ => return Err(bad),
        };
        target
            .try_reserve(part.len() + 1)
            .map_err(|_| FoldError::Io("udf: out of memory"))?;
        if after_name {
            target.push('/');
        }
        target.push_str(part);
        after_name = part != "/";
    }
    if target.is_empty() {
        return Err(FoldError::Corrupt("udf: empty symlink"));
    }
    Ok(target.into_bytes())
}

/// Which partition block each byte of a directory came from: The location a
/// File Identifier starting there records in its tag.
struct BlockMap {
    /// The end offset of each extent and its first block; inline data has the
    /// File Entry's.
    extents: Vec<(u64, Option<u32>)>,
    inline: Option<u32>,
    block_size: u64,
}

impl BlockMap {
    fn new(fe_lbn: u32, data: &FileData, block_size: u32) -> Result<Self> {
        let mut extents = Vec::new();
        let inline = match data {
            FileData::Inline(_) => Some(fe_lbn),
            FileData::Extents(ex) => {
                reserve(&mut extents, ex.len())?;
                let mut end = 0u64;
                for e in ex {
                    end += u64::from(e.len);
                    extents.push((end, e.lbn));
                }
                None
            }
        };
        Ok(BlockMap {
            extents,
            inline,
            block_size: u64::from(block_size),
        })
    }

    fn block_of(&self, offset: usize) -> Option<u32> {
        if self.inline.is_some() {
            return self.inline;
        }
        let offset = offset as u64;
        let i = self.extents.partition_point(|&(end, _)| end <= offset);
        let &(_, lbn) = self.extents.get(i)?;
        let start = match i.checked_sub(1) {
            Some(before) => self.extents.get(before)?.0,
            None => 0,
        };
        lbn?.checked_add(u32::try_from((offset - start) / self.block_size).ok()?)
    }
}

/// Room for `n` more items, reporting failure instead of aborting: The sizes
/// asked for come from the image.
fn reserve<T>(v: &mut Vec<T>, n: usize) -> Result<()> {
    v.try_reserve(n)
        .map_err(|_| FoldError::Io("udf: out of memory"))
}

fn zeroed(len: usize) -> Result<Vec<u8>> {
    let mut v = Vec::new();
    reserve(&mut v, len)?;
    v.resize(len, 0);
    Ok(v)
}

/// Both operands come from the image, so a hostile volume can make the sum wrap.
fn address_in_partition(partition_start: u32, block: u32) -> Result<u32> {
    partition_start
        .checked_add(block)
        .ok_or(FoldError::Corrupt("udf: block address out of range"))
}

/// The partition number of a Logical Volume Descriptor's only map, which has
/// to be a plain physical one (ECMA-167 3/10.7.2). The others translate block
/// numbers, so reading them as physical returns the wrong blocks.
fn physical_partition(lvd: &[u8]) -> Result<u16> {
    let bad = FoldError::Corrupt("udf: partition map out of bounds");
    let count = le_u32(lvd, 268)?;
    let mut at = 440usize;
    let mut physical = None;
    let mut extra = false;
    for _ in 0..count {
        let Some(&[kind, len]) = lvd.get(at..at + 2) else {
            return Err(bad);
        };
        let Some(map) = lvd.get(at..at + usize::from(len)) else {
            return Err(bad);
        };
        match (kind, len) {
            (1, 6) => extra |= physical.replace(le_u16(map, 4)?).is_some(),
            (2, 64) => return Err(FoldError::Unsupported(type2_reason(map))),
            _ => return Err(FoldError::Corrupt("udf: unknown partition map")),
        }
        at += usize::from(len);
    }
    if extra {
        return Err(FoldError::Unsupported("udf: more than one partition"));
    }
    physical.ok_or(FoldError::Corrupt("udf: no partition map"))
}

/// Which of the OSTA UDF Type 2 maps (2.2.8 to 2.2.10) this is.
fn type2_reason(map: &[u8]) -> &'static str {
    let is = |name: &[u8]| map.get(5..).is_some_and(|id| id.starts_with(name));
    if is(b"*UDF Sparable Partition") {
        "udf: sparable partition not supported"
    } else if is(b"*UDF Virtual Partition") {
        "udf: virtual (VAT) partition not supported"
    } else if is(b"*UDF Metadata Partition") {
        "udf: metadata partition not supported"
    } else {
        "udf: unknown Type 2 partition map not supported"
    }
}

/// With one partition map, the only valid partition reference is 0.
fn check_partition_ref(d: &[u8], at: usize) -> Result<()> {
    if le_u16(d, at)? != 0 {
        return Err(FoldError::Corrupt("udf: partition reference out of range"));
    }
    Ok(())
}

/// Check a descriptor tag (ECMA-167 3/7.2): identifier, header checksum, the
/// CRC over the body, and that the descriptor was written for `location`.
fn verify_tag(d: &[u8], id: u16, location: u32) -> Result<()> {
    check_header(d, id, location)?;
    let body = d
        .get(16..16 + usize::from(le_u16(d, 10)?))
        .ok_or(FoldError::Corrupt(
            "udf: descriptor CRC length out of bounds",
        ))?;
    if crc16(body) != le_u16(d, 8)? {
        return Err(FoldError::Corrupt("udf: descriptor CRC mismatch"));
    }
    Ok(())
}

/// The part of [`verify_tag`] that needs only the 16-byte tag.
fn check_header(d: &[u8], id: u16, location: u32) -> Result<()> {
    let tag = d
        .get(..16)
        .ok_or(FoldError::Corrupt("udf: truncated descriptor tag"))?;
    let sum = tag
        .iter()
        .enumerate()
        .filter(|&(i, _)| i != 4)
        .fold(0u8, |a, (_, &b)| a.wrapping_add(b));
    if le_u16(tag, 0)? != id || tag[4] != sum {
        return Err(FoldError::Corrupt("udf: descriptor tag checksum mismatch"));
    }
    if le_u32(tag, 12)? != location {
        return Err(FoldError::Corrupt("udf: descriptor tag location mismatch"));
    }
    Ok(())
}

/// CRC-ITU-T (x^16 + x^12 + x^5 + 1, initial value 0), ECMA-167 3/7.2.6.
fn crc16(data: &[u8]) -> u16 {
    data.iter().fold(0, |mut crc: u16, &b| {
        crc ^= u16::from(b) << 8;
        for _ in 0..8 {
            let carry = crc & 0x8000 != 0;
            crc <<= 1;
            if carry {
                crc ^= 0x1021;
            }
        }
        crc
    })
}

/// Parse File Identifier Descriptors over a directory's data, returning
/// (name, child File Entry block) for each non-parent, non-deleted entry.
/// `block_of` says which partition block a byte of that data came from.
fn parse_fids(
    data: &[u8],
    max_entries: usize,
    block_of: impl Fn(usize) -> Option<u32>,
) -> Result<Vec<(String, u32)>> {
    let mut out = Vec::new();
    let mut p = 0;
    while p + 38 <= data.len() {
        if le_u16(data, p)? != TAG_FID {
            return Err(FoldError::Corrupt("udf: expected a File Identifier"));
        }
        let fc = data[p + 18]; // FileCharacteristics: bit2 deleted, bit3 parent
        let l_fi = data[p + 19] as usize;
        let icb_lbn = le_u32(data, p + 24)?; // ICB long_ad logical block
        let icb_partition = p + 28;
        let l_iu = le_u16(data, p + 36)? as usize;
        let fi_off = p + 38 + l_iu;
        let fi = data
            .get(fi_off..fi_off + l_fi)
            .ok_or(FoldError::Corrupt("udf: FID name out of bounds"))?;
        let location = block_of(p).ok_or(FoldError::Corrupt(
            "udf: File Identifier outside its directory",
        ))?;
        let total = (38 + l_iu + l_fi + 3) & !3; // pad to a 4-byte boundary
                                                 // The CRC may also cover the padding after the name.
        let described = total.max(16 + usize::from(le_u16(data, p + 10)?));
        let described = data.get(p..data.len().min(p + described)).unwrap_or(&[]);
        verify_tag(described, TAG_FID, location)?;
        if fc & 0x08 == 0 && fc & 0x04 == 0 {
            check_partition_ref(data, icb_partition)?;
            if let Some(name) = decode_udf_name(fi).filter(|n| is_file_name(n)) {
                if out.len() >= max_entries {
                    return Err(FoldError::Unsupported(
                        "udf: directory has too many entries",
                    ));
                }
                reserve(&mut out, 1)?;
                out.push((name, icb_lbn));
            }
        }
        p += total;
    }
    Ok(out)
}

/// A name a directory entry can carry: not a path, and not a traversal.
fn is_file_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains(['/', '\0'])
}

/// Decode a UDF compressed-unicode `d-string`: a leading compression id selects
/// 8-bit (Latin-1) or 16-bit (UTF-16BE) characters. `None` if it's neither or
/// the UTF-16 is broken.
fn decode_udf_name(fi: &[u8]) -> Option<String> {
    match fi.split_first() {
        None => Some(String::new()),
        Some((8, rest)) => Some(rest.iter().map(|&b| b as char).collect()),
        Some((16, rest)) => {
            let units = rest
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&c| u16::from_be_bytes(c));
            char::decode_utf16(units)
                .collect::<core::result::Result<_, _>>()
                .ok()
        }
        Some(_) => None,
    }
}

fn le_u16(b: &[u8], o: usize) -> Result<u16> {
    b.get(o..o + 2)
        .and_then(|s| s.try_into().ok())
        .map(u16::from_le_bytes)
        .ok_or(FoldError::Corrupt("udf: truncated u16"))
}

fn le_u32(b: &[u8], o: usize) -> Result<u32> {
    b.get(o..o + 4)
        .and_then(|s| s.try_into().ok())
        .map(u32::from_le_bytes)
        .ok_or(FoldError::Corrupt("udf: truncated u32"))
}

fn le_u64(b: &[u8], o: usize) -> Result<u64> {
    b.get(o..o + 8)
        .and_then(|s| s.try_into().ok())
        .map(u64::from_le_bytes)
        .ok_or(FoldError::Corrupt("udf: truncated u64"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    /// A File Identifier for an empty-named deleted entry, or a live one.
    fn fid(name: u8) -> Vec<u8> {
        let mut d = vec![0u8; 40];
        d[0] = 1; // TAG_FID, little-endian
        d[1] = 1;
        d[10] = 24;
        d[19] = 2;
        d[38] = 8;
        d[39] = name;
        let crc = crc16(&d[16..]).to_le_bytes();
        d[8..10].copy_from_slice(&crc);
        d[4] = d[..16].iter().fold(0, |a, &b| a.wrapping_add(b));
        d
    }

    #[test]
    fn a_listing_stops_at_the_entry_cap() {
        let data: Vec<u8> = [fid(b'a'), fid(b'b'), fid(b'c')].concat();
        assert_eq!(parse_fids(&data, 3, |_| Some(0)).unwrap().len(), 3);
        assert!(matches!(
            parse_fids(&data, 2, |_| Some(0)),
            Err(FoldError::Unsupported(_))
        ));
    }
}
