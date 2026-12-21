//! The compression map of one compressed inode: which pcluster holds a given
//! logical offset, where it sits on disk, and how many bytes it decodes to.
//!
//! A compressed file is cut into logical clusters (lclusters) of
//! `block size << (h_clusterbits & 15)` bytes. Each lcluster has an index entry
//! of one of four types: PLAIN and HEAD1/HEAD2 open a physical cluster
//! (pcluster) at `clusterofs` bytes into the lcluster, and NONHEAD continues the
//! pcluster of an earlier HEAD. The pcluster of a HEAD runs, in logical space,
//! up to the next HEAD's start. A read at one offset therefore needs only the
//! index entries around it, never the whole index.
//!
//! The index comes in two encodings, both read here one entry (or one pack of
//! entries) at a time: the full index, one 8-byte record per lcluster, and the
//! compact index, entries packed into 8-byte (two entries) or 32-byte (sixteen
//! entries) groups that share one base block address. The sixteen-entry form
//! has 14 bits an entry and so holds logical clusters of up to 12 bits; larger
//! blocks (13 and 14 bits) use the two-entry form for the whole file.
//!
//! A full-index inode of a 48-bit volume may instead carry an encoded-extents
//! index (`Z_EROFS_ADVISE_EXTENTS`): an array of records, each giving one
//! extent's encoded bytes by address and length, with the algorithm in the top
//! bits of the length. There are no lclusters to walk; the lookup is a binary
//! search of the records, or with the two small record sizes a direct index.
//! A zero length is a hole.
//!
//! Format limits, from `erofs_fs.h` in erofs-utils v1.9.4 (SPDX MIT):
//! `Z_EROFS_PCLUSTER_MAX_SIZE` is 1 MiB of encoded data and
//! `Z_EROFS_PCLUSTER_MAX_DSIZE` is 12 MiB of decoded data. Every buffer sized
//! from an index is held to those two numbers before it is allocated.
//!
//! A file's last extent may not be in the blocks the index names: With
//! ztailpacking its pcluster follows the index inline, and with fragments its
//! bytes are a range of the packed inode. The map reports both as an
//! [`Extent`] with an `origin` that says so.
//!
//! The lookup follows the algorithm of erofs-utils v1.9.4 `lib/zmap.c`
//! (SPDX `GPL-2.0+ OR MIT`, read under its MIT option, commit f36cadb); see the
//! crate's NOTICE.

use lamfold::{BlockSource, FoldError, Result};

/// `Z_EROFS_PCLUSTER_MAX_SIZE`: the most encoded bytes one pcluster may hold.
pub(crate) const PCLUSTER_MAX_ENCODED: u64 = 1 << 20;
/// `Z_EROFS_PCLUSTER_MAX_DSIZE`: the most bytes one pcluster may decode to.
pub(crate) const PCLUSTER_MAX_DECODED: u64 = 12 << 20;

pub(crate) const LAYOUT_FULL: u8 = 1;
pub(crate) const LAYOUT_COMPACT: u8 = 3;

pub(crate) const LC_PLAIN: u16 = 0;
pub(crate) const LC_HEAD1: u16 = 1;
const LC_NONHEAD: u16 = 2;
pub(crate) const LC_HEAD2: u16 = 3;

const ADVISE_COMPACTED_2B: u16 = 0x0001;
const ADVISE_BIG_PCLUSTER_1: u16 = 0x0002;
const ADVISE_BIG_PCLUSTER_2: u16 = 0x0004;
/// The file's last pcluster is stored inline in the metadata after the index
/// (`Z_EROFS_ADVISE_INLINE_PCLUSTER`, mkfs `-E ztailpacking`).
const ADVISE_INLINE_PCLUSTER: u16 = 0x0008;
/// Plain pclusters are stored rotated within their block (mkfs `-E fragments`).
const ADVISE_INTERLACED_PCLUSTER: u16 = 0x0010;
/// The file's last extent lives in the packed inode
/// (`Z_EROFS_ADVISE_FRAGMENT_PCLUSTER`, mkfs `-E fragments`).
const ADVISE_FRAGMENT_PCLUSTER: u16 = 0x0020;
/// Bit 7 of the header's last byte (`Z_EROFS_FRAGMENT_INODE_BIT`): the whole
/// file is in the packed inode, and the header's other 63 bits are its offset.
const FRAGMENT_INODE_BIT: u8 = 0x80;
/// `Z_EROFS_LI_D0_CBLKCNT`: on the first NONHEAD of a big pcluster, the low
/// bits hold the pcluster's block count instead of a distance.
const LI_D0_CBLKCNT: u16 = 1 << 11;
/// Full-index HEAD bit 15, `Z_EROFS_LI_PARTIAL_REF`: The pcluster decodes to
/// more bytes than this file's extent takes (deduplicated data shared with
/// another file).
const LI_PARTIAL_REF: u16 = 1 << 15;
/// Full-index HEAD bit 14, `Z_EROFS_LI_HOLE` (Linux 7.2): The pcluster "can also
/// be regarded as a HOLE". No released erofs-utils writes it, and the header says
/// no more, so a hole pcluster reads as zeros and nothing is read for it; that
/// is the header's reading and not tool-verified.
const LI_HOLE: u16 = 1 << 14;

/// Index entries a backward walk from a NONHEAD to its HEAD may visit. A valid
/// index reaches the HEAD in one or two steps (`delta[0]` is the distance to it).
const LOOKBACK_STEPS: u32 = 16;

/// What the index says about one lcluster.
struct Lcluster {
    ty: u16,
    clusterofs: u64,
    delta: [u32; 2],
    pblk: u64,
    cblks: u32,
    partial_ref: bool,
    /// A full-index HEAD with the hole bit.
    hole: bool,
    /// Byte position just past the index record, or pack of records, that holds
    /// this entry: where ztailpacking's inline data starts.
    next_pack: u64,
}

/// Where a pcluster's bytes are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Origin {
    /// Whole blocks at `pa` in the image.
    Blocks,
    /// `plen` bytes at `pa`, inside the inode's own metadata (ztailpacking).
    Inline,
    /// Plain file bytes at offset `pa` of the packed inode: nothing to decode.
    Fragment,
    /// No data: the range reads as zeros and nothing is stored for it.
    Hole,
}

/// What the header says about the file's last extent.
#[derive(Clone, Copy, Debug)]
enum Tail {
    None,
    /// The last pcluster is `size` encoded bytes at `pa`.
    Inline {
        pa: u64,
        size: u64,
    },
    /// The last extent is `off` bytes into the packed inode.
    Fragment {
        off: u64,
    },
}

/// One pcluster as the map yields it: its logical range, its place on disk, and
/// how to decode it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Extent {
    /// Logical offset where the decoded bytes start.
    pub la: u64,
    /// Decoded length: the logical distance to the next pcluster, at most
    /// [`PCLUSTER_MAX_DECODED`].
    pub llen: u64,
    /// Byte offset of the encoded data.
    pub pa: u64,
    /// Encoded length (whole blocks), at most [`PCLUSTER_MAX_ENCODED`].
    pub plen: u64,
    pub ty: u16,
    /// The head algorithm nibble (meaningless for PLAIN).
    pub algo: u8,
    /// The pcluster decodes to more than `llen` bytes; the file uses the start.
    pub partial_ref: bool,
    pub origin: Origin,
    /// A plain pcluster stored rotated within its block.
    pub interlaced: bool,
}

/// The encoded-extents index of a full-index inode (`Z_EROFS_ADVISE_EXTENTS`):
/// an array of records, each saying where one extent's encoded bytes are.
#[derive(Clone, Copy, Debug)]
struct ExtIndex {
    /// Bytes per record: 4, 8, 16 or 32.
    recsz: u64,
    /// Records. For the two small sizes, one per lcluster of the file.
    count: u64,
    /// The first record.
    base: u64,
    /// With 4-byte records: the physical address of the first extent; each
    /// next one follows the one before.
    first_pa: u64,
}

/// One extent record as the index gives it, with where its logical range ends.
struct Record {
    lstart: u64,
    lend: u64,
    plen_raw: u32,
    pa: u64,
    last: bool,
    recsz: u64,
}

/// Where the last lookup of a 4-byte-record extent index stopped, so that
/// reading a file in order costs one record a step rather than a walk from the
/// start (each record's address is the sum of the lengths before it).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Cursor {
    lcn: u64,
    pa: u64,
}

/// `Z_EROFS_EXTENT_PLEN_MASK`: the encoded length is the low 21 bits.
const EXTENT_PLEN_MASK: u32 = (1 << 21) - 1;
/// `Z_EROFS_EXTENT_PLEN_PARTIAL`.
const EXTENT_PLEN_PARTIAL: u32 = 1 << 27;
/// `Z_EROFS_EXTENT_PLEN_FMT_BIT`: the top four bits are the algorithm plus one,
/// or 0 for data stored as it is.
const EXTENT_PLEN_FMT_BIT: u32 = 28;
/// The advise bits that give the record size of an encoded-extents index.
const ADVISE_EXTENTS: u16 = 0x0001;
const ADVISE_EXTRECSZ_BIT: u32 = 1;
/// A physical address is at most 48 bits of blocks.
const PHYS_BLOCKS_BITS: u32 = 48;

/// The per-inode facts the index walk needs, parsed once from the map header.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ZGeometry {
    layout: u8,
    size: u64,
    blkbits: u32,
    lcbits: u32,
    advise: u16,
    algos: [u8; 2],
    /// Full index: the first record. Compact index: the first pack.
    index_base: u64,
    tail: Tail,
    /// The HEAD lcluster of the extent that holds the file's last byte.
    tail_head: u64,
    /// The whole file is in the packed inode, and there is no index.
    whole_fragment: bool,
    /// Set for an encoded-extents index, which has no lclusters to walk.
    ext: Option<ExtIndex>,
}

impl ZGeometry {
    /// Parse the 8-byte map header at `header_off`, refuse the variants whose
    /// data isn't where the index points, and find where the file's last extent
    /// lives when it isn't in the blocks the index names.
    pub(crate) fn read<S: BlockSource>(
        src: &mut S,
        layout: u8,
        size: u64,
        blkbits: u8,
        header_off: u64,
    ) -> Result<Self> {
        let mut hdr = [0u8; 8];
        src.read_at(header_off, &mut hdr)?;
        let blkbits = u32::from(blkbits);
        if hdr[7] & FRAGMENT_INODE_BIT != 0 {
            return Ok(Self {
                layout,
                size,
                blkbits,
                lcbits: blkbits,
                advise: 0,
                algos: [0, 0],
                index_base: 0,
                tail: Tail::Fragment {
                    off: u64::from_le_bytes(hdr) ^ (1 << 63),
                },
                tail_head: 0,
                whole_fragment: true,
                ext: None,
            });
        }
        let advise = u16::from_le_bytes([hdr[4], hdr[5]]);
        let lcbits = blkbits + u32::from(hdr[7] & 0x0f);
        if lcbits > 30 {
            return Err(FoldError::Corrupt("erofs: implausible lclusterbits"));
        }
        if layout == LAYOUT_FULL && advise & ADVISE_EXTENTS != 0 {
            return Self::read_extents(src, size, blkbits, lcbits, advise, &hdr, header_off);
        }
        let index_base = match layout {
            LAYOUT_FULL => header_off.checked_add(16),
            LAYOUT_COMPACT => {
                // An entry is `max(lclusterbits, 12)` value bits and a 2-bit type.
                // The sixteen-per-pack form (COMPACTED_2B) has 14 bits an entry,
                // so it holds lclusterbits up to 12; the two-per-pack form has
                // 16, which holds up to 14 and is what mkfs writes above 12.
                if lcbits > 14 {
                    return Err(FoldError::Corrupt("erofs: implausible lclusterbits"));
                }
                if lcbits > 12 && advise & ADVISE_COMPACTED_2B != 0 {
                    return Err(FoldError::Unsupported(
                        "erofs: 2-byte compact index with lclusterbits above 12",
                    ));
                }
                if (advise & ADVISE_BIG_PCLUSTER_1 == 0) != (advise & ADVISE_BIG_PCLUSTER_2 == 0) {
                    return Err(FoldError::Corrupt(
                        "erofs: big pcluster flags of a compact index disagree",
                    ));
                }
                header_off.checked_add(8)
            }
            _ => return Err(FoldError::Corrupt("erofs: inode is not compressed")),
        }
        .ok_or(FoldError::Corrupt("erofs: index offset out of range"))?;
        // A fragment takes precedence over an inline pcluster, as in erofs-utils.
        let idata = u64::from(u16::from_le_bytes([hdr[2], hdr[3]]));
        let tail = if advise & ADVISE_FRAGMENT_PCLUSTER != 0 {
            Tail::Fragment {
                off: u64::from(u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]])),
            }
        } else if advise & ADVISE_INLINE_PCLUSTER != 0 && idata != 0 {
            Tail::Inline { pa: 0, size: idata }
        } else {
            Tail::None
        };
        let mut geo = Self {
            layout,
            size,
            blkbits,
            lcbits,
            advise,
            algos: [hdr[6] & 0x0f, hdr[6] >> 4],
            index_base,
            tail,
            tail_head: 0,
            whole_fragment: false,
            ext: None,
        };
        if !matches!(geo.tail, Tail::None) && size > 0 {
            geo.locate_tail(src)?;
        }
        Ok(geo)
    }

    /// The encoded-extents header: the record size from the advise bits, and for
    /// the sizes that carry one the extent count, which must fit the image. The
    /// two small sizes have a record per lcluster, with the lcluster size from
    /// the header's cluster bits.
    fn read_extents<S: BlockSource>(
        src: &mut S,
        size: u64,
        blkbits: u32,
        lcbits: u32,
        advise: u16,
        hdr: &[u8; 8],
        header_off: u64,
    ) -> Result<Self> {
        let recsz = 4u64 << ((advise >> ADVISE_EXTRECSZ_BIT) & 3);
        let corrupt = FoldError::Corrupt("erofs: extent table out of range");
        let base = header_off
            .checked_add(8 + recsz - 1)
            .map(|x| x & !(recsz - 1))
            .ok_or(FoldError::Corrupt("erofs: index offset out of range"))?;
        let (count, first_pa, table) = if recsz <= 8 {
            let count = size.div_ceil(1u64 << lcbits);
            let first_pa = if recsz == 4 {
                let mut pa = [0u8; 8];
                src.read_at(base, &mut pa)?;
                u64::from_le_bytes(pa)
            } else {
                0
            };
            let table = if recsz == 4 { base + 8 } else { base };
            (count, first_pa, table)
        } else {
            let count = u64::from(u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]))
                | u64::from(u16::from_le_bytes([hdr[6], hdr[7]])) << 32;
            (count, 0, base)
        };
        let end = count
            .checked_mul(recsz)
            .and_then(|n| n.checked_add(table))
            .ok_or(corrupt)?;
        if end > src.len() && size > 0 {
            return Err(FoldError::Corrupt("erofs: extent table past the image"));
        }
        Ok(Self {
            layout: LAYOUT_FULL,
            size,
            blkbits,
            lcbits,
            advise,
            algos: [0, 0],
            index_base: 0,
            tail: Tail::None,
            tail_head: 0,
            whole_fragment: false,
            ext: Some(ExtIndex {
                recsz,
                count,
                base: table,
                first_pa,
            }),
        })
    }

    /// The extent of an encoded-extents index that holds `off`. Follows
    /// `z_erofs_map_blocks_ext` in erofs-utils `lib/zmap.c`: With the two
    /// small record sizes the extent is the lcluster that holds `off`; with the
    /// larger ones a binary search over the records' logical starts.
    fn map_encoded<S: BlockSource>(
        &self,
        src: &mut S,
        ix: &ExtIndex,
        off: u64,
        cursor: &mut Cursor,
    ) -> Result<Extent> {
        let (mut lstart, mut lend) = (self.size, self.size);
        let (plen_raw, pa, last);
        if ix.recsz <= 8 {
            let lcn = off >> self.lcbits;
            if lcn >= ix.count {
                return Err(FoldError::Corrupt("erofs: extent past the end of the file"));
            }
            let start = self.lcluster_start(lcn)?;
            lstart = start;
            lend = core::cmp::min(self.size, start.saturating_add(self.lcluster_size()));
            last = lcn + 1 >= ix.count;
            if ix.recsz == 8 {
                let mut r = [0u8; 8];
                src.read_at(ix.base + lcn * 8, &mut r)?;
                plen_raw = u32::from_le_bytes([r[0], r[1], r[2], r[3]]);
                pa = u64::from(u32::from_le_bytes([r[4], r[5], r[6], r[7]]));
            } else {
                // Lcluster 0 is the cursor's unset state, which starts at the first address.
                let (mut at, mut run) = if cursor.lcn > 0 && cursor.lcn <= lcn {
                    (cursor.lcn, cursor.pa)
                } else {
                    (0, ix.first_pa)
                };
                let mut chunk = [0u8; 2048];
                while at < lcn {
                    let n = core::cmp::min(lcn - at, (chunk.len() / 4) as u64) as usize;
                    let part = chunk
                        .get_mut(..n * 4)
                        .ok_or(FoldError::Corrupt("erofs: extent chunk"))?;
                    src.read_at(ix.base + at * 4, part)?;
                    for rec in part.as_chunks::<4>().0 {
                        let plen = u32::from_le_bytes(*rec);
                        run = run
                            .checked_add(u64::from(plen & EXTENT_PLEN_MASK))
                            .ok_or(FoldError::Corrupt("erofs: extent address wraps"))?;
                    }
                    at += n as u64;
                }
                let mut r = [0u8; 4];
                src.read_at(ix.base + lcn * 4, &mut r)?;
                plen_raw = u32::from_le_bytes(r);
                pa = run;
                *cursor = Cursor { lcn, pa: run };
            }
        } else {
            let (mut l, mut r) = (0u64, ix.count);
            let (mut plen_found, mut pa_found) = (0u32, 0u64);
            while l < r {
                let mid = l + (r - l) / 2;
                let mut rec = [0u8; 32];
                let rec = rec
                    .get_mut(..ix.recsz as usize)
                    .ok_or(FoldError::Corrupt("erofs: extent record size"))?;
                src.read_at(ix.base + mid * ix.recsz, rec)?;
                let word = |at: usize| {
                    rec.get(at..at + 4)
                        .and_then(|b| <[u8; 4]>::try_from(b).ok())
                        .map_or(0, u32::from_le_bytes)
                };
                let mut la = u64::from(word(12));
                if ix.recsz > 16 {
                    la |= u64::from(word(16)) << 32;
                }
                if la > off {
                    r = mid;
                    if la > lend {
                        return Err(FoldError::Corrupt("erofs: extent starts past the file"));
                    }
                    lend = la;
                } else {
                    l = mid + 1;
                    if off == la {
                        r = core::cmp::min(l + 1, r);
                    }
                    lstart = la;
                    plen_found = word(0);
                    pa_found = u64::from(word(4)) | u64::from(word(8)) << 32;
                }
            }
            plen_raw = plen_found;
            pa = pa_found;
            last = l >= ix.count;
        }
        let rec = Record {
            lstart,
            lend,
            plen_raw,
            pa,
            last,
            recsz: ix.recsz,
        };
        self.encoded_extent(off, &rec)
    }

    /// Turn what the index record said into an [`Extent`], with the format's
    /// caps and the 48-bit physical address limit applied.
    fn encoded_extent(&self, off: u64, rec: &Record) -> Result<Extent> {
        let Record {
            lstart,
            lend,
            plen_raw,
            pa,
            last,
            recsz,
        } = *rec;
        if lstart >= lend {
            // Nothing covers `off` up to the next extent's start: a hole.
            return self.hole_extent(off, lend);
        }
        if last && self.advise & ADVISE_FRAGMENT_PCLUSTER != 0 {
            let frag = u64::from(plen_raw) | if recsz > 4 { pa << 32 } else { 0 };
            return Ok(self.fragment_extent(lstart, frag, LC_PLAIN));
        }
        let plen = u64::from(plen_raw & EXTENT_PLEN_MASK);
        if plen == 0 {
            return self.hole_extent(lstart, lend);
        }
        let fmt = plen_raw >> EXTENT_PLEN_FMT_BIT;
        let llen = lend - lstart;
        if plen > PCLUSTER_MAX_ENCODED {
            return Err(FoldError::Unsupported(
                "erofs: pcluster above the 1 MiB format cap",
            ));
        }
        if llen > PCLUSTER_MAX_DECODED {
            return Err(FoldError::Unsupported(
                "erofs: pcluster above the 12 MiB format cap",
            ));
        }
        // The wraparound of a 48-bit address was a kernel crash in 2025.
        if pa.checked_add(plen).is_none() || pa >> self.blkbits >> PHYS_BLOCKS_BITS != 0 {
            return Err(FoldError::Corrupt("erofs: extent address out of range"));
        }
        let ty = if fmt == 0 { LC_PLAIN } else { LC_HEAD1 };
        let aligned = (pa | plen) & (self.block_size() - 1) == 0;
        Ok(Extent {
            la: lstart,
            llen,
            pa,
            plen,
            ty,
            algo: u8::try_from(fmt.saturating_sub(1)).unwrap_or(u8::MAX),
            partial_ref: plen_raw & EXTENT_PLEN_PARTIAL != 0,
            origin: Origin::Blocks,
            interlaced: ty == LC_PLAIN && self.advise & ADVISE_INTERLACED_PCLUSTER != 0 && aligned,
        })
    }

    fn hole_extent(&self, la: u64, end: u64) -> Result<Extent> {
        let llen = end
            .checked_sub(la)
            .filter(|&n| n > 0)
            .ok_or(FoldError::Corrupt("erofs: empty extent"))?;
        Ok(Extent {
            la,
            llen,
            pa: 0,
            plen: 0,
            ty: LC_PLAIN,
            algo: 0,
            partial_ref: false,
            origin: Origin::Hole,
            interlaced: false,
        })
    }

    /// Find the extent that holds the last byte, which is the one that is inline
    /// or in the packed inode, and what its position needs from the index:
    /// Inline data starts where the index record of the last lcluster ends, and a
    /// full index keeps the high half of the fragment offset in that extent's
    /// block address.
    fn locate_tail<S: BlockSource>(&mut self, src: &mut S) -> Result<()> {
        let last = self.size - 1;
        let lcn = last >> self.lcbits;
        let first = self.load(src, lcn, false)?;
        let inline_pa = first.next_pack;
        let (head, head_lcn) =
            self.find_head(src, first, lcn, last & (self.lcluster_size() - 1))?;
        self.tail_head = head_lcn;
        self.tail = match self.tail {
            Tail::Inline { size, .. } => Tail::Inline {
                pa: inline_pa,
                size,
            },
            Tail::Fragment { off } if self.layout == LAYOUT_FULL => Tail::Fragment {
                off: off | head.pblk << 32,
            },
            other => other,
        };
        Ok(())
    }

    fn lcluster_size(&self) -> u64 {
        1u64 << self.lcbits
    }

    fn lcluster_start(&self, lcn: u64) -> Result<u64> {
        lcn.checked_mul(self.lcluster_size())
            .ok_or(FoldError::Corrupt("erofs: lcluster offset out of range"))
    }

    fn lcluster_count(&self) -> u64 {
        self.size.div_ceil(self.lcluster_size())
    }

    fn load<S: BlockSource>(&self, src: &mut S, lcn: u64, lookahead: bool) -> Result<Lcluster> {
        if lcn >= self.lcluster_count() {
            return Err(FoldError::Corrupt(
                "erofs: lcluster past the end of the file",
            ));
        }
        if self.layout == LAYOUT_FULL {
            self.load_full(src, lcn)
        } else {
            self.load_compact(src, lcn, lookahead)
        }
    }

    fn big_pclusters(&self) -> bool {
        self.advise & (ADVISE_BIG_PCLUSTER_1 | ADVISE_BIG_PCLUSTER_2) != 0
    }

    fn load_full<S: BlockSource>(&self, src: &mut S, lcn: u64) -> Result<Lcluster> {
        let pos = lcn
            .checked_mul(8)
            .and_then(|x| x.checked_add(self.index_base))
            .ok_or(FoldError::Corrupt("erofs: index offset out of range"))?;
        let mut e = [0u8; 8];
        src.read_at(pos, &mut e)?;
        let advise = u16::from_le_bytes([e[0], e[1]]);
        let ty = advise & 3;
        if ty == LC_NONHEAD {
            let mut d0 = u16::from_le_bytes([e[4], e[5]]);
            let d1 = u16::from_le_bytes([e[6], e[7]]);
            let mut cblks = 0;
            if d0 & LI_D0_CBLKCNT != 0 {
                if !self.big_pclusters() {
                    return Err(FoldError::Corrupt(
                        "erofs: block count without big pclusters",
                    ));
                }
                cblks = u32::from(d0 & !LI_D0_CBLKCNT);
                d0 = 1;
            }
            return Ok(Lcluster {
                ty,
                clusterofs: self.lcluster_size(),
                delta: [u32::from(d0), u32::from(d1)],
                pblk: 0,
                cblks,
                partial_ref: false,
                hole: false,
                next_pack: pos.saturating_add(8),
            });
        }
        let clusterofs = u64::from(u16::from_le_bytes([e[2], e[3]]));
        if clusterofs >= self.lcluster_size() {
            return Err(FoldError::Corrupt("erofs: clusterofs past the lcluster"));
        }
        Ok(Lcluster {
            ty,
            clusterofs,
            delta: [0, 0],
            pblk: u64::from(u32::from_le_bytes([e[4], e[5], e[6], e[7]])),
            cblks: 0,
            partial_ref: advise & LI_PARTIAL_REF != 0,
            hole: advise & LI_HOLE != 0,
            next_pack: pos.saturating_add(8),
        })
    }

    fn load_compact<S: BlockSource>(
        &self,
        src: &mut S,
        lcn: u64,
        lookahead: bool,
    ) -> Result<Lcluster> {
        let bs = 1u64 << self.blkbits;
        let totalidx = self.size.div_ceil(bs);
        // An initial run of 4-byte-amortized pairs aligns the 2-byte-amortized
        // packs to 32 bytes; a final 4-byte run takes the remainder.
        let c4i = ((32 - self.index_base % 32) / 4) & 7;
        let c2b = if self.advise & ADVISE_COMPACTED_2B != 0 && c4i < totalidx {
            (totalidx - c4i) / 16 * 16
        } else {
            0
        };
        let mut pos = self.index_base;
        let mut shift = 2u32;
        let mut l = lcn;
        if l >= c4i {
            pos = pos.saturating_add(c4i * 4);
            l -= c4i;
            if l < c2b {
                shift = 1;
            } else {
                pos = pos.saturating_add(c2b * 2);
                l -= c2b;
            }
        }
        // 4-byte amortization packs two entries in 8 bytes; 2-byte, sixteen in 32.
        let (vcnt, pack_len): (usize, usize) = if shift == 2 { (2, 8) } else { (16, 32) };
        let pos = l
            .checked_mul(1 << shift)
            .and_then(|x| x.checked_add(pos))
            .ok_or(FoldError::Corrupt("erofs: index offset out of range"))?;
        let pack_mask = pack_len as u64 - 1;
        let mut pack = [0u8; 32];
        let pack = pack
            .get_mut(..pack_len)
            .ok_or(FoldError::Corrupt("erofs: compact pack size"))?;
        src.read_at(pos & !pack_mask, pack)?;
        let i = ((pos & pack_mask) >> shift) as usize;
        let next_pack = (pos & !pack_mask).saturating_add(pack_len as u64);
        let encodebits = ((pack_len as u32 - 4) * 8) >> vcnt.ilog2();

        let lobits = self.lcbits.max(12);
        let (lo, ty) = compact_entry(pack, encodebits, lobits, i)?;
        let ty = u16::from(ty);
        if ty == LC_NONHEAD {
            let mut c = Lcluster {
                ty,
                clusterofs: self.lcluster_size(),
                delta: [0, 0],
                pblk: 0,
                cblks: 0,
                partial_ref: false,
                hole: false,
                next_pack,
            };
            if lookahead {
                c.delta[1] = compact_lookahead(pack, encodebits, lobits, vcnt, i)?;
            }
            if lo & LI_D0_CBLKCNT != 0 {
                if self.advise & ADVISE_BIG_PCLUSTER_1 == 0 {
                    return Err(FoldError::Corrupt(
                        "erofs: block count without big pclusters",
                    ));
                }
                c.cblks = u32::from(lo & !LI_D0_CBLKCNT);
                c.delta[0] = 1;
            } else if i + 1 != vcnt {
                c.delta[0] = u32::from(lo);
            } else {
                // The last entry of a pack stores delta[1] in place of delta[0], so
                // delta[0] comes from the entry before it.
                let (plo, pty) = compact_entry(pack, encodebits, lobits, i.saturating_sub(1))?;
                let prev = if u16::from(pty) != LC_NONHEAD {
                    0
                } else if plo & LI_D0_CBLKCNT != 0 {
                    1
                } else {
                    u32::from(plo)
                };
                c.delta[0] = prev + 1;
            }
            return Ok(c);
        }

        let clusterofs = u64::from(lo);
        if clusterofs >= self.lcluster_size() {
            return Err(FoldError::Corrupt("erofs: clusterofs past the lcluster"));
        }
        let nblk = compact_blocks_before(
            pack,
            encodebits,
            lobits,
            i,
            self.advise & ADVISE_BIG_PCLUSTER_1 != 0,
        )?;
        let base = pack
            .get(pack_len - 4..)
            .and_then(|b| b.try_into().ok())
            .map(u32::from_le_bytes)
            .ok_or(FoldError::Corrupt("erofs: compact pack base"))?;
        Ok(Lcluster {
            ty,
            clusterofs,
            delta: [0, 0],
            pblk: u64::from(base) + u64::from(nblk),
            cblks: 0,
            partial_ref: false,
            hole: false,
            next_pack,
        })
    }

    /// The HEAD lcluster of the extent that holds the byte at `endoff` of lcluster
    /// `lcn`, whose entry `m` is already loaded, and that head's number.
    fn find_head<S: BlockSource>(
        &self,
        src: &mut S,
        m: Lcluster,
        lcn: u64,
        endoff: u64,
    ) -> Result<(Lcluster, u64)> {
        let mut lookback = match m.ty {
            LC_PLAIN | LC_HEAD1 | LC_HEAD2 if endoff >= m.clusterofs => 0,
            LC_PLAIN | LC_HEAD1 | LC_HEAD2 => {
                // The offset lies before this lcluster's own pcluster starts, so
                // it belongs to the one that ends here.
                if lcn == 0 {
                    return Err(FoldError::Corrupt("erofs: invalid logical cluster 0"));
                }
                1
            }
            _ if m.delta[0] == 0 => {
                return Err(FoldError::Corrupt("erofs: bogus lookback distance"));
            }
            _ => m.delta[0],
        };
        let (mut m, mut lcn) = (m, lcn);
        let mut steps = 0;
        while lookback != 0 {
            steps += 1;
            if steps > LOOKBACK_STEPS || u64::from(lookback) > lcn {
                return Err(FoldError::Corrupt("erofs: bogus lookback distance"));
            }
            lcn -= u64::from(lookback);
            m = self.load(src, lcn, false)?;
            lookback = if m.ty == LC_NONHEAD { m.delta[0] } else { 0 };
            if m.ty == LC_NONHEAD && lookback == 0 {
                return Err(FoldError::Corrupt("erofs: bogus lookback distance"));
            }
        }
        Ok((m, lcn))
    }

    /// The pcluster that holds logical offset `off` (which must be below the
    /// file size).
    pub(crate) fn map_extent<S: BlockSource>(
        &self,
        src: &mut S,
        off: u64,
        cursor: &mut Cursor,
    ) -> Result<Extent> {
        if off >= self.size {
            return Err(FoldError::Corrupt("erofs: map offset past the file size"));
        }
        if let Some(ix) = &self.ext {
            let ext = self.map_encoded(src, ix, off, cursor)?;
            if off < ext.la || off - ext.la >= ext.llen {
                return Err(FoldError::Corrupt("erofs: offset outside its pcluster"));
            }
            return Ok(ext);
        }
        // The whole file, or a tail that starts at lcluster 0 and so is the whole
        // file, is in the packed inode and the index has nothing to say about it.
        if let Tail::Fragment { off: frag } = self.tail {
            if self.whole_fragment || self.tail_head == 0 {
                return Ok(self.fragment_extent(0, frag, LC_PLAIN));
            }
        }
        let lcsize = self.lcluster_size();
        let initial = off >> self.lcbits;
        let first = self.load(src, initial, false)?;
        let (m, head_lcn) = self.find_head(src, first, initial, off & (lcsize - 1))?;
        let la = self.lcluster_start(head_lcn)? | m.clusterofs;
        let ty = m.ty;
        let algo = if ty == LC_HEAD2 {
            self.algos[1]
        } else {
            self.algos[0]
        };

        if m.hole {
            let llen = self.extent_length(src, head_lcn, la)?;
            let mut hole = self.hole_extent(la, la.saturating_add(llen))?;
            hole.llen = llen;
            if off < hole.la || off - hole.la >= hole.llen {
                return Err(FoldError::Corrupt("erofs: offset outside its pcluster"));
            }
            return Ok(hole);
        }
        let is_tail = !matches!(self.tail, Tail::None) && head_lcn == self.tail_head;
        let mut ext = match self.tail {
            Tail::Fragment { off: frag } if is_tail => self.fragment_extent(la, frag, ty),
            Tail::Inline { pa, size } if is_tail => {
                let llen = self.size.checked_sub(la).ok_or(FoldError::Corrupt(
                    "erofs: pcluster starts past the file size",
                ))?;
                if (pa & (self.block_size() - 1)) + size > self.block_size() {
                    return Err(FoldError::Corrupt("erofs: inline pcluster crosses a block"));
                }
                if ty == LC_PLAIN && llen > size {
                    return Err(FoldError::Corrupt(
                        "erofs: plain pcluster shorter than its extent",
                    ));
                }
                Extent {
                    la,
                    llen,
                    pa,
                    plen: size,
                    ty,
                    algo,
                    partial_ref: m.partial_ref,
                    origin: Origin::Inline,
                    interlaced: false,
                }
            }
            _ => {
                let cblks = self.pcluster_blocks(src, &m, head_lcn)?;
                Extent {
                    la,
                    llen: self.extent_length(src, head_lcn, la)?,
                    pa: m.pblk << self.blkbits,
                    plen: u64::from(cblks) << self.blkbits,
                    ty,
                    algo,
                    partial_ref: m.partial_ref,
                    origin: Origin::Blocks,
                    interlaced: false,
                }
            }
        };
        if ext.origin != Origin::Fragment {
            if ext.plen > PCLUSTER_MAX_ENCODED {
                return Err(FoldError::Unsupported(
                    "erofs: pcluster above the 1 MiB format cap",
                ));
            }
            if ext.llen > PCLUSTER_MAX_DECODED {
                return Err(FoldError::Unsupported(
                    "erofs: pcluster above the 12 MiB format cap",
                ));
            }
            ext.interlaced = ty == LC_PLAIN
                && self.advise & ADVISE_INTERLACED_PCLUSTER != 0
                && (ext.pa | ext.plen) & (self.block_size() - 1) == 0;
        }
        if off < ext.la || off - ext.la >= ext.llen {
            return Err(FoldError::Corrupt("erofs: offset outside its pcluster"));
        }
        Ok(ext)
    }

    fn block_size(&self) -> u64 {
        1u64 << self.blkbits
    }

    /// The extent that starts at `la` and runs to the end of the file, kept in
    /// the packed inode from offset `frag`.
    fn fragment_extent(&self, la: u64, frag: u64, ty: u16) -> Extent {
        let llen = self.size.saturating_sub(la);
        Extent {
            la,
            llen,
            pa: frag,
            plen: llen,
            ty,
            algo: 0,
            partial_ref: false,
            origin: Origin::Fragment,
            interlaced: false,
        }
    }

    /// Blocks of encoded data the pcluster headed at `head_lcn` occupies.
    fn pcluster_blocks<S: BlockSource>(
        &self,
        src: &mut S,
        head: &Lcluster,
        head_lcn: u64,
    ) -> Result<u32> {
        let big1 = self.advise & ADVISE_BIG_PCLUSTER_1 != 0;
        let big2 = self.advise & ADVISE_BIG_PCLUSTER_2 != 0;
        let next = head_lcn + 1;
        let single = (head.ty == LC_HEAD1 && !big1)
            || ((head.ty == LC_PLAIN || head.ty == LC_HEAD2) && !big2)
            || self.lcluster_start(next).map_or(true, |x| x >= self.size);
        if single {
            return Ok(1);
        }
        let n = self.load(src, next, false)?;
        if n.ty == LC_NONHEAD {
            if n.delta[0] != 1 || n.cblks == 0 {
                return Err(FoldError::Corrupt("erofs: bogus block count entry"));
            }
            return Ok(n.cblks);
        }
        // A HEAD or PLAIN right after the head is a one-block pcluster.
        Ok(1)
    }

    /// Decoded length of the pcluster headed at `head_lcn`: the logical distance
    /// to the next HEAD, found by following `delta[1]` hops.
    fn extent_length<S: BlockSource>(&self, src: &mut S, head_lcn: u64, la: u64) -> Result<u64> {
        let max_hops = (PCLUSTER_MAX_DECODED >> self.lcbits) + 2;
        let mut lcn = head_lcn;
        let mut hops = 0;
        loop {
            if self.lcluster_start(lcn).map_or(true, |x| x >= self.size) {
                return self.size.checked_sub(la).ok_or(FoldError::Corrupt(
                    "erofs: pcluster starts past the file size",
                ));
            }
            hops += 1;
            if hops > max_hops {
                return Err(FoldError::Unsupported(
                    "erofs: pcluster above the 12 MiB format cap",
                ));
            }
            let m = self.load(src, lcn, true)?;
            let hop = if m.ty == LC_NONHEAD {
                // Pre-1.0 mkfs wrote a zero distance here.
                m.delta[1].max(1)
            } else if lcn != head_lcn {
                let start = self.lcluster_start(lcn)? | m.clusterofs;
                return start
                    .checked_sub(la)
                    .ok_or(FoldError::Corrupt("erofs: non-monotonic pcluster starts"));
            } else {
                1
            };
            lcn += u64::from(hop);
        }
    }
}

/// Entry `i` of a compact pack: its value and its 2-bit type. `encodebits` is
/// 16 for a pair pack and 14 for a sixteen-entry pack; the value is the low
/// `lobits` bits, followed by the type.
fn compact_entry(pack: &[u8], encodebits: u32, lobits: u32, i: usize) -> Result<(u16, u8)> {
    let bit = encodebits as usize * i;
    let byte = bit / 8;
    let word = pack
        .get(byte..byte + 4)
        .and_then(|b| <[u8; 4]>::try_from(b).ok())
        .map(u32::from_le_bytes)
        .ok_or(FoldError::Corrupt("erofs: compact entry out of range"))?;
    let v = word >> (bit % 8);
    Ok(((v & ((1 << lobits) - 1)) as u16, ((v >> lobits) & 3) as u8))
}

/// Distance from NONHEAD entry `i` to the next HEAD, counted inside its pack.
fn compact_lookahead(
    pack: &[u8],
    encodebits: u32,
    lobits: u32,
    vcnt: usize,
    i: usize,
) -> Result<u32> {
    let mut d1 = 0u32;
    let mut lo = 0u16;
    for j in i..vcnt {
        let (l, ty) = compact_entry(pack, encodebits, lobits, j)?;
        if u16::from(ty) != LC_NONHEAD {
            return Ok(d1);
        }
        lo = l;
        d1 += 1;
    }
    // The pack ends in NONHEADs: The last one's value is the distance onward.
    if lo & LI_D0_CBLKCNT == 0 {
        d1 += u32::from(lo).saturating_sub(1);
    }
    Ok(d1)
}

/// Blocks the pack's earlier pclusters take, so that `base + result` is the
/// block address of the HEAD at entry `i`.
fn compact_blocks_before(
    pack: &[u8],
    encodebits: u32,
    lobits: u32,
    i: usize,
    big: bool,
) -> Result<u32> {
    let mut i = i as i64;
    // Without big pclusters the pack base is one block before the first HEAD's.
    let mut nblk = u32::from(!big);
    while i > 0 {
        i -= 1;
        let (lo, ty) = compact_entry(pack, encodebits, lobits, i as usize)?;
        let nonhead = u16::from(ty) == LC_NONHEAD;
        if !big {
            if nonhead {
                i -= i64::from(lo);
            }
            if i >= 0 {
                nblk += 1;
            }
            continue;
        }
        if !nonhead {
            nblk += 1;
        } else if lo & LI_D0_CBLKCNT != 0 {
            i -= 1;
            nblk += u32::from(lo & !LI_D0_CBLKCNT);
        } else if lo <= 1 {
            return Err(FoldError::Corrupt(
                "erofs: bogus distance in a big pcluster",
            ));
        } else {
            i -= i64::from(lo) - 2;
        }
    }
    Ok(nblk)
}
