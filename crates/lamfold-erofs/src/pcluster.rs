//! Decoding one pcluster into a buffer of exactly its decoded length.

use lamfold::{
    decode_into, lz4_block_with_dict_into, microlzma_block_decode_into, Codec, FoldError, Result,
};

use crate::zmap::{Extent, LC_HEAD1, LC_HEAD2, LC_PLAIN};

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
    /// `LZ4_0PADDING`: Streams are right-aligned in their blocks.
    pub lz4_zero_padding: bool,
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
        LC_PLAIN => {
            let src = span.get(..out.len()).ok_or(FoldError::Corrupt(
                "erofs: plain pcluster shorter than output",
            ))?;
            out.copy_from_slice(src);
            Ok(())
        }
        LC_HEAD1 | LC_HEAD2 => match ext.algo {
            ALGO_LZ4 => lz4_pcluster(span, out, cx.lz4_zero_padding),
            ALGO_DEFLATE => deflate_pcluster(span, out),
            ALGO_ZSTD => zstd_pcluster(span, out),
            ALGO_LZMA => {
                let dict = cx
                    .lzma_dict_size
                    .ok_or(FoldError::Unsupported("erofs: lzma config unavailable"))?;
                lzma_pcluster(span, out, dict)
            }
            _ => Err(FoldError::Unsupported(
                "erofs: unknown compressed head algorithm",
            )),
        },
        _ => Err(FoldError::Corrupt("erofs: non-head pcluster in decode")),
    }
}

fn wrong_length() -> FoldError {
    FoldError::Corrupt("erofs: pcluster decoded to the wrong length")
}

/// LZ4 pcluster. On an `LZ4_0PADDING` volume mkfs right-aligns the stream within
/// the pcluster's blocks, and the stream starts at the first non-zero byte: The
/// kernel skips every leading zero byte, so that is the only start it reads.
/// Trying offset 0 as well is wrong, because a single leading padding byte also
/// decodes "successfully" (0x00 is a valid LZ4 token) into the wrong bytes. A
/// volume without the feature stores the stream at offset 0.
fn lz4_pcluster(span: &[u8], out: &mut [u8], zero_padding: bool) -> Result<()> {
    let start = if zero_padding {
        span.iter()
            .position(|&b| b != 0)
            .ok_or(FoldError::Corrupt("erofs lz4: all-zero pcluster"))?
    } else {
        0
    };
    let stream = span.get(start..).unwrap_or(&[]);
    lz4_block_with_dict_into(stream, &[], out)
}

/// Raw-DEFLATE pcluster. The stream ends at the span's last byte; any leading
/// bytes (on a short/partial-final pcluster) are zero padding. A full pcluster
/// starts at offset 0; a padded one at its first non-zero byte. Accept the start
/// whose bounded inflate yields exactly the output length.
fn deflate_pcluster(span: &[u8], out: &mut [u8]) -> Result<()> {
    let fnz = span.iter().position(|&b| b != 0).unwrap_or(0);
    let mut last = FoldError::Corrupt("erofs deflate: no valid stream start");
    for start in [0usize, fnz] {
        let tail = span.get(start..).unwrap_or(&[]);
        match decode_into(Codec::Deflate, tail, out) {
            Ok(n) if n == out.len() => return Ok(()),
            Ok(_) | Err(FoldError::FileTooLarge { .. }) => last = wrong_length(),
            Err(e @ FoldError::Unsupported(_)) => return Err(e),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// ZSTD pcluster: one full frame, right-aligned to the span. The frame start is
/// the unique offset of the magic (zero padding can never form it).
fn zstd_pcluster(span: &[u8], out: &mut [u8]) -> Result<()> {
    const MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];
    let start = span
        .windows(4)
        .position(|w| w == MAGIC)
        .ok_or(FoldError::Corrupt("erofs zstd: frame magic not found"))?;
    let frame = span.get(start..).unwrap_or(&[]);
    match decode_into(Codec::Zstd, frame, out) {
        Ok(n) if n == out.len() => Ok(()),
        Ok(_) | Err(FoldError::FileTooLarge { .. }) => Err(wrong_length()),
        Err(e) => Err(e),
    }
}

/// MicroLZMA pcluster: a raw LZMA1 stream right-aligned to the span. Its first
/// non-zero byte holds the LZMA properties inverted (`!props`), which the kernel
/// reads back; mkfs writes `!0x5d` unless given custom lc/lp/pb (erofs-utils
/// 1.9). The substrate swaps that byte for LZMA1's leading `0x00`.
fn lzma_pcluster(span: &[u8], out: &mut [u8], dict_size: u32) -> Result<()> {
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
    microlzma_block_decode_into(stream, props, dict_size, out)
}
