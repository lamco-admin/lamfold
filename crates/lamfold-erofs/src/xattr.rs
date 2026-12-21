//! The two extended attributes that say a regular file's data isn't in the image.
//!
//! composefs (and overlayfs metadata-only copy-up) writes a regular file as an
//! inode of the right size with no data blocks, marks it with
//! `trusted.overlay.metacopy` (or `user.overlay.metacopy` when overlayfs runs
//! unprivileged), and names the content-addressed object that holds the bytes in
//! `trusted.overlay.redirect` (or `user.overlay.redirect`). Reading such a file
//! as the inode describes it gives zeros, so the reader looks for the marker.
//!
//! An xattr entry is `{ u8 name_len, u8 name_index, u16 value_size }` followed by
//! the name and the value, padded to 4 bytes. `name_index` selects a prefix
//! (1 `user.`, 4 `trusted.`) or, with bit 7 set, a long prefix from the table
//! the superblock points to. Inline entries follow a 12-byte header and a list of
//! shared-entry ids after the inode; shared entries live in a separate area.
//! Layouts from `erofs_fs.h` and `lib/xattr.c` in erofs-utils v1.9.4 (MIT and
//! `GPL-2.0+ OR MIT`, read under the MIT option); the overlay names from the
//! composefs format.

use alloc::vec::Vec;

use lamfold::{FoldError, Result};

use crate::pcluster::zeroed_buffer;

const INDEX_USER: u8 = 1;
const INDEX_TRUSTED: u8 = 4;
const LONG_PREFIX: u8 = 0x80;
const IBODY_HEADER: u64 = 12;
/// A redirect names an object path; `PATH_MAX` bounds it.
const MAX_REDIRECT_BYTES: u16 = 4096;
const OVERLAY_METACOPY: &[u8] = b"overlay.metacopy";
const OVERLAY_REDIRECT: &[u8] = b"overlay.redirect";

/// Where a regular file's data really is, when it isn't in the image.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ExternalData {
    /// The `overlay.redirect` value, usually the object's path inside the
    /// object store (`ab/cdef...`), as raw bytes. `None` when the file is marked
    /// metadata-only but names no object.
    pub redirect: Option<Vec<u8>>,
}

/// Where a volume keeps xattr data.
#[derive(Clone, Copy)]
pub(crate) struct XattrAreas {
    /// Byte offset of the shared xattr area (`xattr_blkaddr` times the block size).
    pub shared_base: u64,
    /// Byte offset of the long prefix table (`xattr_prefix_start` times 4).
    pub prefix_table: u64,
    pub prefix_count: u8,
}

/// The inline xattr area of one inode: `len` bytes at `off`, from the 12-byte
/// header to the end.
pub(crate) struct InlineXattrs {
    pub off: u64,
    pub len: u64,
}

/// Which of an inode's xattr areas a read is in, because they need not be in the
/// same place: The inline entries are where the inode is, the shared area is in
/// the metabox only with `COMPAT_SHARED_EA_IN_METABOX`, and the long prefix table
/// is wherever the volume keeps it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Area {
    Inline,
    Shared,
    Prefixes,
}

fn align4(n: u64) -> u64 {
    (n + 3) & !3
}

/// Look through an inode's xattrs for the metadata-only marker.
pub(crate) fn find_external_data<R: FnMut(Area, u64, &mut [u8]) -> Result<()>>(
    src: &mut R,
    areas: &XattrAreas,
    inline: &InlineXattrs,
) -> Result<Option<ExternalData>> {
    if inline.len < IBODY_HEADER {
        return Ok(None);
    }
    let mut header = [0u8; 12];
    src(Area::Inline, inline.off, &mut header)?;
    let shared_count = u64::from(header[4]);
    let ids_end = IBODY_HEADER + shared_count * 4;
    if ids_end > inline.len {
        return Err(FoldError::Corrupt("erofs: shared xattr ids past the area"));
    }
    let mut found = Found::default();
    for i in 0..shared_count {
        let mut id = [0u8; 4];
        src(Area::Inline, inline.off + IBODY_HEADER + i * 4, &mut id)?;
        let at = u64::from(u32::from_le_bytes(id))
            .checked_mul(4)
            .and_then(|x| x.checked_add(areas.shared_base))
            .ok_or(FoldError::Corrupt("erofs: shared xattr offset overflow"))?;
        scan_entry(src, areas, (Area::Shared, at), None, &mut found)?;
    }
    let end = inline.off + inline.len;
    let mut pos = inline.off + ids_end;
    while pos + 4 <= end {
        pos += scan_entry(src, areas, (Area::Inline, pos), Some(end), &mut found)?;
    }
    Ok(found.metacopy.then_some(ExternalData {
        redirect: found.redirect,
    }))
}

#[derive(Default)]
struct Found {
    metacopy: bool,
    redirect: Option<Vec<u8>>,
}

/// Read the entry at `pos`, record it if it's one of the two overlay markers,
/// and return its padded length.
fn scan_entry<R: FnMut(Area, u64, &mut [u8]) -> Result<()>>(
    src: &mut R,
    areas: &XattrAreas,
    (area, pos): (Area, u64),
    limit: Option<u64>,
    found: &mut Found,
) -> Result<u64> {
    let mut head = [0u8; 4];
    src(area, pos, &mut head)?;
    let name_len = u64::from(head[0]);
    let index = head[1];
    let value_size = u16::from_le_bytes([head[2], head[3]]);
    let entry_len = align4(4 + name_len + u64::from(value_size));
    if limit.is_some_and(|end| pos + entry_len > end) {
        return Err(FoldError::Corrupt("erofs: xattr entry past the area"));
    }
    // The overlay names are 16 bytes after their prefix; anything else can't match.
    let mut tail = [0u8; 40];
    let mut tail_len = 0usize;
    let base = if index & LONG_PREFIX != 0 {
        match read_long_prefix(src, areas, index & !LONG_PREFIX, &mut tail)? {
            Some((base, infix_len)) => {
                tail_len = infix_len;
                base
            }
            None => return Ok(entry_len),
        }
    } else {
        index
    };
    if !matches!(base, INDEX_USER | INDEX_TRUSTED) || tail_len + name_len as usize != 16 {
        return Ok(entry_len);
    }
    let name = tail
        .get_mut(tail_len..16)
        .ok_or(FoldError::Corrupt("erofs: xattr name"))?;
    src(area, pos + 4, name)?;
    let rest = tail.get(..16).unwrap_or(&[]);
    if rest == OVERLAY_METACOPY {
        found.metacopy = true;
    } else if rest == OVERLAY_REDIRECT && value_size <= MAX_REDIRECT_BYTES {
        let mut value = Vec::new();
        zeroed_buffer(&mut value, u64::from(value_size))?;
        src(area, pos + 4 + name_len, &mut value)?;
        found.redirect = Some(value);
    }
    Ok(entry_len)
}

/// Entry `idx` of the long prefix table: its base index, with its infix copied
/// to the front of `infix`. `None` when the infix is too long to be an overlay
/// prefix.
fn read_long_prefix<R: FnMut(Area, u64, &mut [u8]) -> Result<()>>(
    src: &mut R,
    areas: &XattrAreas,
    idx: u8,
    infix: &mut [u8],
) -> Result<Option<(u8, usize)>> {
    if idx >= areas.prefix_count {
        return Err(FoldError::Corrupt("erofs: xattr long prefix out of range"));
    }
    let mut pos = areas.prefix_table;
    for i in 0..=idx {
        pos = align4(pos);
        let mut len = [0u8; 2];
        src(Area::Prefixes, pos, &mut len)?;
        let len = u64::from(u16::from_le_bytes(len));
        if len == 0 || len > 256 {
            return Err(FoldError::Corrupt("erofs: xattr long prefix length"));
        }
        if i == idx {
            let mut base = [0u8; 1];
            src(Area::Prefixes, pos + 2, &mut base)?;
            let infix_len = (len - 1) as usize;
            if infix_len > 16 || infix_len > infix.len() {
                return Ok(None);
            }
            let dst = infix
                .get_mut(..infix_len)
                .ok_or(FoldError::Corrupt("erofs: xattr infix"))?;
            src(Area::Prefixes, pos + 3, dst)?;
            return Ok(Some((base[0], infix_len)));
        }
        pos += 2 + len;
    }
    Ok(None)
}
