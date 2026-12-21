//! The shared decompression-codec registry (L2).
//!
//! One entry point — [`decode`] — for every compressor a read-only media format
//! uses, so each decoder is bound and optimized once and shared across the
//! flock (squashfs/erofs/zisofs/cramfs). Every codec is a permissive `no_std`
//! crate (see `the lamfold design spec` §3.1/§6); each is behind a cargo feature so a
//! bootloader build pulls only what its media needs.
//!
//! The registry decodes **deflate** (raw + zlib, `miniz_oxide`), **lz4** (block,
//! `lz4_flex`), **zstd** (`ruzstd`), **xz** (`lzma-rust2`) and **lzo**
//! (`lzokay`), each with round-trip fixtures.

use alloc::vec::Vec;

use crate::dict_limit::DEFAULT_MAX_LZMA_DICT_BYTES;
use crate::error::{FoldError, Result};
use crate::read_cap::checked_block_len;

/// The compressors a Family-A read-only format can use, matched to the crate
/// that decodes each (`the lamfold design spec` §5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Codec {
    /// Raw DEFLATE (no header) — erofs `deflate`.
    Deflate,
    /// zlib-wrapped DEFLATE — squashfs `gzip`, cramfs, zisofs.
    Zlib,
    /// LZ4 **block** format (size known from FS metadata) — squashfs/erofs lz4.
    Lz4,
    /// XZ / LZMA / MicroLZMA — squashfs `xz`, erofs lzma. (`lzma-rust2`)
    Xz,
    /// Zstandard — squashfs/erofs zstd. (`ruzstd`, or `zrip` with the experimental
    /// `codec-zstd-zrip` feature.) The first frame of the input is decoded,
    /// skippable frames before it are skipped, and bytes after it are ignored.
    /// lamfold reads the frame itself before the decoder does and checks its
    /// content checksum and content size afterwards, so a damaged frame is an
    /// error with either decoder. A frame that produces more than `expected_len`
    /// is an error. The README lists what no check above the decoder can see.
    Zstd,
    /// LZO — squashfs `lzo`. (`lzokay`)
    Lzo,
}

/// Decompress `input` into a fresh buffer. `expected_len` is the most the block
/// may decompress to, from the filesystem's metadata (and is required by the
/// size-less block codecs, lz4/lzo). For every codec, data longer than that is
/// an error, never a prefix, and shorter data comes back at its own length: A
/// frontend that recorded the exact size compares it with the result's. The size
/// is capped
/// via [`checked_block_len`] *before* any allocation — the decompression-bomb
/// guard. An xz stream may declare a dictionary of up to
/// [`DEFAULT_MAX_LZMA_DICT_BYTES`]; use [`decode_with_dict_limit`] to change
/// that.
pub fn decode(codec: Codec, input: &[u8], expected_len: usize) -> Result<Vec<u8>> {
    decode_with_dict_limit(codec, input, expected_len, DEFAULT_MAX_LZMA_DICT_BYTES)
}

/// [`decode`] with an explicit cap on the dictionary an xz stream may declare
/// ([`Codec::Xz`] only; the other codecs ignore it). A stream that declares a
/// dictionary over `max_dict_bytes` is refused as [`FoldError::Decompress`]
/// before the dictionary is allocated, whatever `expected_len` is.
pub fn decode_with_dict_limit(
    codec: Codec,
    input: &[u8],
    expected_len: usize,
    max_dict_bytes: usize,
) -> Result<Vec<u8>> {
    // Bomb guard: refuse an absurd declared output before allocating for it.
    let _ = checked_block_len(expected_len as u64)?;
    match codec {
        Codec::Deflate => inflate_raw(input, expected_len),
        Codec::Zlib => inflate_zlib(input, expected_len),
        Codec::Lz4 => lz4_block(input, expected_len),
        Codec::Xz => xz_decode(input, expected_len, max_dict_bytes),
        Codec::Zstd => zstd_decode(input, expected_len),
        Codec::Lzo => lzo_decode(input, expected_len),
    }
}

/// Decompress `input` into the caller's buffer and return how many bytes it
/// wrote. Nothing is allocated for the output, and `out` needs no zeroing, so a
/// frontend that decodes block after block reuses one buffer.
///
/// `out` must be at least as long as the decompressed data: A frontend passes a
/// slice of the size its metadata recorded for the block, or its largest
/// possible block. The data is written from `out[0]`, and `out[n..]` is left
/// unspecified (a decoder may use it as scratch), so read only `out[..n]`.
///
/// A buffer that's too small is an error, never a panic and never a silently
/// truncated block: The call returns [`FoldError::FileTooLarge`] with `max` set
/// to `out.len()` and `size` set to `out.len() + 1`, the least the data needs
/// (the true size isn't known without decoding on). This is the same error the
/// stream decoders give when output passes their cap. `out.len()` is held to
/// [`MAX_DECOMPRESSED_BLOCK_BYTES`](crate::MAX_DECOMPRESSED_BLOCK_BYTES) before
/// any work, as `expected_len` is for [`decode`], so a longer slice is
/// [`FoldError::FileTooLarge`] as well. Corrupt input is
/// [`FoldError::Decompress`]. An xz stream may declare a dictionary of up to
/// [`DEFAULT_MAX_LZMA_DICT_BYTES`]; [`decode_into_with_dict_limit`] changes that.
///
pub fn decode_into(codec: Codec, input: &[u8], out: &mut [u8]) -> Result<usize> {
    decode_into_with_dict_limit(codec, input, out, DEFAULT_MAX_LZMA_DICT_BYTES)
}

/// [`decode_into`] with an explicit cap on the dictionary an xz stream may
/// declare ([`Codec::Xz`] only), refused as [`FoldError::Decompress`] before the
/// dictionary is allocated.
pub fn decode_into_with_dict_limit(
    codec: Codec,
    input: &[u8],
    out: &mut [u8],
    max_dict_bytes: usize,
) -> Result<usize> {
    let _ = checked_block_len(out.len() as u64)?;
    match codec {
        Codec::Deflate => inflate_raw_into(input, out),
        Codec::Zlib => inflate_zlib_into(input, out),
        Codec::Lz4 => lz4_block_into(input, out),
        Codec::Xz => xz_into(input, out, max_dict_bytes),
        Codec::Zstd => zstd_into(input, out),
        Codec::Lzo => lzo_into(input, out),
    }
}

/// The error for output that doesn't fit the caller's buffer.
#[cfg(any(
    feature = "codec-deflate",
    feature = "codec-lz4",
    feature = "codec-zstd",
    feature = "codec-zstd-zrip",
    feature = "codec-xz",
    feature = "codec-lzo"
))]
pub(crate) fn output_too_small(capacity: usize) -> FoldError {
    FoldError::FileTooLarge {
        size: capacity as u64 + 1,
        max: capacity as u64,
    }
}

/// LZ4 **block** decode with an external dictionary — the prior decompressed
/// output that EROFS reaches into through its sliding window (`lz4_max_distance`,
/// ≤ 64 KiB). Unlike [`decode`], the dictionary is the bytes logically preceding
/// this pcluster's output, and the produced length is the pcluster's exact
/// decompressed size (`expected_len`). Used by `lamfold-erofs`'s compressed path.
#[cfg(feature = "codec-lz4")]
pub fn lz4_block_with_dict(input: &[u8], expected_len: usize, dict: &[u8]) -> Result<Vec<u8>> {
    // Same bomb guard as `decode`: bound the declared output before allocating.
    let _ = checked_block_len(expected_len as u64)?;
    let mut out = alloc::vec![0u8; expected_len];
    let n = lz4_flex::block::decompress_into_with_dict(input, &mut out, dict)
        .map_err(|_| FoldError::Decompress("erofs lz4 dict decompress failed"))?;
    if n != expected_len {
        return Err(FoldError::Decompress(
            "erofs lz4 dict decompress: short output",
        ));
    }
    Ok(out)
}

#[cfg(not(feature = "codec-lz4"))]
pub fn lz4_block_with_dict(_: &[u8], _: usize, _: &[u8]) -> Result<Vec<u8>> {
    Err(FoldError::Unsupported("codec-lz4 feature disabled"))
}

/// [`lz4_block_with_dict`] into the caller's buffer, whose length is the
/// pcluster's exact decompressed size. Fills all of `out`: Output that's shorter
/// is [`FoldError::Decompress`], and output that's longer is
/// [`FoldError::FileTooLarge`] (see [`decode_into`]). `out.len()` is held to
/// [`MAX_DECOMPRESSED_BLOCK_BYTES`](crate::MAX_DECOMPRESSED_BLOCK_BYTES).
#[cfg(feature = "codec-lz4")]
pub fn lz4_block_with_dict_into(input: &[u8], dict: &[u8], out: &mut [u8]) -> Result<()> {
    let _ = checked_block_len(out.len() as u64)?;
    let n = lz4_flex::block::decompress_into_with_dict(input, out, dict).map_err(|e| match e {
        lz4_flex::block::DecompressError::OutputTooSmall { .. } => output_too_small(out.len()),
        _ => FoldError::Decompress("erofs lz4 dict decompress failed"),
    })?;
    if n != out.len() {
        return Err(FoldError::Decompress(
            "erofs lz4 dict decompress: short output",
        ));
    }
    Ok(())
}

#[cfg(not(feature = "codec-lz4"))]
pub fn lz4_block_with_dict_into(_: &[u8], _: &[u8], _: &mut [u8]) -> Result<()> {
    Err(FoldError::Unsupported("codec-lz4 feature disabled"))
}

/// Decode an EROFS **MicroLZMA** pcluster — a raw LZMA1 range-coded stream with
/// no `.xz`/`.lzma` container, no 13-byte header, and no end-of-stream marker
/// (the decompressed length is known). [`decode`]`(Codec::Xz, ..)` is the wrong
/// path here: `XzReader` requires the `.xz` magic and rejects MicroLZMA.
///
/// `span` is the on-disk stream whose **first byte is the properties byte,
/// inverted**, in place of LZMA1's mandatory leading `0x00`; this swaps it for
/// `0x00` and feeds the rest verbatim. `props` is the LZMA properties byte and
/// has to equal `!span[0]`, or the call is [`FoldError::Decompress`]. mkfs
/// writes `0x5d` = lc3/lp0/pb2 unless told otherwise. `dict_size` is the volume's configured window; it is a
/// floor, not the literal window — on a barely-compressible multi-block pcluster
/// the encoder's match distances reach across the whole decompressed output, so
/// the window is widened to `max(dict_size, expected_len)` (a larger window never
/// breaks a stream that used shorter distances). Mirrors `lz4_block_with_dict`'s
/// role as the EROFS-specific escape hatch outside the uniform [`decode`] shape.
#[cfg(feature = "codec-xz")]
pub fn microlzma_block_decode(
    span: &[u8],
    props: u8,
    dict_size: u32,
    expected_len: usize,
) -> Result<Vec<u8>> {
    microlzma_block_decode_with_dict_limit(
        span,
        props,
        dict_size,
        expected_len,
        DEFAULT_MAX_LZMA_DICT_BYTES,
    )
}

/// [`microlzma_block_decode`] with an explicit cap on the window, which is
/// `max(dict_size, expected_len)`. A window over `max_dict_bytes` is refused as
/// [`FoldError::Decompress`] before it's allocated.
#[cfg(feature = "codec-xz")]
pub fn microlzma_block_decode_with_dict_limit(
    span: &[u8],
    props: u8,
    dict_size: u32,
    expected_len: usize,
    max_dict_bytes: usize,
) -> Result<Vec<u8>> {
    let _ = checked_block_len(expected_len as u64)?;
    let stream = microlzma_as_lzma1(span, props, 0)?;
    let window = core::cmp::max(dict_size, expected_len as u32);
    crate::lzma_decode::lzma_raw_block(&stream, props, window, expected_len, max_dict_bytes)
}

/// [`microlzma_block_decode`] into the caller's buffer, whose length is the
/// pcluster's exact decompressed size (the stream has no end marker, so the
/// length is what ends it). Fills all of `out`; a stream that runs short is
/// [`FoldError::Decompress`]. `out.len()` is held to
/// [`MAX_DECOMPRESSED_BLOCK_BYTES`](crate::MAX_DECOMPRESSED_BLOCK_BYTES).
#[cfg(feature = "codec-xz")]
pub fn microlzma_block_decode_into(
    span: &[u8],
    props: u8,
    dict_size: u32,
    out: &mut [u8],
) -> Result<()> {
    microlzma_block_decode_into_with_dict_limit(
        span,
        props,
        dict_size,
        out,
        DEFAULT_MAX_LZMA_DICT_BYTES,
    )
}

/// [`microlzma_block_decode_into`] with an explicit cap on the window, which is
/// `max(dict_size, out.len())`.
#[cfg(feature = "codec-xz")]
pub fn microlzma_block_decode_into_with_dict_limit(
    span: &[u8],
    props: u8,
    dict_size: u32,
    out: &mut [u8],
    max_dict_bytes: usize,
) -> Result<()> {
    let _ = checked_block_len(out.len() as u64)?;
    let stream = microlzma_as_lzma1(span, props, 0)?;
    let window = core::cmp::max(dict_size, out.len() as u32);
    crate::lzma_decode::lzma_raw_block_into(&stream, props, window, out, max_dict_bytes)
}

/// A MicroLZMA span as the raw LZMA1 stream the decoder reads: The span's first
/// byte holds the properties inverted where LZMA1 wants a 0x00. They have to be
/// the `props` the caller passed, because other properties decode the stream to
/// other bytes, not always with an error. `pad` zero bytes follow the span.
#[cfg(feature = "codec-xz")]
fn microlzma_as_lzma1(span: &[u8], props: u8, pad: usize) -> Result<Vec<u8>> {
    let (&inverted, body) = span
        .split_first()
        .ok_or(FoldError::Decompress("erofs microlzma: empty span"))?;
    if !inverted != props {
        return Err(FoldError::Decompress(
            "erofs microlzma: properties byte mismatch",
        ));
    }
    let mut stream = Vec::new();
    stream
        .try_reserve_exact(span.len() + pad)
        .map_err(|_| FoldError::Io("erofs microlzma: out of memory"))?;
    stream.push(0x00u8);
    stream.extend_from_slice(body);
    stream.resize(span.len() + pad, 0);
    Ok(stream)
}

/// [`microlzma_block_decode_into_with_dict_limit`] for a stream that decodes to
/// more than `out` holds: Fills `out` with the first `out.len()` bytes and
/// returns, without checking where the stream ends. A stream that ends sooner is
/// [`FoldError::Decompress`]. The window is `max(dict_size, out.len())`, held to
/// `max_dict_bytes`.
#[cfg(feature = "codec-xz")]
pub fn microlzma_block_decode_prefix_into_with_dict_limit(
    span: &[u8],
    props: u8,
    dict_size: u32,
    out: &mut [u8],
    max_dict_bytes: usize,
) -> Result<()> {
    let _ = checked_block_len(out.len() as u64)?;
    // The range decoder reads a few bytes ahead of the symbol it is on, so a
    // stream cut off at the span's end needs some past it for its last symbols;
    // zeros do, and nothing is decoded from them that the caller asked for.
    let stream = microlzma_as_lzma1(span, props, 16)?;
    let window = core::cmp::max(dict_size, out.len() as u32);
    crate::lzma_decode::lzma_raw_prefix_into(&stream, props, window, out, max_dict_bytes)
}

#[cfg(not(feature = "codec-xz"))]
pub fn microlzma_block_decode_prefix_into_with_dict_limit(
    _: &[u8],
    _: u8,
    _: u32,
    _: &mut [u8],
    _: usize,
) -> Result<()> {
    Err(FoldError::Unsupported("codec-xz feature disabled"))
}

#[cfg(not(feature = "codec-xz"))]
pub fn microlzma_block_decode_into(_: &[u8], _: u8, _: u32, _: &mut [u8]) -> Result<()> {
    Err(FoldError::Unsupported("codec-xz feature disabled"))
}

#[cfg(not(feature = "codec-xz"))]
pub fn microlzma_block_decode_into_with_dict_limit(
    _: &[u8],
    _: u8,
    _: u32,
    _: &mut [u8],
    _: usize,
) -> Result<()> {
    Err(FoldError::Unsupported("codec-xz feature disabled"))
}

#[cfg(not(feature = "codec-xz"))]
pub fn microlzma_block_decode(_: &[u8], _: u8, _: u32, _: usize) -> Result<Vec<u8>> {
    Err(FoldError::Unsupported("codec-xz feature disabled"))
}

#[cfg(not(feature = "codec-xz"))]
pub fn microlzma_block_decode_with_dict_limit(
    _: &[u8],
    _: u8,
    _: u32,
    _: usize,
    _: usize,
) -> Result<Vec<u8>> {
    Err(FoldError::Unsupported("codec-xz feature disabled"))
}

#[cfg(feature = "codec-deflate")]
fn inflate_zlib(input: &[u8], expected_len: usize) -> Result<Vec<u8>> {
    miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(input, expected_len)
        .map_err(|_| FoldError::Decompress("zlib inflate failed"))
}

#[cfg(feature = "codec-deflate")]
fn inflate_raw(input: &[u8], expected_len: usize) -> Result<Vec<u8>> {
    miniz_oxide::inflate::decompress_to_vec_with_limit(input, expected_len)
        .map_err(|_| FoldError::Decompress("raw inflate failed"))
}

#[cfg(not(feature = "codec-deflate"))]
fn inflate_zlib(_: &[u8], _: usize) -> Result<Vec<u8>> {
    Err(FoldError::Unsupported("codec-deflate feature disabled"))
}

#[cfg(not(feature = "codec-deflate"))]
fn inflate_raw(_: &[u8], _: usize) -> Result<Vec<u8>> {
    Err(FoldError::Unsupported("codec-deflate feature disabled"))
}

#[cfg(feature = "codec-lz4")]
fn lz4_block(input: &[u8], expected_len: usize) -> Result<Vec<u8>> {
    lz4_flex::block::decompress(input, expected_len)
        .map_err(|_| FoldError::Decompress("lz4 block decompress failed"))
}

#[cfg(not(feature = "codec-lz4"))]
fn lz4_block(_: &[u8], _: usize) -> Result<Vec<u8>> {
    Err(FoldError::Unsupported("codec-lz4 feature disabled"))
}

#[cfg(any(feature = "codec-zstd", feature = "codec-zstd-zrip"))]
fn zstd_decode(input: &[u8], expected_len: usize) -> Result<Vec<u8>> {
    crate::zstd_backend::block_to_vec(input, expected_len)
}

#[cfg(not(any(feature = "codec-zstd", feature = "codec-zstd-zrip")))]
fn zstd_decode(_: &[u8], _: usize) -> Result<Vec<u8>> {
    Err(FoldError::Unsupported("codec-zstd feature disabled"))
}

#[cfg(feature = "codec-xz")]
fn xz_decode(input: &[u8], expected_len: usize, max_dict_bytes: usize) -> Result<Vec<u8>> {
    crate::lzma_decode::xz_block(input, expected_len, max_dict_bytes)
}

#[cfg(not(feature = "codec-xz"))]
fn xz_decode(_: &[u8], _: usize, _: usize) -> Result<Vec<u8>> {
    Err(FoldError::Unsupported("codec-xz feature disabled"))
}

#[cfg(feature = "codec-lzo")]
fn lzo_decode(input: &[u8], expected_len: usize) -> Result<Vec<u8>> {
    // LZO stores no length, so the caller's `expected_len` (from FS metadata)
    // sizes the output buffer; lzokay writes into it and returns the real length.
    let mut out = alloc::vec![0u8; expected_len];
    let n = lzokay::decompress::decompress(input, &mut out)
        .map_err(|_| FoldError::Decompress("lzo decompress failed"))?;
    out.truncate(n);
    Ok(out)
}

#[cfg(not(feature = "codec-lzo"))]
fn lzo_decode(_: &[u8], _: usize) -> Result<Vec<u8>> {
    Err(FoldError::Unsupported("codec-lzo feature disabled"))
}

#[cfg(feature = "codec-deflate")]
fn inflate_zlib_into(input: &[u8], out: &mut [u8]) -> Result<usize> {
    inflate_into(input, out, true)
}

#[cfg(feature = "codec-deflate")]
fn inflate_raw_into(input: &[u8], out: &mut [u8]) -> Result<usize> {
    inflate_into(input, out, false)
}

#[cfg(feature = "codec-deflate")]
fn inflate_into(input: &[u8], out: &mut [u8], zlib_header: bool) -> Result<usize> {
    use miniz_oxide::inflate::TINFLStatus;
    let capacity = out.len();
    miniz_oxide::inflate::decompress_slice_iter_to_slice(
        out,
        core::iter::once(input),
        zlib_header,
        false,
    )
    .map_err(|status| match status {
        TINFLStatus::HasMoreOutput => output_too_small(capacity),
        _ if zlib_header => FoldError::Decompress("zlib inflate failed"),
        _ => FoldError::Decompress("raw inflate failed"),
    })
}

#[cfg(not(feature = "codec-deflate"))]
fn inflate_zlib_into(_: &[u8], _: &mut [u8]) -> Result<usize> {
    Err(FoldError::Unsupported("codec-deflate feature disabled"))
}

#[cfg(not(feature = "codec-deflate"))]
fn inflate_raw_into(_: &[u8], _: &mut [u8]) -> Result<usize> {
    Err(FoldError::Unsupported("codec-deflate feature disabled"))
}

#[cfg(feature = "codec-lz4")]
fn lz4_block_into(input: &[u8], out: &mut [u8]) -> Result<usize> {
    let capacity = out.len();
    lz4_flex::block::decompress_into(input, out).map_err(|e| match e {
        lz4_flex::block::DecompressError::OutputTooSmall { .. } => output_too_small(capacity),
        _ => FoldError::Decompress("lz4 block decompress failed"),
    })
}

#[cfg(not(feature = "codec-lz4"))]
fn lz4_block_into(_: &[u8], _: &mut [u8]) -> Result<usize> {
    Err(FoldError::Unsupported("codec-lz4 feature disabled"))
}

#[cfg(any(feature = "codec-zstd", feature = "codec-zstd-zrip"))]
fn zstd_into(input: &[u8], out: &mut [u8]) -> Result<usize> {
    crate::zstd_backend::block_into(input, out)
}

#[cfg(not(any(feature = "codec-zstd", feature = "codec-zstd-zrip")))]
fn zstd_into(_: &[u8], _: &mut [u8]) -> Result<usize> {
    Err(FoldError::Unsupported("codec-zstd feature disabled"))
}

#[cfg(feature = "codec-xz")]
fn xz_into(input: &[u8], out: &mut [u8], max_dict_bytes: usize) -> Result<usize> {
    crate::lzma_decode::xz_block_into(input, out, max_dict_bytes)
}

#[cfg(not(feature = "codec-xz"))]
fn xz_into(_: &[u8], _: &mut [u8], _: usize) -> Result<usize> {
    Err(FoldError::Unsupported("codec-xz feature disabled"))
}

#[cfg(feature = "codec-lzo")]
fn lzo_into(input: &[u8], out: &mut [u8]) -> Result<usize> {
    let capacity = out.len();
    lzokay::decompress::decompress(input, out).map_err(|e| match e {
        lzokay::Error::OutputOverrun => output_too_small(capacity),
        _ => FoldError::Decompress("lzo decompress failed"),
    })
}

#[cfg(not(feature = "codec-lzo"))]
fn lzo_into(_: &[u8], _: &mut [u8]) -> Result<usize> {
    Err(FoldError::Unsupported("codec-lzo feature disabled"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::read_cap::MAX_DECOMPRESSED_BLOCK_BYTES;

    #[cfg(feature = "codec-deflate")]
    #[test]
    fn zlib_roundtrip() {
        let data = b"the quick brown fox jumps over the lazy dog. ".repeat(200);
        let comp = miniz_oxide::deflate::compress_to_vec_zlib(&data, 6);
        let out = decode(Codec::Zlib, &comp, data.len()).unwrap();
        assert_eq!(out, data);
    }

    #[cfg(feature = "codec-deflate")]
    #[test]
    fn raw_deflate_roundtrip() {
        let data = b"raw deflate payload ".repeat(150);
        let comp = miniz_oxide::deflate::compress_to_vec(&data, 6);
        let out = decode(Codec::Deflate, &comp, data.len()).unwrap();
        assert_eq!(out, data);
    }

    #[cfg(feature = "codec-lz4")]
    #[test]
    fn lz4_block_roundtrip() {
        let data = b"lz4 block format payload, repeated. ".repeat(120);
        let comp = lz4_flex::block::compress(&data);
        let out = decode(Codec::Lz4, &comp, data.len()).unwrap();
        assert_eq!(out, data);
    }

    #[cfg(feature = "codec-zstd")]
    #[test]
    fn zstd_roundtrip() {
        let data = b"zstd payload that should round-trip cleanly. ".repeat(100);
        let comp = ruzstd::encoding::compress_to_vec(
            &data[..],
            ruzstd::encoding::CompressionLevel::Fastest,
        );
        let out = decode(Codec::Zstd, &comp, data.len()).unwrap();
        assert_eq!(out, data);
    }

    #[cfg(feature = "codec-lzo")]
    #[test]
    fn lzo_roundtrip() {
        let data = b"lzo payload repeated for compressibility. ".repeat(90);
        let comp = lzokay::compress::compress(&data).unwrap();
        let out = decode(Codec::Lzo, &comp, data.len()).unwrap();
        assert_eq!(out, data);
    }

    #[cfg(feature = "codec-xz")]
    #[test]
    fn xz_fixture_decodes() {
        // A real `.xz` stream produced by `xz -6` (system tool); the substrate
        // decodes it via XzReader. Plaintext is the repeated phrase below.
        const XZ_FIXTURE: &[u8] = &[
            0xfd, 0x37, 0x7a, 0x58, 0x5a, 0x00, 0x00, 0x04, 0xe6, 0xd6, 0xb4, 0x46, 0x04, 0xc0,
            0x40, 0xb2, 0x02, 0x21, 0x01, 0x16, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0xdb, 0x98, 0x31, 0xa1, 0xe0, 0x01, 0x31, 0x00, 0x38, 0x5d, 0x00, 0x2a, 0x1a, 0x08,
            0xa2, 0x02, 0xfb, 0xd2, 0xa4, 0xb1, 0x5a, 0xb1, 0x82, 0x1c, 0x0d, 0xd8, 0x01, 0xe7,
            0x98, 0xd2, 0x14, 0x7e, 0x5c, 0x59, 0x15, 0xdf, 0x26, 0x1e, 0x76, 0xab, 0xd2, 0xa6,
            0x0b, 0x13, 0x2a, 0x61, 0x94, 0x3b, 0xa8, 0x28, 0xab, 0x00, 0x72, 0x1b, 0x5b, 0x80,
            0x31, 0xfa, 0xbd, 0x77, 0x99, 0x75, 0x87, 0xf0, 0x91, 0x00, 0x00, 0x00, 0x2a, 0x71,
            0x2f, 0xcc, 0xc0, 0xdb, 0x5c, 0x41, 0x00, 0x01, 0x5c, 0xb2, 0x02, 0x00, 0x00, 0x00,
            0xae, 0x8f, 0x17, 0x78, 0xb1, 0xc4, 0x67, 0xfb, 0x02, 0x00, 0x00, 0x00, 0x00, 0x04,
            0x59, 0x5a,
        ];
        let expected = "The lamfold xz codec round-trips through XzReader. ".repeat(6);
        let out = decode(Codec::Xz, XZ_FIXTURE, expected.len()).unwrap();
        assert_eq!(out, expected.as_bytes());
    }

    #[test]
    fn garbage_input_never_panics() {
        // Hostile input must return (Ok or Err) without panicking — for every
        // codec, whether its feature is on (real decode) or off (Unsupported).
        let garbage = [0xFFu8, 0x00, 0x13, 0x37, 0x42, 0x99, 0x01, 0x80];
        for c in [
            Codec::Deflate,
            Codec::Zlib,
            Codec::Lz4,
            Codec::Xz,
            Codec::Zstd,
            Codec::Lzo,
        ] {
            let _ = decode(c, &garbage, 64);
        }
    }

    #[test]
    fn declared_output_over_block_cap_is_rejected_before_work() {
        // Independent of which codec features are on: the bomb guard fires first.
        let e = decode(
            Codec::Zlib,
            &[0u8; 8],
            (MAX_DECOMPRESSED_BLOCK_BYTES + 1) as usize,
        );
        assert!(matches!(e, Err(FoldError::FileTooLarge { .. })));
    }
}
