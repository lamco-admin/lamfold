//! Every xz, `.lzma` and MicroLZMA decoder entry point, behind one choke point
//! for the dictionary cap.
//!
//! These drive lzma-rust2's sans-I/O decoders (`XzStream`, `LzmaStream`)
//! instead of its `Read` adapters for two reasons. The `Read` trait that
//! lzma-rust2 re-exports is its own under `no_std` and `std::io::Read` behind
//! a private `use` when any crate in the build turns on its `std` feature, so
//! naming it breaks the build in one mode or the other. And the sans-I/O
//! decoders report exactly how much input they used, which `decode_stream`
//! must return.

use alloc::boxed::Box;
use alloc::vec::Vec;

use lzma_rust2::{Action, LzmaStream, Status, StreamResult, XzStream};

use crate::dict_limit::{check_dict, lzma_alone_mem_limit_kib, xz_mem_limit_kib};
use crate::error::{FoldError, Result};
use crate::read_cap::checked_block_len;
use crate::stream::{push_capped, CHUNK};

const OVER_LIMIT: FoldError = FoldError::Decompress("lzma dictionary over the limit");

/// One decoder of any of the three formats.
enum Decoder {
    Xz(Box<XzStream>),
    Lzma(Box<LzmaStream>),
}

impl Decoder {
    fn process(&mut self, input: &[u8], output: &mut [u8]) -> lzma_rust2::Result<StreamResult> {
        // `Finish`: The caller passes every input byte it has, so a stream
        // that ends early is truncated, not waiting for more.
        match self {
            Decoder::Xz(d) => d.process(input, output, Action::Finish),
            Decoder::Lzma(d) => d.process(input, output, Action::Finish),
        }
    }

    /// [`Decoder::process`] for a caller that stops where its buffer ends and
    /// doesn't treat running out of input as the stream being cut short: With
    /// `Run` the decoder reports what it could produce, where `Finish` turns
    /// the missing input into an error.
    fn process_prefix(
        &mut self,
        input: &[u8],
        output: &mut [u8],
    ) -> lzma_rust2::Result<StreamResult> {
        match self {
            Decoder::Xz(d) => d.process(input, output, Action::Run),
            Decoder::Lzma(d) => d.process(input, output, Action::Run),
        }
    }

    /// The error to report for a failed `process`: The dictionary limit if the
    /// decoder had read a header that needs more memory than the limit allows,
    /// else `failed`.
    fn failure(&self, mem_limit_kib: u32, failed: FoldError) -> FoldError {
        let need = match self {
            Decoder::Xz(d) => d.memory_usage(),
            Decoder::Lzma(d) => d.memory_usage(),
        };
        if need.is_some_and(|need| need > mem_limit_kib) {
            OVER_LIMIT
        } else {
            failed
        }
    }

    /// Input bytes the decoder took that were past the end of its stream.
    fn unused_input(&self) -> usize {
        match self {
            Decoder::Xz(_) => 0,
            Decoder::Lzma(d) => d.unused_input().len(),
        }
    }
}

/// Decode one stream at the start of `input` into a buffer capped at `max_out`.
/// Returns the output and the input bytes the stream occupied.
fn decode_to_end(
    mut dec: Decoder,
    mem_limit_kib: u32,
    input: &[u8],
    max_out: usize,
    failed: fn() -> FoldError,
) -> Result<(Vec<u8>, usize)> {
    let mut out = Vec::new();
    let mut chunk = alloc::vec![0u8; CHUNK];
    let mut pos = 0;
    loop {
        let step = dec
            .process(&input[pos..], &mut chunk)
            .map_err(|_| dec.failure(mem_limit_kib, failed()))?;
        pos += step.bytes_consumed;
        push_capped(&mut out, &chunk[..step.bytes_produced], max_out)?;
        match step.status {
            Status::StreamEnd => return Ok((out, pos - dec.unused_input())),
            Status::Ok if step.bytes_consumed > 0 || step.bytes_produced > 0 => {}
            Status::Ok => return Err(failed()),
        }
    }
}

/// A whole `.xz` stream of unknown size, as an initramfs member.
pub(crate) fn xz_stream(
    input: &[u8],
    max_out: usize,
    max_dict_bytes: usize,
) -> Result<(Vec<u8>, usize)> {
    let mem_limit_kib = xz_mem_limit_kib(max_dict_bytes);
    decode_to_end(
        Decoder::Xz(Box::new(XzStream::new_mem_limit(false, mem_limit_kib))),
        mem_limit_kib,
        input,
        max_out,
        || FoldError::Decompress("xz read failed"),
    )
}

/// A legacy `.lzma` stream of unknown size.
pub(crate) fn lzma_alone_stream(
    input: &[u8],
    max_out: usize,
    max_dict_bytes: usize,
) -> Result<(Vec<u8>, usize)> {
    // The header's dictionary field is checked exactly, ahead of the decoder.
    crate::dict_limit::check_lzma_alone_dict(input, max_dict_bytes)?;
    let mem_limit_kib = lzma_alone_mem_limit_kib(max_dict_bytes);
    decode_to_end(
        Decoder::Lzma(Box::new(LzmaStream::new_mem_limit(mem_limit_kib, None))),
        mem_limit_kib,
        input,
        max_out,
        || FoldError::Corrupt("lzma_header"),
    )
}

/// Decode into `out` until it's full or the stream ends; returns how many
/// bytes were produced.
fn fill_exact(
    mut dec: Decoder,
    mem_limit_kib: u32,
    input: &[u8],
    out: &mut [u8],
    failed: fn() -> FoldError,
) -> Result<usize> {
    let mut pos = 0;
    let mut filled = 0;
    while filled < out.len() {
        let step = dec
            .process(&input[pos..], &mut out[filled..])
            .map_err(|_| dec.failure(mem_limit_kib, failed()))?;
        pos += step.bytes_consumed;
        filled += step.bytes_produced;
        match step.status {
            Status::StreamEnd => break,
            Status::Ok if step.bytes_consumed > 0 || step.bytes_produced > 0 => {}
            Status::Ok => break,
        }
    }
    Ok(filled)
}

/// One xz block of a filesystem: a stream whose output size the filesystem
/// recorded. Stops silently at `expected_len`, and returns a short vector when
/// the stream is short.
pub(crate) fn xz_block(
    input: &[u8],
    expected_len: usize,
    max_dict_bytes: usize,
) -> Result<Vec<u8>> {
    let _ = checked_block_len(expected_len as u64)?;
    let mem_limit_kib = xz_mem_limit_kib(max_dict_bytes);
    let mut out = alloc::vec![0u8; expected_len];
    let filled = fill_exact(
        Decoder::Xz(Box::new(XzStream::new_mem_limit(false, mem_limit_kib))),
        mem_limit_kib,
        input,
        &mut out,
        || FoldError::Decompress("xz read failed"),
    )?;
    out.truncate(filled);
    Ok(out)
}

/// A raw LZMA1 stream with no header and a known output size (EROFS
/// MicroLZMA). `window` is the dictionary the decoder will use.
pub(crate) fn lzma_raw_block(
    stream: &[u8],
    props: u8,
    window: u32,
    expected_len: usize,
    max_dict_bytes: usize,
) -> Result<Vec<u8>> {
    check_dict(window, max_dict_bytes)?;
    let mem_limit_kib = lzma_alone_mem_limit_kib(max_dict_bytes);
    let dec = LzmaStream::new_with_props(expected_len as u64, props, window, None)
        .map_err(|_| FoldError::Decompress("erofs microlzma: init"))?;
    let mut out = alloc::vec![0u8; expected_len];
    let filled = fill_exact(
        Decoder::Lzma(Box::new(dec)),
        mem_limit_kib,
        stream,
        &mut out,
        || FoldError::Decompress("erofs microlzma: read"),
    )?;
    if filled != expected_len {
        return Err(FoldError::Decompress("erofs microlzma: short output"));
    }
    Ok(out)
}

/// [`xz_block`] into the caller's buffer. Unlike `xz_block` it doesn't stop
/// quietly when the stream has more: One more byte of output, found by
/// decoding on into a one-byte probe, is [`output_too_small`].
pub(crate) fn xz_block_into(input: &[u8], out: &mut [u8], max_dict_bytes: usize) -> Result<usize> {
    let mem_limit_kib = xz_mem_limit_kib(max_dict_bytes);
    let mut dec = Decoder::Xz(Box::new(XzStream::new_mem_limit(false, mem_limit_kib)));
    let capacity = out.len();
    let mut probe = [0u8; 1];
    let mut pos = 0;
    let mut filled = 0;
    loop {
        let full = filled == capacity;
        let dst = out.get_mut(filled..).filter(|room| !room.is_empty());
        let step = match dst {
            Some(room) => dec.process(input.get(pos..).unwrap_or_default(), room),
            None => dec.process(input.get(pos..).unwrap_or_default(), &mut probe),
        }
        .map_err(|_| dec.failure(mem_limit_kib, FoldError::Decompress("xz read failed")))?;
        pos += step.bytes_consumed;
        if full && step.bytes_produced > 0 {
            return Err(crate::codec::output_too_small(capacity));
        }
        filled += step.bytes_produced;
        match step.status {
            Status::StreamEnd => return Ok(filled),
            Status::Ok if step.bytes_consumed > 0 || step.bytes_produced > 0 => {}
            Status::Ok => return Ok(filled),
        }
    }
}

/// A raw LZMA1 stream that decodes to more than `out` holds: Fills `out` with
/// the stream's first bytes and stops there. The stream's size is declared
/// unknown, so its end isn't checked against `out.len()`, which is what a
/// partial decode needs (erofs-utils and the kernel do the same for a pcluster
/// that another file shares and reads only the start of).
pub(crate) fn lzma_raw_prefix_into(
    stream: &[u8],
    props: u8,
    window: u32,
    out: &mut [u8],
    max_dict_bytes: usize,
) -> Result<()> {
    check_dict(window, max_dict_bytes)?;
    let mem_limit_kib = lzma_alone_mem_limit_kib(max_dict_bytes);
    let dec = LzmaStream::new_with_props(u64::MAX, props, window, None)
        .map_err(|_| FoldError::Decompress("erofs microlzma: init"))?;
    let mut dec = Decoder::Lzma(Box::new(dec));
    let (mut pos, mut filled) = (0, 0);
    while filled < out.len() {
        let step = dec
            .process_prefix(
                stream.get(pos..).unwrap_or_default(),
                out.get_mut(filled..).unwrap_or_default(),
            )
            .map_err(|_| {
                dec.failure(
                    mem_limit_kib,
                    FoldError::Decompress("erofs microlzma: read"),
                )
            })?;
        pos += step.bytes_consumed;
        filled += step.bytes_produced;
        if step.status == Status::StreamEnd
            || (step.bytes_consumed == 0 && step.bytes_produced == 0)
        {
            break;
        }
    }
    if filled != out.len() {
        return Err(FoldError::Decompress("erofs microlzma: short output"));
    }
    Ok(())
}

/// [`lzma_raw_block`] into the caller's buffer, which must be filled exactly.
pub(crate) fn lzma_raw_block_into(
    stream: &[u8],
    props: u8,
    window: u32,
    out: &mut [u8],
    max_dict_bytes: usize,
) -> Result<()> {
    check_dict(window, max_dict_bytes)?;
    let mem_limit_kib = lzma_alone_mem_limit_kib(max_dict_bytes);
    let dec = LzmaStream::new_with_props(out.len() as u64, props, window, None)
        .map_err(|_| FoldError::Decompress("erofs microlzma: init"))?;
    let filled = fill_exact(
        Decoder::Lzma(Box::new(dec)),
        mem_limit_kib,
        stream,
        out,
        || FoldError::Decompress("erofs microlzma: read"),
    )?;
    if filled != out.len() {
        return Err(FoldError::Decompress("erofs microlzma: short output"));
    }
    Ok(())
}
