//! Extra devices: the device table in the superblock's block, and the sources a
//! caller supplies for them.
//!
//! The layout (`struct erofs_deviceslot`) is from the MIT `erofs_fs.h`; how a
//! chunk or a data address picks a device follows erofs-utils' `lib/data.c`
//! (`erofs_map_dev`) and `lib/super.c` (`erofs_init_devices`), read under their
//! MIT option. See the NOTICE and `docs/DEVICES.md`.

use alloc::vec::Vec;

use lamfold::{BlockSource, FoldError, Result};

/// `sizeof(struct erofs_deviceslot)`.
pub(crate) const SLOT_SIZE: u64 = 128;
const TAG_LEN: usize = 64;

/// One extra device as the volume's table describes it, and the source the
/// caller attached for it, if any.
pub(crate) struct ExtraDevice<S> {
    pub tag: [u8; TAG_LEN],
    /// Size in bytes, `blocks * block size`; 0 when the table says 0 (unknown).
    pub len: u64,
    /// Where the device starts in the unified address space, in bytes; 0 means
    /// the device takes no part in the unified space (its chunks name it by id).
    pub start: u64,
    pub blocks: u64,
    pub uniaddr: u64,
    pub src: Option<S>,
}

/// What the volume's device table says about one extra device. A device is
/// identified by its `device_id`, 1 to [`Erofs::extra_device_count`]: the number
/// a chunk index carries, with the main device being 0.
///
/// [`Erofs::extra_device_count`]: crate::Erofs::extra_device_count
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct DeviceInfo {
    pub device_id: u16,
    /// The 64-byte tag, zero padded. mkfs puts the device's digest or name here;
    /// see [`DeviceInfo::tag`].
    pub tag_bytes: [u8; 64],
    /// Blocks the device holds, as the table declares them. A source attached for
    /// the device must be at least this long.
    pub blocks: u64,
    /// The device's first block in the unified address space (the main device's
    /// blocks come first), or 0 if it has none.
    pub unified_start_block: u64,
    /// Whether a source is attached. A file whose data is on a device that isn't
    /// attached fails to read with `Unsupported`; it never reads as zeros.
    pub attached: bool,
}

impl DeviceInfo {
    /// The tag up to its first NUL byte.
    #[must_use]
    pub fn tag(&self) -> &[u8] {
        let end = self
            .tag_bytes
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(self.tag_bytes.len());
        self.tag_bytes.get(..end).unwrap_or(&[])
    }
}

/// Read the `count` slots at `table_off` of the main device.
pub(crate) fn read_device_table<S: BlockSource>(
    src: &mut S,
    table_off: u64,
    count: usize,
    bits48: bool,
    block_size: u64,
) -> Result<Vec<ExtraDevice<S>>> {
    let table_bytes = SLOT_SIZE
        .checked_mul(count as u64)
        .and_then(|n| n.checked_add(table_off))
        .ok_or(FoldError::Corrupt("erofs: device table out of range"))?;
    if table_bytes > src.len() {
        return Err(FoldError::Corrupt("erofs: device table past the image"));
    }
    let mut devices = Vec::new();
    devices
        .try_reserve_exact(count)
        .map_err(|_| FoldError::Io("erofs: out of memory"))?;
    let mut pos = table_off;
    for _ in 0..count {
        let mut slot = [0u8; 80];
        src.read_at(pos, &mut slot)?;
        let mut tag = [0u8; TAG_LEN];
        tag.copy_from_slice(&slot[..TAG_LEN]);
        let word =
            |at: usize| u32::from_le_bytes([slot[at], slot[at + 1], slot[at + 2], slot[at + 3]]);
        let half = |at: usize| u64::from(u16::from_le_bytes([slot[at], slot[at + 1]]));
        // The high halves exist only with the 48-bit layout; before it they are
        // part of the reserved area, which mkfs zeroes but nothing promises.
        let blocks = u64::from(word(64)) | if bits48 { half(72) << 32 } else { 0 };
        let uniaddr = u64::from(word(68)) | if bits48 { half(74) << 32 } else { 0 };
        let overflow = FoldError::Corrupt("erofs: device size out of range");
        let len = blocks.checked_mul(block_size).ok_or(overflow)?;
        let start = uniaddr
            .checked_mul(block_size)
            .ok_or(FoldError::Corrupt("erofs: device start out of range"))?;
        devices.push(ExtraDevice {
            tag,
            len,
            start,
            blocks,
            uniaddr,
            src: None,
        });
        pos += SLOT_SIZE;
    }
    Ok(devices)
}

/// The mask erofs-utils applies to a chunk index's device id:
/// `roundup_pow_of_two(extra_devices + 1) - 1`.
pub(crate) fn device_id_mask(extra_devices: usize) -> u16 {
    if extra_devices == 0 {
        return 0;
    }
    let next = (extra_devices as u32 + 1).next_power_of_two();
    // At most 65536 - 1.
    u16::try_from(next - 1).unwrap_or(u16::MAX)
}
