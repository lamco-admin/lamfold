//! The zstd decoder behind [`crate::decode`], [`crate::decode_into`] and
//! [`crate::decode_stream`]: ruzstd by default, zrip with the opt-in
//! `codec-zstd-zrip` feature. One choke point, so the two decoders sit behind
//! the same three functions and the rest of the crate doesn't know which it
//! has. Neither decoder sees the frame before [`crate::zstd_frame`] has read it,
//! and neither output is returned before the frame's content size and checksum
//! have been checked against it. Where the two decoders still differ for the
//! same bytes, the difference is listed in the README and on
//! [`crate::Codec::Zstd`].

use alloc::vec::Vec;

use crate::error::Result;

pub(crate) use imp::{block_into, block_to_vec, frame_into_vec, frame_len, DECODE_SLACK};

// With both features on, zrip decodes and ruzstd is built but unused.
#[cfg(all(feature = "codec-zstd", feature = "codec-zstd-zrip"))]
use ruzstd as _;

#[cfg(not(feature = "codec-zstd-zrip"))]
mod imp {
    use ruzstd::io::Read as _;

    use super::{Result, Vec};
    use crate::codec::output_too_small;
    use crate::error::FoldError;
    use crate::stream::{push_capped, CHUNK};
    use crate::zstd_frame::{first_frame, scan_frame, Verification};

    /// Room past a stream's size that the decoder asks of its output.
    pub(crate) const DECODE_SLACK: usize = 0;

    /// Decode the first frame of `input` into a fresh buffer of at most
    /// `expected_len` bytes. A frame that produces more is an error.
    pub(crate) fn block_to_vec(input: &[u8], expected_len: usize) -> Result<Vec<u8>> {
        // A declared size gives the buffer its exact length; a lie about it is
        // caught after the decode, when the produced size is compared.
        let (frame, _) = first_frame(input)?;
        let size = frame
            .content_size
            .and_then(|declared| usize::try_from(declared).ok())
            .map_or(expected_len, |declared| declared.min(expected_len));
        let mut out = alloc::vec![0u8; size];
        let n = block_into(input, &mut out)?;
        out.truncate(n);
        Ok(out)
    }

    /// Decode the first frame of `input` into `out`; a frame that doesn't fit is
    /// [`FoldError::FileTooLarge`]. Returns the bytes written.
    pub(crate) fn block_into(input: &[u8], out: &mut [u8]) -> Result<usize> {
        let (frame, bytes) = first_frame(input)?;
        if frame
            .content_size
            .is_some_and(|declared| declared > out.len() as u64)
        {
            return Err(output_too_small(out.len()));
        }
        let mut dec = ruzstd::decoding::StreamingDecoder::new(bytes)
            .map_err(|_| FoldError::Decompress("zstd frame init failed"))?;
        let mut check = Verification::new(&frame, true);
        let mut filled = 0;
        while let Some(room) = out.get_mut(filled..).filter(|room| !room.is_empty()) {
            let n = dec
                .read(room)
                .map_err(|_| FoldError::Decompress("zstd read failed"))?;
            if n == 0 {
                check.finish()?;
                return Ok(filled);
            }
            check.feed(room.get(..n).unwrap_or_default());
            filled += n;
        }
        // The buffer is full. One more byte from the frame means it was too small.
        let mut probe = [0u8; 1];
        match dec.read(&mut probe) {
            Ok(0) => {
                check.finish()?;
                Ok(filled)
            }
            Ok(_) => Err(output_too_small(out.len())),
            Err(_) => Err(FoldError::Decompress("zstd read failed")),
        }
    }

    /// The decoded size of the frame `bytes`, found by decoding it and keeping
    /// none of it. `None` for a frame that doesn't decode or passes `limit`.
    pub(crate) fn frame_len(bytes: &[u8], limit: usize) -> Option<usize> {
        let mut dec = ruzstd::decoding::StreamingDecoder::new(bytes).ok()?;
        let mut chunk = alloc::vec![0u8; CHUNK];
        let mut len = 0usize;
        while len <= limit {
            match dec.read(&mut chunk).ok()? {
                0 => return Some(len),
                n => len = len.checked_add(n)?,
            }
        }
        None
    }

    /// Decode the first frame at the start of `input`, appending to `out` without
    /// letting it pass `max_out`. Returns how many input bytes the frame took.
    /// After an error `out` holds bytes that haven't passed the frame's checks,
    /// so the caller drops it.
    pub(crate) fn frame_into_vec(input: &[u8], out: &mut Vec<u8>, max_out: usize) -> Result<usize> {
        let (frame, bytes) = scan_frame(input)?;
        let room = max_out.saturating_sub(out.len());
        if frame
            .content_size
            .is_some_and(|declared| declared > room as u64)
        {
            return Err(FoldError::FileTooLarge {
                size: max_out as u64 + 1,
                max: max_out as u64,
            });
        }
        let mut dec = ruzstd::decoding::StreamingDecoder::new(bytes)
            .map_err(|_| FoldError::Decompress("zstd frame init failed"))?;
        let mut check = Verification::new(&frame, true);
        let mut chunk = alloc::vec![0u8; CHUNK];
        loop {
            let n = dec
                .read(&mut chunk)
                .map_err(|_| FoldError::Decompress("zstd read failed"))?;
            if n == 0 {
                break;
            }
            let piece = chunk.get(..n).unwrap_or_default();
            check.feed(piece);
            push_capped(out, piece, max_out)?;
        }
        check.finish()?;
        Ok(bytes.len())
    }
}

#[cfg(feature = "codec-zstd-zrip")]
mod imp {
    use zrip::DecompressError;

    use super::{Result, Vec};
    use crate::codec::output_too_small;
    use crate::error::FoldError;
    use crate::zstd_frame::{first_frame, scan_frame, Verification};

    /// Room past a stream's size that the decoder asks of its output: Before
    /// each block it reserves a whole block and a 64-byte copy overrun.
    pub(crate) const DECODE_SLACK: usize = 128 * 1024 + 64;

    /// Decode the first frame of `input` into `out`; a frame that doesn't fit is
    /// [`FoldError::FileTooLarge`]. Returns the bytes written. No allocation.
    pub(crate) fn block_into(input: &[u8], out: &mut [u8]) -> Result<usize> {
        let (frame, bytes) = first_frame(input)?;
        if frame
            .content_size
            .is_some_and(|declared| declared > out.len() as u64)
        {
            return Err(output_too_small(out.len()));
        }
        let n = zrip::decompress_to_slice(bytes, out).map_err(|e| match e {
            DecompressError::OutputTooSmall => output_too_small(out.len()),
            _ => FoldError::Decompress("zstd read failed"),
        })?;
        let mut check = Verification::new(&frame, false);
        check.feed(out.get(..n).unwrap_or_default());
        check.finish()?;
        Ok(n)
    }

    /// Decode the first frame of `input` into a fresh buffer of at most
    /// `expected_len` bytes. A frame that produces more is an error.
    pub(crate) fn block_to_vec(input: &[u8], expected_len: usize) -> Result<Vec<u8>> {
        let (frame, _) = first_frame(input)?;
        let size = frame
            .content_size
            .and_then(|declared| usize::try_from(declared).ok())
            .map_or(expected_len, |declared| declared.min(expected_len));
        let mut out = alloc::vec![0u8; size];
        let n = block_into(input, &mut out)?;
        out.truncate(n);
        Ok(out)
    }

    /// zrip decodes a frame only into the buffer that keeps it, so a frame
    /// whose headers don't give its size isn't sized ahead.
    pub(crate) fn frame_len(_: &[u8], _: usize) -> Option<usize> {
        None
    }

    /// Decode the first frame at the start of `input`, appending to `out` without
    /// letting it pass `max_out`. Returns how many input bytes the frame took.
    pub(crate) fn frame_into_vec(input: &[u8], out: &mut Vec<u8>, max_out: usize) -> Result<usize> {
        let (frame, bytes) = scan_frame(input)?;
        let room = max_out.saturating_sub(out.len());
        if frame
            .content_size
            .is_some_and(|declared| declared > room as u64)
        {
            return Err(FoldError::FileTooLarge {
                size: max_out as u64 + 1,
                max: max_out as u64,
            });
        }
        let before = out.len();
        zrip::decompress_frame_into(bytes, out, room).map_err(|e| match e {
            DecompressError::OutputTooSmall => FoldError::FileTooLarge {
                size: max_out as u64 + 1,
                max: max_out as u64,
            },
            DecompressError::InputExhausted => FoldError::Corrupt("zstd_truncated"),
            _ => FoldError::Decompress("zstd read failed"),
        })?;
        let mut check = Verification::new(&frame, false);
        check.feed(out.get(before..).unwrap_or_default());
        check.finish()?;
        Ok(bytes.len())
    }
}
