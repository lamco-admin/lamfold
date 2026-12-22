//! Little-endian fields of the on-disk structures.

use lamfold::{FoldError, Result};

fn take<const N: usize>(b: &[u8], o: usize) -> Result<[u8; N]> {
    o.checked_add(N)
        .and_then(|end| b.get(o..end))
        .and_then(|s| s.try_into().ok())
        .ok_or(FoldError::Corrupt("squashfs: truncated field"))
}

pub(crate) fn le_u16(b: &[u8], o: usize) -> Result<u16> {
    take(b, o).map(u16::from_le_bytes)
}

pub(crate) fn le_u32(b: &[u8], o: usize) -> Result<u32> {
    take(b, o).map(u32::from_le_bytes)
}

pub(crate) fn le_u64(b: &[u8], o: usize) -> Result<u64> {
    take(b, o).map(u64::from_le_bytes)
}
