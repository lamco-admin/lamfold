//! The zstd frame checks lamfold makes itself, above whichever decoder runs.
//!
//! ruzstd accepts frames that C zstd refuses: a content checksum that doesn't
//! match, a content size the frame doesn't produce, a set reserved bit. So the
//! frame is read here first, with bounded and checked code (RFC 8878, sections
//! 3.1.1 and 3.1.1.2 to 3.1.1.2.4): the header, then the block headers, which
//! give the frame's exact length without decoding anything. The decoder gets
//! exactly that many bytes, and after it finishes, [`Verification`] compares what
//! it produced with what the frame declared. The decoder is never
//! re-implemented. What only a decoder can see (an offset that points outside
//! the history, a Huffman or FSE table that doesn't add up) stays the decoder's
//! to refuse; the README lists it.

use crate::error::{FoldError, Result};
use crate::xxh64::Xxh64;

const FRAME_MAGIC: u32 = 0xFD2F_B528;
const SKIPPABLE_MAGIC_BASE: u32 = 0x184D_2A50;

/// The largest window a frame may declare, 128 MiB, which is C zstd's default
/// limit (`zstd -d` refuses a larger one without `--long` or `--memory`) and the
/// size ruzstd stops at. zrip takes up to 2 GiB; the frames that declare more
/// than this are refused whichever decoder is built in, so the two agree.
pub(crate) const MAX_WINDOW_BYTES: u64 = 1 << 27;

/// No block holds more than this, whatever the window.
const BLOCK_SIZE_CEILING: u64 = 128 * 1024;

/// One frame, read from its header and block headers.
pub(crate) struct Frame {
    /// Declared decoded size, when the header carries one.
    pub(crate) content_size: Option<u64>,
    /// The checksum stored after the last block, when the header asks for one.
    pub(crate) checksum: Option<u32>,
    /// The decoded size when the headers give it: The declared content size, or
    /// the sum of the blocks when none of them is compressed (a compressed
    /// block's header doesn't say what it holds). Never over what the blocks can
    /// hold.
    pub(crate) header_size: Option<u64>,
}

struct Reader<'a> {
    rest: &'a [u8],
    taken: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (head, tail) = self
            .rest
            .split_at_checked(n)
            .ok_or(FoldError::Corrupt("zstd_truncated"))?;
        self.rest = tail;
        self.taken += n;
        Ok(head)
    }

    fn le(&mut self, n: usize) -> Result<u64> {
        Ok(self
            .take(n)?
            .iter()
            .rev()
            .fold(0u64, |acc, &b| (acc << 8) | u64::from(b)))
    }
}

/// The size in bytes of the skippable frame at the start of `input`, if one is
/// there. Its magic is 0x184D2A50 to 0x184D2A5F, then a 4-byte size and that
/// many bytes nothing reads.
pub(crate) fn skippable_len(input: &[u8]) -> Result<Option<usize>> {
    let Some(magic) = input.first_chunk::<4>().map(|m| u32::from_le_bytes(*m)) else {
        return Ok(None);
    };
    if magic & 0xFFFF_FFF0 != SKIPPABLE_MAGIC_BASE {
        return Ok(None);
    }
    let mut r = Reader {
        rest: input,
        taken: 0,
    };
    r.take(4)?;
    let size = usize::try_from(r.le(4)?).map_err(|_| FoldError::Corrupt("zstd_truncated"))?;
    r.take(size)?;
    Ok(Some(r.taken))
}

/// Read the frame at the start of `input`: header, then block headers up to the
/// block marked last, then the checksum. Returns the frame and exactly its bytes.
pub(crate) fn scan_frame(input: &[u8]) -> Result<(Frame, &[u8])> {
    let mut r = Reader {
        rest: input,
        taken: 0,
    };
    if r.le(4)? != u64::from(FRAME_MAGIC) {
        return Err(FoldError::Corrupt("zstd_magic"));
    }
    let descriptor = r.le(1)?;
    // Bit 3 is reserved and must be zero; bit 4 is unused and ignored.
    if descriptor & 0x08 != 0 {
        return Err(FoldError::Corrupt("zstd_reserved_bit"));
    }
    let single_segment = descriptor & 0x20 != 0;
    let has_checksum = descriptor & 0x04 != 0;
    let window_byte = if single_segment { None } else { Some(r.le(1)?) };
    let dict_len = match descriptor & 3 {
        0 => 0,
        1 => 1,
        2 => 2,
        _ => 4,
    };
    if r.le(dict_len)? != 0 {
        return Err(FoldError::Unsupported("zstd_dictionary_required"));
    }
    let content_size = match (descriptor >> 6, single_segment) {
        (0, false) => None,
        (0, true) => Some(r.le(1)?),
        // A 2-byte size stores the value less 256.
        (1, _) => Some(r.le(2)? + 256),
        (2, _) => Some(r.le(4)?),
        _ => Some(r.le(8)?),
    };
    let window = match window_byte {
        Some(b) => {
            let base = 1u64 << (10 + (b >> 3));
            base + (base >> 3) * (b & 7)
        }
        None => content_size.unwrap_or(0),
    };
    if window > MAX_WINDOW_BYTES {
        return Err(FoldError::Decompress("zstd_window_too_large"));
    }
    let block_max = window.min(BLOCK_SIZE_CEILING);
    let mut output_bound = 0u64;
    let mut compressed = false;
    loop {
        let header = r.le(3)?;
        let size = header >> 3;
        // A raw or compressed block holds `size` bytes; an RLE block holds one
        // byte standing for `size`. All three are held to the block maximum.
        if size > block_max {
            return Err(FoldError::Corrupt("zstd_block_size"));
        }
        let block_type = (header >> 1) & 3;
        let stored = match block_type {
            0 | 2 => size,
            1 => 1,
            _ => return Err(FoldError::Corrupt("zstd_block_type")),
        };
        let body =
            r.take(usize::try_from(stored).map_err(|_| FoldError::Corrupt("zstd_block_size"))?)?;
        let produced = if block_type == 2 {
            check_sequences_header(body)?;
            compressed = true;
            block_max
        } else {
            size
        };
        output_bound = output_bound.saturating_add(produced);
        if header & 1 != 0 {
            break;
        }
    }
    let checksum = if has_checksum {
        Some(r.le(4)? as u32)
    } else {
        None
    };
    let frame = Frame {
        content_size,
        checksum,
        header_size: match content_size {
            Some(declared) => Some(declared.min(output_bound)),
            None => (!compressed).then_some(output_bound),
        },
    };
    let bytes = input
        .get(..r.taken)
        .ok_or(FoldError::Corrupt("zstd_truncated"))?;
    Ok((frame, bytes))
}

/// Walk a compressed block's literals section to its sequences header and check
/// the header's reserved bits and that a block with no sequences ends there.
/// Nothing is decoded: The literals header says how many bytes the section
/// holds, and the number of sequences is a 1 to 3 byte count in front of the
/// byte that says how each sequence table is coded.
fn check_sequences_header(block: &[u8]) -> Result<()> {
    let mut r = Reader {
        rest: block,
        taken: 0,
    };
    let first = r.le(1)?;
    let literals_type = first & 3;
    let size_format = (first >> 2) & 3;
    // Extra header bytes after the first, and where the stored size sits.
    let (more, shift_bits) = match (literals_type, size_format) {
        (0 | 1, 0 | 2) => (0, 0),
        (0 | 1, 1) => (1, 12),
        (0 | 1, _) => (2, 20),
        (_, 0 | 1) => (2, 10),
        (_, 2) => (3, 14),
        (_, _) => (4, 18),
    };
    let header = first | (r.le(more)? << 8);
    let stored = match literals_type {
        0 if more == 0 => first >> 3,
        0 => (header >> 4) & ((1 << shift_bits) - 1),
        1 => 1,
        // The stored size follows the regenerated size, each `shift_bits` wide.
        _ => (header >> (4 + shift_bits)) & ((1 << shift_bits) - 1),
    };
    r.take(usize::try_from(stored).map_err(|_| FoldError::Corrupt("zstd_literals_size"))?)?;
    let count = match r.le(1)? {
        0 => 0,
        n @ 1..=127 => n,
        n @ 128..=254 => ((n - 128) << 8) + r.le(1)?,
        _ => r.le(2)? + 0x7f00,
    };
    if count == 0 {
        return if r.rest.is_empty() {
            Ok(())
        } else {
            Err(FoldError::Corrupt("zstd_sequences_header"))
        };
    }
    // The low two bits of the table-modes byte are reserved and must be zero.
    if r.le(1)? & 3 != 0 {
        return Err(FoldError::Corrupt("zstd_reserved_bits"));
    }
    Ok(())
}

/// The first frame in `input` past any skippable frames before it, and exactly
/// its bytes. Input with no frame is an error.
pub(crate) fn first_frame(input: &[u8]) -> Result<(Frame, &[u8])> {
    let mut rest = input;
    while let Some(skip) = skippable_len(rest)? {
        rest = rest.get(skip..).unwrap_or_default();
    }
    scan_frame(rest)
}

/// What the decoder produced, compared with what the frame declared. Feed it
/// each piece of output as it is written (the hash runs over data still in
/// cache, one pass, no copy), then call [`Verification::finish`].
pub(crate) struct Verification {
    content_size: Option<u64>,
    checksum: Option<u32>,
    hash: Option<Xxh64>,
    produced: u64,
}

impl Verification {
    /// Compares the content size, and the content checksum too when `hash` is
    /// set. zrip verifies the checksum itself and refuses a mismatch before this
    /// runs (the tests hold it to that), so its caller leaves `hash` off rather
    /// than make a second pass over the output.
    pub(crate) fn new(frame: &Frame, hash: bool) -> Verification {
        Verification {
            content_size: frame.content_size,
            checksum: frame.checksum.filter(|_| hash),
            hash: frame.checksum.filter(|_| hash).map(|_| Xxh64::new()),
            produced: 0,
        }
    }

    pub(crate) fn feed(&mut self, output: &[u8]) {
        self.produced = self.produced.wrapping_add(output.len() as u64);
        if let Some(hash) = self.hash.as_mut() {
            hash.update(output);
        }
    }

    pub(crate) fn finish(self) -> Result<()> {
        if self.content_size.is_some_and(|size| size != self.produced) {
            return Err(FoldError::Corrupt("zstd_content_size"));
        }
        match (self.checksum, self.hash) {
            (Some(stored), Some(hash)) if stored != hash.finish_low32() => {
                Err(FoldError::Corrupt("zstd_checksum"))
            }
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Single segment, 4-byte content size 3, one raw last block "abc", checksum.
    const FRAME: [u8; 20] = [
        0x28, 0xb5, 0x2f, 0xfd, 0xa4, 3, 0, 0, 0, 0x19, 0, 0, b'a', b'b', b'c', 0, 0, 0, 0, 0,
    ];

    #[test]
    fn a_frame_is_read_to_its_last_byte() {
        let (frame, bytes) = scan_frame(&FRAME[..19]).unwrap();
        assert_eq!(bytes.len(), 19);
        assert_eq!(frame.content_size, Some(3));
        assert!(frame.checksum.is_some());
    }

    #[test]
    fn every_cut_of_a_frame_is_truncated_and_no_cut_reads_out_of_bounds() {
        for cut in 0..19 {
            let e = scan_frame(&FRAME[..cut]).err().unwrap();
            assert!(
                matches!(e, FoldError::Corrupt("zstd_truncated")),
                "{cut}: {e:?}"
            );
        }
    }

    #[test]
    fn bytes_after_a_frame_are_left_out_of_it() {
        let (_, bytes) = scan_frame(&FRAME).unwrap();
        assert_eq!(bytes.len(), 19);
    }

    #[test]
    fn skippable_frames_are_sized_and_bounded() {
        let skip = [0x5a, 0x2a, 0x4d, 0x18, 2, 0, 0, 0, 9, 9, 1];
        assert_eq!(skippable_len(&skip).unwrap(), Some(10));
        assert_eq!(skippable_len(&FRAME).unwrap(), None);
        assert_eq!(skippable_len(&[]).unwrap(), None);
        assert!(skippable_len(&skip[..9]).is_err());
        let huge = [0x50, 0x2a, 0x4d, 0x18, 0xff, 0xff, 0xff, 0xff];
        assert!(skippable_len(&huge).is_err());
    }

    #[test]
    fn the_first_frame_follows_skippable_frames() {
        let mut input = vec![0x50, 0x2a, 0x4d, 0x18, 1, 0, 0, 0, 7];
        input.extend_from_slice(&FRAME);
        let (_, bytes) = first_frame(&input).unwrap();
        assert_eq!(bytes, &FRAME[..19]);
        assert!(first_frame(&input[..9]).is_err());
    }

    #[test]
    fn a_wrong_size_or_checksum_is_caught_after_the_decode() {
        let (frame, _) = scan_frame(&FRAME).unwrap();
        let mut ok = Verification::new(&frame, false);
        ok.feed(b"abc");
        assert!(ok.finish().is_ok());
        let mut short = Verification::new(&frame, false);
        short.feed(b"ab");
        assert!(matches!(
            short.finish(),
            Err(FoldError::Corrupt("zstd_content_size"))
        ));
        let mut hashed = Verification::new(&frame, true);
        hashed.feed(b"abc");
        assert!(matches!(
            hashed.finish(),
            Err(FoldError::Corrupt("zstd_checksum"))
        ));
    }
}
