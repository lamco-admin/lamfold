//! A `FoldFrontend` tree over a cpio archive, or an initramfs made of several.
//!
//! An initramfs is often several cpio archives back to back (an uncompressed
//! early archive with CPU microcode, then the main one, usually compressed),
//! each ending in a `TRAILER!!!` record and padded with zeros, and the kernel
//! unpacks them all. The newc and CRC formats the kernel accepts are parsed
//! here, archive after archive; a compressed member is decoded with
//! [`lamfold::decode_stream`] and its archives parsed the same way. The older
//! odc and binary formats go through the reused `cpio_reader` parser as a
//! single archive.
//!
//! The whole input is read into memory, each decompressed member is kept as
//! its own buffer, the flat path list is folded into a directory tree
//! (creating intermediate directories that a record implies), and each file or
//! symlink is stored as a span of one buffer, so reads are zero-copy slices.

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::marker::PhantomData;

use lamfold::{
    checked_full_read_len, decode_stream, BlockSource, DirEntry, FileKind, FoldError, FoldFrontend,
    Metadata, NodeId, Result, StreamCodec, SubstrateCtx, MAX_BOOT_FILE_BYTES, MAX_SYMLINKS,
};

const S_IFMT: u32 = 0o170_000;
const S_IFDIR: u32 = 0o040_000;
const S_IFREG: u32 = 0o100_000;
const S_IFLNK: u32 = 0o120_000;

/// newc (`070701`) and CRC (`070702`) headers: the magic, then 13 fields of 8
/// hex digits.
const NEWC_HEADER: usize = 110;
const NEWC_MAGIC: &[u8] = b"070701";
const CRC_MAGIC: &[u8] = b"070702";
const TRAILER: &[u8] = b"TRAILER!!!";
/// The odc (`070707`) header is 76 bytes, and the old binary one 26; a record's
/// name follows it.
const ODC_HEADER: usize = 76;
const BINARY_HEADER: usize = 26;
/// The kernel's limit on a name (`PATH_MAX`).
const MAX_NAME: usize = 4096;
/// What one `open` may build. Every path component a record implies is a node
/// with its own map (about 450 bytes for a directory), so a few kilobytes of
/// compressed names could ask for gigabytes. The limits are far above any real
/// initramfs (Debian's has about 6,000 entries) and keep the tree to roughly
/// 120 MB.
const MAX_ENTRIES: usize = 1 << 18;
/// Records read in all, counting those that replace an earlier one.
const MAX_RECORDS: usize = 1 << 19;
/// The bytes of every node's name together.
const MAX_NAME_BYTES: usize = 32 << 20;
/// Path components looked up in all, counting those of a link's target. A name
/// can lead through 40 links of 4,000 bytes each, and archives of such names
/// compress very well, so without a limit a few hundred kilobytes cost seconds.
/// Real archives use a few per record.
const MAX_PATH_STEPS: usize = 1 << 22;

/// What an `open` has left of [`MAX_ENTRIES`], [`MAX_RECORDS`] and
/// [`MAX_NAME_BYTES`].
struct TreeLimits {
    entries: usize,
    records: usize,
    name_bytes: usize,
    path_steps: usize,
}

impl TreeLimits {
    const fn new() -> Self {
        TreeLimits {
            entries: MAX_ENTRIES,
            records: MAX_RECORDS,
            name_bytes: MAX_NAME_BYTES,
            path_steps: MAX_PATH_STEPS,
        }
    }

    fn take_path_step(&mut self) -> Result<()> {
        self.path_steps = self
            .path_steps
            .checked_sub(1)
            .ok_or(FoldError::Unsupported("cpio_path_work_exceeded"))?;
        Ok(())
    }

    fn take_record(&mut self) -> Result<()> {
        self.records = self
            .records
            .checked_sub(1)
            .ok_or(FoldError::Unsupported("cpio_too_many_entries"))?;
        Ok(())
    }

    fn take_node(&mut self, name_len: usize) -> Result<()> {
        self.entries = self
            .entries
            .checked_sub(1)
            .ok_or(FoldError::Unsupported("cpio_too_many_entries"))?;
        self.name_bytes = self
            .name_bytes
            .checked_sub(name_len)
            .ok_or(FoldError::Unsupported("cpio_names_too_large"))?;
        Ok(())
    }
}

fn out_of_memory() -> FoldError {
    FoldError::Io("cpio: out of memory")
}

fn push_fallible<T>(v: &mut Vec<T>, item: T) -> Result<()> {
    v.try_reserve(1).map_err(|_| out_of_memory())?;
    v.push(item);
    Ok(())
}

/// One newc or CRC record.
struct Record {
    name: (usize, usize),
    mode: u32,
    /// `(devmajor, devminor, ino)`: a hard link's identity within one archive.
    inode: (u32, u32, u32),
    nlink: u32,
    data: (usize, usize),
}

const fn align4(n: usize) -> usize {
    (n + 3) & !3
}

/// Parse the 8 hex digits of header field `i` of the header at `at`.
fn hex_field(archive: &[u8], at: usize, i: usize) -> Result<u32> {
    let start = at + 6 + i * 8;
    let digits = archive
        .get(start..start + 8)
        .ok_or(FoldError::Corrupt("cpio_short_header"))?;
    digits.iter().try_fold(0u32, |acc, &d| {
        let v = char::from(d)
            .to_digit(16)
            .ok_or(FoldError::Corrupt("cpio_bad_header"))?;
        Ok((acc << 4) | v)
    })
}

/// Parse the record at `at` (its magic already checked). Returns the record
/// and the offset of the next one.
fn parse_record(archive: &[u8], at: usize, crc: bool) -> Result<(Record, usize)> {
    let field = |i| hex_field(archive, at, i);
    let (ino, mode, nlink, filesize) = (field(0)?, field(1)?, field(4)?, field(6)?);
    let (devmajor, devminor, namesize, check) = (field(7)?, field(8)?, field(11)?, field(12)?);
    let namesize = namesize as usize;
    if namesize == 0 || namesize > MAX_NAME {
        return Err(FoldError::Corrupt("cpio_bad_namesize"));
    }
    let name_start = at + NEWC_HEADER;
    // The name ends in a NUL counted by namesize.
    let name_end = name_start + namesize - 1;
    if archive.get(name_end) != Some(&0) {
        return Err(FoldError::Corrupt("cpio_bad_name"));
    }
    let data_start = align4(name_start + namesize);
    let data_end = data_start
        .checked_add(filesize as usize)
        .filter(|&e| e <= archive.len())
        .ok_or(FoldError::Corrupt("cpio_short_data"))?;
    // The CRC format's check is the byte sum of a regular file's data; GNU
    // cpio leaves it 0 for symlinks, and the kernel checks regular files only.
    if crc && mode & S_IFMT == S_IFREG {
        let sum = archive[data_start..data_end]
            .iter()
            .fold(0u32, |a, &b| a.wrapping_add(u32::from(b)));
        if sum != check {
            return Err(FoldError::Corrupt("cpio_bad_crc"));
        }
    }
    // The kernel reads a name as a C string, so a NUL inside namesize ends it.
    let name_len = archive[name_start..name_end]
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(name_end - name_start);
    let record = Record {
        name: (name_start, name_len),
        mode,
        inode: (devmajor, devminor, ino),
        nlink,
        data: (data_start, filesize as usize),
    };
    Ok((record, align4(data_end)))
}

/// Where a file's or symlink's bytes are: `len` bytes at `off` in buffer
/// `buf` (0 is the input, then one buffer per decompressed member).
#[derive(Clone, Copy, Default)]
struct Span {
    buf: usize,
    off: usize,
    len: usize,
}

struct Node {
    kind: FileKind,
    /// Empty for directories.
    data: Span,
    mode: u32,
    children: BTreeMap<String, NodeId>,
}

impl Node {
    fn dir(mode: u32) -> Self {
        Node {
            kind: FileKind::Directory,
            data: Span::default(),
            mode,
            children: BTreeMap::new(),
        }
    }
}

fn file_kind(mode: u32) -> FileKind {
    match mode & S_IFMT {
        S_IFDIR => FileKind::Directory,
        S_IFREG => FileKind::Regular,
        S_IFLNK => FileKind::Symlink,
        _ => FileKind::Other,
    }
}

/// The components of a name or a link target.
fn components(path: &str) -> impl DoubleEndedIterator<Item = &str> {
    path.split('/').filter(|c| !c.is_empty() && *c != ".")
}

/// Fold one archive record into the tree at its path.
///
/// The name resolves as it does when the kernel unpacks it, against the tree as
/// built so far: A link before the last component is followed, so `..` after
/// it is the parent of its target. Where the kernel couldn't resolve the name,
/// the record adds nothing.
fn insert(
    buffers: &[Vec<u8>],
    nodes: &mut Vec<Node>,
    limits: &mut TreeLimits,
    path: &str,
    kind: FileKind,
    mode: u32,
    data: Span,
) -> Result<()> {
    // Each component, and whether it's from the record's own name. Only those
    // may imply a directory; a link target's components have to exist.
    let mut pending: Vec<(&str, bool)> = components(path).rev().map(|c| (c, true)).collect();
    let mut cur = 0usize;
    let mut parents: Vec<usize> = Vec::new();
    let mut links = 0u32;
    while let Some((comp, named)) = pending.pop() {
        limits.take_path_step()?;
        // A link is followed only with more of the name to come, so this is the
        // name's last component.
        let last = pending.is_empty();
        if nodes[cur].kind != FileKind::Directory {
            return Ok(());
        }
        // `..` is the parent, never a child's name. A name ending in it names a
        // directory that already exists, so the record adds nothing.
        if comp == ".." {
            if last {
                return Ok(());
            }
            cur = parents.pop().unwrap_or(0);
            continue;
        }
        let Some(&existing) = nodes[cur].children.get(comp) else {
            if !named {
                return Ok(());
            }
            limits.take_node(comp.len())?;
            let id = nodes.len();
            push_fallible(
                nodes,
                if last {
                    Node {
                        kind,
                        data,
                        mode,
                        children: BTreeMap::new(),
                    }
                } else {
                    Node::dir(0o755)
                },
            )?;
            nodes[cur].children.insert(comp.to_string(), id as NodeId);
            parents.push(cur);
            cur = id;
            continue;
        };
        let child = existing as usize;
        if !last && nodes[child].kind == FileKind::Symlink {
            links += 1;
            let link = nodes[child].data;
            // The kernel makes no link to a target of `PATH_MAX` or more,
            // which also bounds the work here. An empty target it makes and
            // follows, staying in the link's directory.
            if links > MAX_SYMLINKS || link.len >= MAX_NAME {
                return Ok(());
            }
            let Ok(target) =
                core::str::from_utf8(&buffers[link.buf][link.off..link.off + link.len])
            else {
                return Ok(());
            };
            if target.starts_with('/') {
                cur = 0;
                parents.clear();
            }
            pending.extend(components(target).rev().map(|c| (c, false)));
            continue;
        }
        parents.push(cur);
        cur = child;
        if !last {
            continue;
        }
        // An explicit record can fill in a node first implied by a child. A
        // directory record on a directory sets its mode and keeps its entries,
        // and replaces anything else. A file or link replaces what's there,
        // except a directory with entries: The kernel's `rmdir` fails on it, so
        // it stays.
        match (kind, nodes[cur].kind) {
            (FileKind::Directory, FileKind::Directory) => nodes[cur].mode = mode,
            (_, FileKind::Directory) if !nodes[cur].children.is_empty() => {}
            _ => {
                nodes[cur].kind = kind;
                nodes[cur].data = data;
                nodes[cur].mode = mode;
            }
        }
    }
    Ok(())
}

/// Fold every archive in `buffers[idx]` into the tree, as the kernel unpacks
/// an initramfs: Zero bytes between archives are skipped, an archive starts at
/// a 4-byte-aligned offset, a later archive's file replaces an earlier one at
/// the same path, a compressed member is decoded and its archives folded in,
/// and anything else between archives is refused rather than ignored.
/// `budget` is what's left of the decompressed total ([`MAX_BOOT_FILE_BYTES`]).
fn insert_chain(
    buffers: &mut Vec<Vec<u8>>,
    nodes: &mut Vec<Node>,
    limits: &mut TreeLimits,
    idx: usize,
    budget: &mut usize,
) -> Result<()> {
    let mut pos = 0;
    loop {
        let archive = &buffers[idx];
        match archive
            .get(pos..)
            .and_then(|r| r.iter().position(|&b| b != 0))
        {
            Some(n) => pos += n,
            None => return Ok(()),
        }
        let rest = &archive[pos..];
        if let Some(codec) = StreamCodec::sniff(rest) {
            // The kernel doesn't decompress again inside a decompressed
            // member, so neither does this.
            if idx != 0 {
                return Err(FoldError::Corrupt("cpio_compressed_inside_compressed"));
            }
            let (out, used) = decode_stream(codec, rest, *budget)?;
            *budget -= out.len();
            pos += used;
            push_fallible(buffers, out)?;
            let member = buffers.len() - 1;
            insert_chain(buffers, nodes, limits, member, budget)?;
            continue;
        }
        let newc = rest.starts_with(CRC_MAGIC) || rest.starts_with(NEWC_MAGIC);
        if !newc || pos % 4 != 0 {
            return Err(FoldError::Corrupt("cpio_junk_between_archives"));
        }
        pos = insert_newc_archive(buffers, idx, nodes, limits, pos)?;
    }
}

/// Fold the newc/CRC archive at `start` of buffer `idx` into the
/// tree; returns the offset after its trailer.
fn insert_newc_archive(
    buffers: &[Vec<u8>],
    idx: usize,
    nodes: &mut Vec<Node>,
    limits: &mut TreeLimits,
    start: usize,
) -> Result<usize> {
    let archive = &buffers[idx];
    let mut records = Vec::new();
    let mut pos = start;
    loop {
        let magic = archive
            .get(pos..pos + 6)
            .ok_or(FoldError::Corrupt("cpio_no_trailer"))?;
        let crc = magic == CRC_MAGIC;
        if !crc && magic != NEWC_MAGIC {
            return Err(FoldError::Corrupt("cpio_bad_magic"));
        }
        let (record, next) = parse_record(archive, pos, crc)?;
        pos = next;
        let (name_off, name_len) = record.name;
        if &archive[name_off..name_off + name_len] == TRAILER {
            break;
        }
        limits.take_record()?;
        push_fallible(&mut records, record)?;
    }

    // newc stores a hard-linked file's data once, with the last of its links,
    // and the others have none; every link gets that data.
    let mut linked: BTreeMap<(u32, u32, u32), (usize, usize)> = BTreeMap::new();
    for r in &records {
        if r.mode & S_IFMT == S_IFREG && r.nlink > 1 && r.data.1 > 0 {
            linked.insert(r.inode, r.data);
        }
    }
    for r in &records {
        let name = core::str::from_utf8(&archive[r.name.0..r.name.0 + r.name.1])
            .map_err(|_| FoldError::Unsupported("cpio_name_not_utf8"))?;
        let kind = file_kind(r.mode);
        let (off, len) = if kind == FileKind::Regular && r.nlink > 1 {
            linked.get(&r.inode).copied().unwrap_or(r.data)
        } else {
            r.data
        };
        insert(
            buffers,
            nodes,
            limits,
            name,
            kind,
            r.mode & 0o7777,
            Span { buf: idx, off, len },
        )?;
    }
    Ok(pos)
}

/// Where `file`, a slice `cpio_reader` took from `archive`, starts in it.
///
/// The reader hands back an empty slice that points nowhere in `archive` when
/// a record's name or padding runs past the end of the input, so a slice that
/// doesn't lie inside it means the record was cut short.
fn offset_in(archive: &[u8], file: &[u8]) -> Result<usize> {
    let off = (file.as_ptr() as usize).checked_sub(archive.as_ptr() as usize);
    off.filter(|&o| {
        o.checked_add(file.len())
            .is_some_and(|end| end <= archive.len())
    })
    .ok_or(FoldError::Corrupt("cpio_truncated"))
}

/// Whether a record of the odc or old binary format that starts `rest` is the
/// trailer. `odc` says which of the two formats the archive is.
fn is_single_trailer(rest: &[u8], odc: bool) -> bool {
    let (magic, header) = if odc {
        (rest.starts_with(b"070707"), ODC_HEADER)
    } else {
        (
            rest.starts_with(&[0o161, 0o307]) || rest.starts_with(&[0o307, 0o161]),
            BINARY_HEADER,
        )
    };
    magic && rest.get(header..header + TRAILER.len()) == Some(TRAILER)
}

/// Fold a single odc or binary archive into the tree (formats the kernel
/// doesn't take for an initramfs, so never chained). The reader stops at the
/// trailer, at the end of the input, and at a record it can't parse, so what's
/// after the last record read decides whether that was the whole archive.
fn insert_single(
    buffers: &[Vec<u8>],
    nodes: &mut Vec<Node>,
    limits: &mut TreeLimits,
) -> Result<()> {
    let archive = &buffers[0];
    let odc = archive.starts_with(b"070707");
    let mut next = 0;
    for entry in cpio_reader::iter_files(archive) {
        let file = entry.file();
        let off = offset_in(archive, file)?;
        // The old binary format pads a record's data to an even length.
        next = off + file.len() + if odc { 0 } else { file.len() % 2 };
        limits.take_record()?;
        insert(
            buffers,
            nodes,
            limits,
            entry.name(),
            file_kind(entry.mode().bits()),
            entry.mode().bits() & 0o7777,
            Span {
                buf: 0,
                off,
                len: file.len(),
            },
        )?;
    }
    match archive.get(next.min(archive.len())..) {
        Some([]) => {}
        Some(rest) if is_single_trailer(rest, odc) => {}
        _ if next == 0 => return Err(FoldError::Corrupt("cpio_not_an_archive")),
        _ => return Err(FoldError::Corrupt("cpio_truncated")),
    }
    Ok(())
}

/// A mounted cpio archive presented as a read-only tree.
///
/// The archive is read into memory at `open`, so the source `S` is not retained;
/// `PhantomData<S>` keeps the type monomorphic per source (the frontend pattern
/// the dispatcher expects) without storing one.
pub struct Cpio<S> {
    /// The input, then each decompressed member.
    buffers: Vec<Vec<u8>>,
    nodes: Vec<Node>,
    _src: PhantomData<S>,
}

impl<S> Cpio<S> {
    fn node(&self, id: NodeId) -> Result<&Node> {
        self.nodes.get(id as usize).ok_or(FoldError::NotFound)
    }

    fn bytes(&self, span: Span) -> &[u8] {
        &self.buffers[span.buf][span.off..span.off + span.len]
    }
}

impl<S: BlockSource> FoldFrontend<S> for Cpio<S> {
    const TAG: &'static str = "cpio";

    fn probe(src: &mut S) -> Result<bool> {
        if src.len() < 6 {
            return Ok(false);
        }
        let mut m = [0u8; 6];
        src.read_at(0, &mut m)?;
        // newc (070701), CRC (070702), portable ASCII (070707), or old binary.
        let ascii = matches!(&m, b"070701" | b"070702" | b"070707");
        let binary = m[0] == 0o161 && m[1] == 0o307 || m[0] == 0o307 && m[1] == 0o161;
        Ok(ascii || binary)
    }

    fn open(src: S, _cx: &mut SubstrateCtx<'_>) -> Result<Self> {
        let mut src = src;
        let len = checked_full_read_len(src.len())?;
        let mut archive = Vec::new();
        archive
            .try_reserve_exact(len)
            .map_err(|_| out_of_memory())?;
        archive.resize(len, 0);
        src.read_at(0, &mut archive)?;

        let mut nodes = vec![Node::dir(0o755)]; // node 0 = root
                                                // The kernel skips zero bytes before an archive, and takes a compressed
                                                // one first, as a plain initramfs is. The single formats start at the
                                                // first byte.
        let lead = archive.iter().position(|&b| b != 0);
        let rest = lead.map_or(&[][..], |n| &archive[n..]);
        let chained = rest.starts_with(NEWC_MAGIC)
            || rest.starts_with(CRC_MAGIC)
            || StreamCodec::sniff(rest).is_some();
        let single = lead == Some(0) && !chained;
        if !chained && !single {
            return Err(FoldError::Corrupt("cpio_not_an_archive"));
        }
        let mut buffers = vec![archive];
        let mut limits = TreeLimits::new();
        if chained {
            // The decompressed members together get the same bound as one
            // whole-file read.
            let mut budget = checked_full_read_len(MAX_BOOT_FILE_BYTES)?;
            insert_chain(&mut buffers, &mut nodes, &mut limits, 0, &mut budget)?;
        } else {
            insert_single(&buffers, &mut nodes, &mut limits)?;
        }
        Ok(Cpio {
            buffers,
            nodes,
            _src: PhantomData,
        })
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
        let node = self.node(dir)?;
        if node.kind != FileKind::Directory {
            return Err(FoldError::NotDirectory);
        }
        Ok(node.children.get(name).copied())
    }

    fn read_dir(&mut self, dir: NodeId, _cx: &mut SubstrateCtx<'_>) -> Result<Vec<DirEntry>> {
        let node = self.node(dir)?;
        if node.kind != FileKind::Directory {
            return Err(FoldError::NotDirectory);
        }
        let mut out = Vec::new();
        out.try_reserve_exact(node.children.len())
            .map_err(|_| out_of_memory())?;
        for (name, &child) in &node.children {
            out.push(DirEntry {
                name: name.clone(),
                node: child,
                kind: self.nodes[child as usize].kind,
            });
        }
        Ok(out)
    }

    fn metadata(&mut self, node: NodeId, _cx: &mut SubstrateCtx<'_>) -> Result<Metadata> {
        let n = self.node(node)?;
        Ok(Metadata {
            kind: n.kind,
            size: if n.kind == FileKind::Directory {
                0
            } else {
                n.data.len as u64
            },
            mode: n.mode & 0o7777,
        })
    }

    fn read_at(
        &mut self,
        node: NodeId,
        off: u64,
        buf: &mut [u8],
        _cx: &mut SubstrateCtx<'_>,
    ) -> Result<usize> {
        let n = self.node(node)?;
        if n.kind == FileKind::Directory {
            return Err(FoldError::IsDirectory);
        }
        let data = self.bytes(n.data);
        if off >= data.len() as u64 {
            return Ok(0);
        }
        let start = off as usize;
        let count = core::cmp::min(buf.len(), data.len() - start);
        buf[..count].copy_from_slice(&data[start..start + count]);
        Ok(count)
    }

    fn read_link(&mut self, node: NodeId, _cx: &mut SubstrateCtx<'_>) -> Result<Option<Vec<u8>>> {
        let n = self.node(node)?;
        if n.kind != FileKind::Symlink {
            return Ok(None);
        }
        let target = self.bytes(n.data);
        let mut out = Vec::new();
        out.try_reserve_exact(target.len())
            .map_err(|_| out_of_memory())?;
        out.extend_from_slice(target);
        Ok(Some(out))
    }
}
