//! The zstd decoder behind [`crate::decode`], [`crate::decode_into`] and
//! [`crate::decode_stream`]: ruzstd by default, zrip with the opt-in
//! `codec-zstd-zrip` feature. One choke point, so the two decoders sit behind
//! the same three functions and the rest of the crate doesn't know which it
//! has. Where they differ for the same bytes, the difference is listed in the
//! README and on [`crate::Codec::Zstd`].

use alloc::vec::Vec;

use crate::error::Result;

pub(crate) use imp::{block_into, block_to_vec, frame_into_vec};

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

    /// Decode the first frame of `input` into a fresh buffer of `expected_len`
    /// bytes, stopping at that many (a longer frame is cut, not an error).
    pub(crate) fn block_to_vec(input: &[u8], expected_len: usize) -> Result<Vec<u8>> {
        let mut dec = ruzstd::decoding::StreamingDecoder::new(input)
            .map_err(|_| FoldError::Decompress("zstd frame init failed"))?;
        let mut out = alloc::vec![0u8; expected_len];
        let mut filled = 0;
        while filled < expected_len {
            let n = dec
                .read(&mut out[filled..])
                .map_err(|_| FoldError::Decompress("zstd read failed"))?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        out.truncate(filled);
        Ok(out)
    }

    /// Decode the first frame of `input` into `out`; a frame that doesn't fit is
    /// [`FoldError::FileTooLarge`]. Returns the bytes written.
    pub(crate) fn block_into(input: &[u8], out: &mut [u8]) -> Result<usize> {
        let mut dec = ruzstd::decoding::StreamingDecoder::new(input)
            .map_err(|_| FoldError::Decompress("zstd frame init failed"))?;
        let mut filled = 0;
        while let Some(room) = out.get_mut(filled..).filter(|room| !room.is_empty()) {
            let n = dec
                .read(room)
                .map_err(|_| FoldError::Decompress("zstd read failed"))?;
            if n == 0 {
                return Ok(filled);
            }
            filled += n;
        }
        // The buffer is full. One more byte from the frame means it was too small.
        let mut probe = [0u8; 1];
        match dec.read(&mut probe) {
            Ok(0) => Ok(filled),
            Ok(_) => Err(output_too_small(out.len())),
            Err(_) => Err(FoldError::Decompress("zstd read failed")),
        }
    }

    /// Decode the first frame at the start of `input`, appending to `out` without
    /// letting it pass `max_out`. Returns how many input bytes the frame took.
    pub(crate) fn frame_into_vec(input: &[u8], out: &mut Vec<u8>, max_out: usize) -> Result<usize> {
        let mut rest = input;
        let mut dec = ruzstd::decoding::StreamingDecoder::new(&mut rest)
            .map_err(|_| FoldError::Decompress("zstd frame init failed"))?;
        let mut frame = Vec::new();
        let mut chunk = alloc::vec![0u8; CHUNK];
        loop {
            let n = dec
                .read(&mut chunk)
                .map_err(|_| FoldError::Decompress("zstd read failed"))?;
            if n == 0 {
                break;
            }
            push_capped(&mut frame, &chunk[..n], max_out - out.len())?;
        }
        drop(dec);
        push_capped(out, &frame, max_out)?;
        Ok(input.len() - rest.len())
    }
}

#[cfg(feature = "codec-zstd-zrip")]
mod imp {
    use zrip::DecompressError;

    use super::{Result, Vec};
    use crate::codec::output_too_small;
    use crate::error::FoldError;

    /// The first real frame of `input`: zrip skips skippable frames before it,
    /// and sizes it so trailing bytes after the frame are ignored, as ruzstd
    /// ignores them.
    fn first_frame(input: &[u8]) -> Result<&[u8]> {
        let mut rest = input;
        loop {
            let size = zrip::frame::find_frame_compressed_size(rest)
                .map_err(|_| FoldError::Decompress("zstd frame init failed"))?;
            let (frame, after) = rest.split_at_checked(size).unwrap_or_default();
            // A skippable frame's magic is 0x184D2A50 to 0x184D2A5F.
            let skippable = matches!(
                frame.first_chunk::<4>(),
                Some(&[first, 0x2a, 0x4d, 0x18]) if first & 0xf0 == 0x50
            );
            if !skippable {
                return Ok(frame);
            }
            rest = after;
        }
    }

    /// Decode the first frame of `input` into `out`; a frame that doesn't fit is
    /// [`FoldError::FileTooLarge`]. Returns the bytes written. No allocation.
    pub(crate) fn block_into(input: &[u8], out: &mut [u8]) -> Result<usize> {
        zrip::decompress_to_slice(first_frame(input)?, out).map_err(|e| match e {
            DecompressError::OutputTooSmall => output_too_small(out.len()),
            _ => FoldError::Decompress("zstd read failed"),
        })
    }

    /// Decode the first frame of `input` into a fresh buffer of `expected_len`
    /// bytes. A frame longer than that is [`FoldError::FileTooLarge`], where
    /// ruzstd would cut it at `expected_len` without a word.
    pub(crate) fn block_to_vec(input: &[u8], expected_len: usize) -> Result<Vec<u8>> {
        let mut out = alloc::vec![0u8; expected_len];
        let n = block_into(input, &mut out)?;
        out.truncate(n);
        Ok(out)
    }

    /// Decode the first frame at the start of `input`, appending to `out` without
    /// letting it pass `max_out`. Returns how many input bytes the frame took.
    pub(crate) fn frame_into_vec(input: &[u8], out: &mut Vec<u8>, max_out: usize) -> Result<usize> {
        let room = max_out.saturating_sub(out.len());
        zrip::decompress_frame_into(input, out, room)
            .map(|done| done.consumed)
            .map_err(|e| match e {
                DecompressError::OutputTooSmall => FoldError::FileTooLarge {
                    size: max_out as u64 + 1,
                    max: max_out as u64,
                },
                DecompressError::InputExhausted => FoldError::Corrupt("zstd_truncated"),
                _ => FoldError::Decompress("zstd read failed"),
            })
    }
}
