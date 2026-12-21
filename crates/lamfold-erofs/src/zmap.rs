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
//! entries) groups that share one base block address.
//!
//! Format limits, from `erofs_fs.h` in erofs-utils v1.9.4 (SPDX MIT):
//! `Z_EROFS_PCLUSTER_MAX_SIZE` is 1 MiB of encoded data and
//! `Z_EROFS_PCLUSTER_MAX_DSIZE` is 12 MiB of decoded data. Every buffer sized
//! from an index is held to those two numbers before it is allocated.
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
/// `Z_EROFS_LI_D0_CBLKCNT`: on the first NONHEAD of a big pcluster, the low
/// bits hold the pcluster's block count instead of a distance.
const LI_D0_CBLKCNT: u16 = 1 << 11;
/// Full-index HEAD bit 15, `Z_EROFS_LI_PARTIAL_REF`: The pcluster decodes to
/// more bytes than this file's extent takes (deduplicated data shared with
/// another file).
const LI_PARTIAL_REF: u16 = 1 << 15;
/// Full-index HEAD bit 14, added in Linux 7.2: The pcluster is a hole. No
/// released erofs-utils writes it, so it is refused rather than guessed.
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
}

/// One pcluster as the map yields it: its logical range, its place on disk, and
/// how to decode it.
#[derive(Clone, Copy, Debug)]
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
}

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
}

impl ZGeometry {
    /// Parse the 8-byte map header at `header_off` and refuse the variants whose
    /// data isn't where the index points.
    pub(crate) fn read<S: BlockSource>(
        src: &mut S,
        layout: u8,
        size: u64,
        blkbits: u8,
        header_off: u64,
    ) -> Result<Self> {
        let mut hdr = [0u8; 8];
        src.read_at(header_off, &mut hdr)?;
        let advise = u16::from_le_bytes([hdr[4], hdr[5]]);
        if hdr[7] & 0x80 != 0 || advise & (0x0008 | 0x0010 | 0x0020) != 0 {
            return Err(FoldError::Unsupported(
                "erofs: ztailpacking / fragment / interlaced pclusters not supported",
            ));
        }
        let blkbits = u32::from(blkbits);
        let lcbits = blkbits + u32::from(hdr[7] & 0x0f);
        if lcbits > 30 {
            return Err(FoldError::Corrupt("erofs: implausible lclusterbits"));
        }
        let index_base = match layout {
            LAYOUT_FULL => {
                if advise & ADVISE_COMPACTED_2B != 0 {
                    return Err(FoldError::Unsupported(
                        "erofs: encoded extents not supported",
                    ));
                }
                header_off.checked_add(16)
            }
            LAYOUT_COMPACT => {
                // Compact entries keep at least 12 value bits (room for a cblkcnt),
                // so their packing is the same for every lclusterbits up to 12;
                // above that the packing widens and is refused until validated.
                if lcbits > 12 {
                    return Err(FoldError::Unsupported(
                        "erofs: compact index with lclusterbits above 12",
                    ));
                }
                if advise & ADVISE_COMPACTED_2B == 0 {
                    return Err(FoldError::Unsupported(
                        "erofs: all-4B compact index (COMPACTED_2B clear) not supported",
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
        Ok(Self {
            layout,
            size,
            blkbits,
            lcbits,
            advise,
            algos: [hdr[6] & 0x0f, hdr[6] >> 4],
            index_base,
        })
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
            });
        }
        if advise & LI_HOLE != 0 {
            return Err(FoldError::Unsupported("erofs: hole pcluster not supported"));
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
        let c2b = if c4i < totalidx {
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
        let encodebits = ((pack_len as u32 - 4) * 8) >> vcnt.ilog2();

        let (lo, ty) = compact_entry(pack, encodebits, i)?;
        let ty = u16::from(ty);
        if ty == LC_NONHEAD {
            let mut c = Lcluster {
                ty,
                clusterofs: self.lcluster_size(),
                delta: [0, 0],
                pblk: 0,
                cblks: 0,
                partial_ref: false,
            };
            if lookahead {
                c.delta[1] = compact_lookahead(pack, encodebits, vcnt, i)?;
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
                let (plo, pty) = compact_entry(pack, encodebits, i.saturating_sub(1))?;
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
        })
    }

    /// The pcluster that holds logical offset `off` (which must be below the
    /// file size).
    pub(crate) fn map_extent<S: BlockSource>(&self, src: &mut S, off: u64) -> Result<Extent> {
        if off >= self.size {
            return Err(FoldError::Corrupt("erofs: map offset past the file size"));
        }
        let lcsize = self.lcluster_size();
        let initial = off >> self.lcbits;
        let endoff = off & (lcsize - 1);
        let mut m = self.load(src, initial, false)?;
        let mut lcn = initial;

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
        let head_lcn = lcn;
        let la = self.lcluster_start(head_lcn)? | m.clusterofs;
        let ty = m.ty;
        let pblk = m.pblk;
        let partial_ref = m.partial_ref;

        let cblks = self.pcluster_blocks(src, &m, head_lcn)?;
        let plen = u64::from(cblks) << self.blkbits;
        let pa = pblk << self.blkbits;

        let llen = self.extent_length(src, head_lcn, la)?;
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
        if off < la || off - la >= llen {
            return Err(FoldError::Corrupt("erofs: offset outside its pcluster"));
        }
        let algo = if ty == LC_HEAD2 {
            self.algos[1]
        } else {
            self.algos[0]
        };
        Ok(Extent {
            la,
            llen,
            pa,
            plen,
            ty,
            algo,
            partial_ref,
        })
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
/// 16 for a pair pack and 14 for a sixteen-entry pack; the value is always the
/// low 12 bits, followed by the type.
fn compact_entry(pack: &[u8], encodebits: u32, i: usize) -> Result<(u16, u8)> {
    let bit = encodebits as usize * i;
    let byte = bit / 8;
    let word = pack
        .get(byte..byte + 4)
        .and_then(|b| <[u8; 4]>::try_from(b).ok())
        .map(u32::from_le_bytes)
        .ok_or(FoldError::Corrupt("erofs: compact entry out of range"))?;
    let v = word >> (bit % 8);
    Ok(((v & 0x0fff) as u16, ((v >> 12) & 3) as u8))
}

/// Distance from NONHEAD entry `i` to the next HEAD, counted inside its pack.
fn compact_lookahead(pack: &[u8], encodebits: u32, vcnt: usize, i: usize) -> Result<u32> {
    let mut d1 = 0u32;
    let mut lo = 0u16;
    for j in i..vcnt {
        let (l, ty) = compact_entry(pack, encodebits, j)?;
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
fn compact_blocks_before(pack: &[u8], encodebits: u32, i: usize, big: bool) -> Result<u32> {
    let mut i = i as i64;
    // Without big pclusters the pack base is one block before the first HEAD's.
    let mut nblk = u32::from(!big);
    while i > 0 {
        i -= 1;
        let (lo, ty) = compact_entry(pack, encodebits, i as usize)?;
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
