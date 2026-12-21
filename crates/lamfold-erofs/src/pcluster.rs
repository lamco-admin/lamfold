//! Decoding one pcluster into a buffer of exactly its decoded length.

use alloc::vec::Vec;

use lamfold::{
    decode_into, lz4_block_with_dict_into, microlzma_block_decode_into_with_dict_limit,
    microlzma_block_decode_prefix_into_with_dict_limit, Codec, FoldError, Result,
};

use crate::zmap::{Extent, LC_HEAD1, LC_HEAD2, LC_PLAIN, PCLUSTER_MAX_DECODED};

const ALGO_LZ4: u8 = 0;
const ALGO_LZMA: u8 = 1;
const ALGO_DEFLATE: u8 = 2;
const ALGO_ZSTD: u8 = 3;

/// The largest valid LZMA properties byte: (pb * 5 + lp) * 9 + lc with lc < 9,
/// lp < 5 and pb < 5.
const LZMA_PROPS_MAX: u8 = 224;

/// What decoding needs from the volume.
pub(crate) struct DecodeContext {
    /// The MicroLZMA window from the superblock's LZMA config, if it has one.
    pub lzma_dict_size: Option<u32>,
    pub block_size: u64,
}

/// Decode `span` (the pcluster's encoded blocks) into `out`, whose length is the
/// extent's decoded length.
pub(crate) fn decode_extent(
    ext: &Extent,
    span: &[u8],
    out: &mut [u8],
    cx: &DecodeContext,
) -> Result<()> {
    match ext.ty {
        LC_PLAIN if ext.interlaced => interlaced_pcluster(span, out, ext.la, cx.block_size),
        LC_PLAIN => {
            let src = span.get(..out.len()).ok_or(FoldError::Corrupt(
                "erofs: plain pcluster shorter than output",
            ))?;
            out.copy_from_slice(src);
            Ok(())
        }
        LC_HEAD1 | LC_HEAD2 => match ext.algo {
            ALGO_LZ4 => lz4_pcluster(span, out, ext.partial_ref),
            ALGO_DEFLATE => deflate_pcluster(span, out, ext.partial_ref),
            ALGO_ZSTD => zstd_pcluster(span, out, ext.partial_ref),
            ALGO_LZMA => {
                let dict = cx
                    .lzma_dict_size
                    .ok_or(FoldError::Unsupported("erofs: lzma config unavailable"))?;
                lzma_pcluster(span, out, dict, ext.partial_ref)
            }
            _ => Err(FoldError::Unsupported(
                "erofs: unknown compressed head algorithm",
            )),
        },
        _ => Err(FoldError::Corrupt("erofs: non-head pcluster in decode")),
    }
}

/// A plain pcluster written rotated: mkfs `-E fragments` stores the extent that
/// starts `skip` bytes into its block at `skip` in the pcluster's one block, and
/// wraps what doesn't fit to the block's start. Read it back the same way
/// (erofs-utils `lib/decompress.c`, `z_erofs_decompress`, v1.9.4, MIT option).
fn interlaced_pcluster(span: &[u8], out: &mut [u8], la: u64, block_size: u64) -> Result<()> {
    let corrupt = || FoldError::Corrupt("erofs: interlaced pcluster out of range");
    let block = usize::try_from(block_size).map_err(|_| corrupt())?;
    if span.len() > block || out.len() > span.len() {
        return Err(corrupt());
    }
    let skip = usize::try_from(la % block_size).map_err(|_| corrupt())?;
    let right = core::cmp::min(block - skip, out.len());
    let (head, tail) = out.split_at_mut(right);
    head.copy_from_slice(span.get(skip..skip + right).ok_or_else(corrupt)?);
    tail.copy_from_slice(span.get(..tail.len()).ok_or_else(corrupt)?);
    Ok(())
}

/// Make `v` exactly `len` zero bytes, reporting an allocation failure as an
/// error rather than aborting. Callers bound `len` first.
pub(crate) fn zeroed_buffer(v: &mut Vec<u8>, len: u64) -> Result<()> {
    let len = usize::try_from(len).map_err(|_| FoldError::Io("erofs: buffer length overflow"))?;
    v.clear();
    v.try_reserve_exact(len)
        .map_err(|_| FoldError::Io("erofs: out of memory"))?;
    v.resize(len, 0);
    Ok(())
}

fn wrong_length() -> FoldError {
    FoldError::Corrupt("erofs: pcluster decoded to the wrong length")
}

/// LZ4 pcluster. The stream starts at the block's first non-zero byte, the
/// only start the kernel reads: On an `LZ4_0PADDING` volume mkfs right-aligns the
/// stream, so zeros precede it, and on one without, it starts at the first byte
/// (a first sequence always has a literal, so its token is never zero) and zero
/// padding follows it. Trying offset 0 as well on a padded volume would be wrong,
/// because a single leading padding byte decodes "successfully" (0x00 is a valid
/// LZ4 token) into the wrong bytes.
///
/// The strict LZ4 decoder takes the stream and nothing after it, so the end is
/// found first by walking the sequences. A deduplicated (partial-reference)
/// pcluster decodes to more bytes than the file uses; its first `out.len()` bytes
/// are the file's.
fn lz4_pcluster(span: &[u8], out: &mut [u8], partial_ref: bool) -> Result<()> {
    let start = span
        .iter()
        .position(|&b| b != 0)
        .ok_or(FoldError::Corrupt("erofs lz4: all-zero pcluster"))?;
    let rest = span.get(start..).unwrap_or(&[]);
    let (end, produced) = lz4_stream_extent(rest)?;
    let stream = rest.get(..end).unwrap_or(rest);
    if produced == out.len() as u64 {
        return lz4_decode(stream, out);
    }
    if !partial_ref || produced < out.len() as u64 {
        return Err(wrong_length());
    }
    let mut whole = Vec::new();
    zeroed_buffer(&mut whole, produced)?;
    lz4_decode(stream, &mut whole)?;
    let prefix = whole.get(..out.len()).ok_or_else(wrong_length)?;
    out.copy_from_slice(prefix);
    Ok(())
}

fn lz4_decode(stream: &[u8], out: &mut [u8]) -> Result<()> {
    match lz4_block_with_dict_into(stream, &[], out) {
        Err(FoldError::FileTooLarge { .. }) => Err(wrong_length()),
        r => r,
    }
}

/// Walk the sequences of an LZ4 block that may be followed by zero padding,
/// without decoding. Returns the stream's length in bytes and the number of
/// bytes it decodes to.
///
/// The last sequence of a block holds literals only, so a sequence is the last
/// when nothing but zeros follows its literals. A sequence that continues has a
/// 2-byte match offset of 1 or more next, which has a non-zero byte, so the test
/// can't fire early.
fn lz4_stream_extent(stream: &[u8]) -> Result<(usize, u64)> {
    let corrupt = || FoldError::Corrupt("erofs lz4: malformed sequence");
    let last_nonzero = stream.iter().rposition(|&b| b != 0).unwrap_or(0);
    let mut pos = 0usize;
    let mut produced = 0u64;
    loop {
        let token = *stream.get(pos).ok_or_else(corrupt)?;
        pos += 1;
        let mut literals = u64::from(token >> 4);
        if literals == 15 {
            literals += lz4_length_extension(stream, &mut pos)?;
        }
        pos = usize::try_from(literals)
            .ok()
            .and_then(|n| pos.checked_add(n))
            .filter(|&p| p <= stream.len())
            .ok_or_else(corrupt)?;
        produced += literals;
        if pos > last_nonzero {
            return Ok((pos, produced));
        }
        pos = pos
            .checked_add(2)
            .filter(|&p| p <= stream.len())
            .ok_or_else(corrupt)?;
        let mut matched = u64::from(token & 15);
        if matched == 15 {
            matched += lz4_length_extension(stream, &mut pos)?;
        }
        produced += matched + 4;
        if produced > PCLUSTER_MAX_DECODED {
            return Err(FoldError::Corrupt(
                "erofs lz4: stream above the 12 MiB format cap",
            ));
        }
    }
}

/// The run of 255-valued bytes and the byte after it that extend an LZ4 length.
fn lz4_length_extension(stream: &[u8], pos: &mut usize) -> Result<u64> {
    let mut total = 0u64;
    loop {
        let b = *stream
            .get(*pos)
            .ok_or(FoldError::Corrupt("erofs lz4: malformed sequence"))?;
        *pos += 1;
        total += u64::from(b);
        if b != 255 {
            return Ok(total);
        }
    }
}

/// Decode a stream that may hold more than the file takes from it. The stream
/// decodes into `out` when it fits exactly; a deduplicated (partial-reference)
/// pcluster decodes to more, so it is decoded into a larger buffer, doubling up
/// to the format's 12 MiB, and its first `out.len()` bytes are the file's.
/// `run` decodes into the buffer it's given and returns the bytes produced.
fn decode_prefix(
    out: &mut [u8],
    partial_ref: bool,
    mut run: impl FnMut(&mut [u8]) -> Result<usize>,
) -> Result<()> {
    match run(out) {
        Ok(n) if n == out.len() => return Ok(()),
        Ok(_) => return Err(wrong_length()),
        Err(FoldError::FileTooLarge { .. }) if partial_ref => {}
        Err(FoldError::FileTooLarge { .. }) => return Err(wrong_length()),
        Err(e) => return Err(e),
    }
    let cap = PCLUSTER_MAX_DECODED as usize;
    let mut size = out.len();
    let mut whole = Vec::new();
    while size < cap {
        size = core::cmp::min(size.saturating_mul(2).max(4096), cap);
        zeroed_buffer(&mut whole, size as u64)?;
        match run(&mut whole) {
            Ok(n) if n >= out.len() => {
                let prefix = whole.get(..out.len()).ok_or_else(wrong_length)?;
                out.copy_from_slice(prefix);
                return Ok(());
            }
            Ok(_) => return Err(wrong_length()),
            Err(FoldError::FileTooLarge { .. }) => {}
            Err(e) => return Err(e),
        }
    }
    Err(wrong_length())
}

/// Raw-DEFLATE pcluster. The stream ends at the span's last byte; any leading
/// bytes (on a short/partial-final pcluster) are zero padding. A full pcluster
/// starts at offset 0; a padded one at its first non-zero byte. Accept the start
/// whose bounded inflate yields exactly the output length.
fn deflate_pcluster(span: &[u8], out: &mut [u8], partial_ref: bool) -> Result<()> {
    let fnz = span.iter().position(|&b| b != 0).unwrap_or(0);
    let mut last = FoldError::Corrupt("erofs deflate: no valid stream start");
    for start in [0usize, fnz] {
        let tail = span.get(start..).unwrap_or(&[]);
        match decode_prefix(out, partial_ref, |buf| {
            decode_into(Codec::Deflate, tail, buf)
        }) {
            Ok(()) => return Ok(()),
            Err(e @ FoldError::Unsupported(_)) => return Err(e),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// ZSTD pcluster: one full frame, right-aligned to the span. The frame start is
/// the unique offset of the magic (zero padding can never form it).
fn zstd_pcluster(span: &[u8], out: &mut [u8], partial_ref: bool) -> Result<()> {
    const MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];
    let start = span
        .windows(4)
        .position(|w| w == MAGIC)
        .ok_or(FoldError::Corrupt("erofs zstd: frame magic not found"))?;
    let frame = span.get(start..).unwrap_or(&[]);
    decode_prefix(out, partial_ref, |buf| decode_into(Codec::Zstd, frame, buf))
}

/// MicroLZMA pcluster: a raw LZMA1 stream right-aligned to the span. Its first
/// non-zero byte holds the LZMA properties inverted (`!props`), which the kernel
/// reads back; mkfs writes `!0x5d` unless given custom lc/lp/pb (erofs-utils
/// 1.9). The substrate swaps that byte for LZMA1's leading `0x00`.
fn lzma_pcluster(span: &[u8], out: &mut [u8], dict_size: u32, partial_ref: bool) -> Result<()> {
    let start = span
        .iter()
        .position(|&b| b != 0)
        .ok_or(FoldError::Corrupt("erofs lzma: all-zero span"))?;
    let stream = span.get(start..).unwrap_or(&[]);
    let first = stream.first().copied().unwrap_or(0);
    let props = !first;
    if props > LZMA_PROPS_MAX {
        return Err(FoldError::Corrupt("erofs lzma: invalid properties byte"));
    }
    // The window is max(dict_size, output length). The format caps the
    // dictionary at 8 MiB when the volume is opened and the output at 12 MiB
    // here, so 12 MiB is the most a valid stream needs. A stream that another
    // file shares decodes to more than this file takes, and the decoder's check
    // of the stream's end would fail on the prefix, so that one is read as a
    // prefix of a stream of unknown size.
    let limit = PCLUSTER_MAX_DECODED as usize;
    if partial_ref {
        return microlzma_block_decode_prefix_into_with_dict_limit(
            stream, props, dict_size, out, limit,
        );
    }
    microlzma_block_decode_into_with_dict_limit(stream, props, dict_size, out, limit)
}
