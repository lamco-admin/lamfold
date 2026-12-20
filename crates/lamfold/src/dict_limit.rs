//! The cap on the dictionary an LZMA-family stream may declare.
//!
//! An LZMA header names its own dictionary size, up to 4 GiB, in a handful of
//! bytes. The cap is a property of the stream format, so it's configured on its
//! own and is never derived from how much output the caller will accept.

/// The default cap on a declared LZMA dictionary: 64 MiB.
///
/// This is the dictionary of the highest preset of the tools that write these
/// formats, so every stream they produce at a preset is accepted:
///
/// * `xz -9` and `xz --format=lzma -9` write 64 MiB (xz(1), "Compression
///   presets"; presets 0 to 9 write 256 KiB, 1, 2, 4, 4, 8, 8, 16, 32 and
///   64 MiB).
/// * The Linux build's initramfs compressor runs `lzma -9`
///   (`scripts/Makefile.lib`, `cmd_lzma`), so a kernel-built initramfs
///   declares 64 MiB. It runs `xz --check=crc32 --lzma2=dict=1MiB` for xz
///   (`cmd_xzmisc`).
/// * `mksquashfs -comp xz` writes at most the block size, 1 MiB at the most
///   (the kernel's `fs/squashfs/xz_wrapper.c` takes any `2^n` or `2^n + 2^(n-1)`
///   and defaults to the block size), and `mkfs.erofs -zlzma` writes at most
///   8 MiB (`Z_EROFS_LZMA_MAX_DICT_SIZE` in the kernel's `fs/erofs/erofs_fs.h`,
///   with 4096 as the least).
///
/// A stream that declares more, which takes an explicit
/// `xz --lzma2=dict=128MiB` or the like, is refused unless the caller raises
/// the cap with the `_with_dict_limit` entry points.
pub const DEFAULT_MAX_LZMA_DICT_BYTES: usize = 64 << 20;

/// The 13-byte `.lzma` header: properties, then the dictionary size as a
/// little-endian `u32`, then the uncompressed size.
#[cfg(feature = "codec-xz")]
pub(crate) fn check_lzma_alone_dict(
    header: &[u8],
    max_dict_bytes: usize,
) -> crate::error::Result<()> {
    let Some(dict) = header.get(1..5) else {
        return Ok(());
    };
    check_dict(
        u32::from_le_bytes([dict[0], dict[1], dict[2], dict[3]]),
        max_dict_bytes,
    )
}

#[cfg(feature = "codec-xz")]
pub(crate) fn check_dict(dict_size: u32, max_dict_bytes: usize) -> crate::error::Result<()> {
    if usize::try_from(dict_size).map_or(true, |d| d > max_dict_bytes) {
        return Err(crate::error::FoldError::Decompress(
            "lzma dictionary over the limit",
        ));
    }
    Ok(())
}

/// A memory limit in KiB that a decoder checks as a second line behind
/// [`check_dict`]: the dictionary at the cap plus the most the probability
/// model can add (`lc` of 8 and `lp` of 4 for the legacy format).
#[cfg(feature = "codec-xz")]
pub(crate) fn lzma_alone_mem_limit_kib(max_dict_bytes: usize) -> u32 {
    let dict = u32::try_from(max_dict_bytes).unwrap_or(u32::MAX) & !15;
    lzma_rust2::lzma_get_memory_usage(dict, 8, 4).unwrap_or(u32::MAX)
}

/// The memory limit in KiB for an xz stream's decoder. lzma-rust2 charges a
/// block the dictionary plus a fixed 64 KiB of buffers (`lzma2_get_memory_usage`),
/// which is at least what its sans-I/O decoder asks for, so a dictionary at the
/// cap is always accepted. xz encodes a dictionary as `2^n` or `3 * 2^(n-1)`,
/// so the fixed allowance never lets a different encodable size through.
#[cfg(feature = "codec-xz")]
pub(crate) fn xz_mem_limit_kib(max_dict_bytes: usize) -> u32 {
    let dict = u32::try_from(max_dict_bytes).unwrap_or(u32::MAX) & !15;
    lzma_rust2::lzma2_get_memory_usage(dict)
}
