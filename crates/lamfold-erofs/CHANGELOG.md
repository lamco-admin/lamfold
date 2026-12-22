# Changelog

All notable changes to lamfold-erofs are documented here. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.0] - 2026-12-22

### Breaking

- The crate calls `lamfold::decode_into`, `lz4_block_with_dict_into` and
  `microlzma_block_decode_into_with_dict_limit`, so it needs the next `lamfold`
  release, and a host that builds a `SubstrateCtx` for it does so without the
  removed `cache` field. It doesn't compile against lamfold 0.1.5.
- The superblock checksum is verified. An image whose `feature_compat` sets
  `SB_CHKSUM` (`mkfs.erofs` sets it by default) is `Corrupt` at open when the
  CRC-32C of the superblock block doesn't match. An image that 0.1.3 opened with
  a bad checksum now fails to open. Images without the flag open as before.
- A composefs file whose data lives in the object store (`overlay.metacopy`) is
  `Unsupported("erofs: file data is in an external object store ...")`. It read
  as zeros with `Ok`. `Erofs::external_data(node)` returns its `overlay.redirect`
  path so a caller can fetch the object itself.
- A directory entry whose name holds a NUL or a slash makes the directory
  `Corrupt`. `x\0y` used to list as a second `x`, and `a/b` was listed but
  unreachable by path.
- An inode that sets a reserved `i_format` bit (above bit 4) is `Unsupported`,
  and a chunk-based directory (which `mkfs.erofs` never writes) is `Unsupported`.
- A block size above 64 KiB is `Unsupported`, where it was `Corrupt`, and an LZMA
  config with a dictionary above 8 MiB (eight times the pcluster cap) is
  `Corrupt`.
- An LZ4 pcluster no longer takes the preceding output as a dictionary, because
  the format has no cross-pcluster references: A stream that makes one is an
  error. A pcluster that decodes to fewer bytes than its index entry says is an
  error for every algorithm, where zstd shifted the bytes of every pcluster
  after it and returned `Ok` with the wrong contents.

### Added

- `ReadPolicy`, the switches for what a volume may spend, with defaults that
  accept every image 0.1.3 read. `Erofs::open_with_policy`, `read_policy` and
  `set_read_policy` take and return it (`FoldFrontend::open` uses the defaults),
  and the type is `#[non_exhaustive]` with `with_` methods. `allow_compressed`
  (default on) and `allowed_algorithms` (default all) make a read of a refused
  file `Unsupported`. `cache_bytes` (8 MiB) bounds the decoded-pcluster cache.
  `max_decoded_bytes_per_call` (unlimited) and `max_dir_entries` (1,048,576)
  make a call that goes over `FileTooLarge`, and `max_extra_devices` (256) bounds
  the device table. `allow_experimental` (default on) covers the 48-bit layout,
  the metabox and hole pclusters: Off, a volume that sets the 48-bit or metabox
  feature is `Unsupported` at open and a hole pcluster fails per file. It
  defaults to on because the kernel mounts all three layouts (6.15, 6.17 and 7.2)
  and erofs-utils 1.9 writes them.
- An image at a byte offset: `Erofs::open_at(source, offset, policy)` mounts an
  image that starts `offset` bytes into a larger source (a partition image in a
  disk file, the kernel's `fsoffset`) through `OffsetSource`, a `BlockSource`
  window that also serves devices. Addresses are relative to the image and
  nothing outside it is read. Checked with 67 images embedded at five offsets in
  random bytes with a decoy magic, and 16 images from `mkfs.erofs --offset`.
- The metabox (`mkfs.erofs -m`): A nid with bit 63 set names an inode kept in the
  regular file the superblock's first extension slot names, which may itself be
  compressed. Xattrs are read where the volume keeps each area. Checked against
  37 images from mkfs.erofs 1.9.4 and the `dev` branch, all identical to the
  source tree (`fsck.erofs` of 1.9.4 extracts wrong data from them, so the tree
  was the oracle).
- The 48-bit layout and encoded extents (`mkfs.erofs -E 48bit`, `-E dot-omitted`):
  block addresses above 32 bits in inodes, 8-byte chunk indexes and the device
  table, an 8-byte root nid, and the encoded-extents index of compressed files
  with 4, 8, 16 and 32-byte records, holes, raw extents and a fragment as the
  last extent. Checked against 52 images from mkfs.erofs 1.9.4 and `dev`. Block
  addresses above 2^32 and the 8 and 32-byte records are covered by labeled
  hand-built images. The format and the kernel call this layout experimental.
- Hole pclusters in the legacy index (a HEAD entry with bit 14, Linux 7.2) read
  as zeros. Spec-consistent but not tool-verified: No released erofs-utils
  writes them.
- Extra devices: A volume with a device table (`mkfs.erofs --blobdev`) opens.
  `Erofs::extra_device_count`, `extra_devices` (a `DeviceInfo` each) and
  `attach_device` supply each device as a source of the volume's type, with data
  addressed by chunk-index device id or through the unified address space. A file
  on a device that wasn't supplied is `Unsupported`, never zeros, and a read past
  a device's declared blocks is `Corrupt`. Checked against 34 `--blobdev` images.
  `docs/DEVICES.md` has the design.
- ztailpacking, fragments and the packed inode, interlaced plain pclusters and
  compressed directories (`--zD`), which were refused. Fedora's live images,
  OpenWrt's and archiso's use them. A fragment lives in the packed inode the
  superblock names, nesting is one level deep, and a fragment past the packed
  inode's end or on a volume without one is `Corrupt`.
- Block sizes of 8, 16, 32 and 64 KiB, which hosts with 16 or 64 KiB pages
  produce. The reader refused the compact index those sizes use with
  "lclusterbits above 12". Checked with 68 images from a `mkfs.erofs` 1.9.4 built
  for 64 KiB blocks.
- 8-byte chunk indexes on a single device (`-E force-chunk-indexes`), which 0.1.3
  refused with `Unsupported("erofs: chunk indexes not supported")`.
- Deduplicated pclusters (`-E dedupe`) read for every algorithm. A shared pcluster
  decodes to more bytes than one file uses, and deflate, zstd and lzma failed on
  it.

### Changed

- Compressed files are read a pcluster at a time. A read maps its offset to the
  pclusters it needs, decodes each into a buffer sized from the format's caps
  (1 MiB encoded, 12 MiB decoded) and keeps decoded pclusters in a byte-bounded
  cache. 0.1.3 decoded the whole file on the first read of any byte, kept it for
  the life of the volume and sized the allocation from the file size the image
  claimed. A 4 KiB read near the end of a large compressed file now costs one
  pcluster. `read_at`, `read_dir` and `read_link` keep their signatures.
- The index is walked as erofs-utils does, each pcluster's block address coming
  from its pack's base block, so images whose pclusters aren't back to back
  (deduplicated data) place them correctly.
- A compressed file's size is no longer held to 512 MiB, because no buffer is
  sized from it. A whole-file `lamfold::read_path` still is.

### Fixed

- A read's bytes or error no longer depend on the cache size or on what was read
  before. A corrupt index could claim a range and then say something else for an
  offset inside it, so a read after one of the file's start returned data where
  the same read on a fresh mount returned `Corrupt`.
- A volume that had parsed 16,384 inodes dropped its whole inode cache, including
  inodes the current call was using, so a read of a fragment or metabox file could
  fail with `NotFound`.
- `max_decoded_bytes_per_call` counts every pcluster a call uses, cached or not,
  so the same call no longer fails or succeeds depending on the cache.
- `attach_device` on a device already attached discards what was decoded from the
  old source.
- A plain LZ4 volume whose superblock bytes 84 and 85 happen to have bit 1 set
  opened as an LZMA volume and was refused. Those bytes are `lz4_max_distance`
  unless `COMPR_CFGS` says otherwise.
- LZ4 images without `LZ4_0PADDING` (`-E legacy-compress`) read. Each stream sits
  at the start of its block with zero padding after it, and the reader failed
  with `Decompress` on every file that hit one.
- A read in the last chunk of a chunk-based file near `u64::MAX` bytes no longer
  overflows (it panicked with overflow checks on), and a file size or offset near
  the top of `u64` no longer wraps in either read path.

### Hardening

- A call reads no more compressed data than its output earns: 16 MiB plus 1 MiB
  per block asked of compressed files. Extent records could put every byte of a
  file in an extent of its own over one 1 MiB pcluster, so a read of 200 bytes
  read 200 MiB from the device. Such a read is `Corrupt`.
- A directory can't amplify a small image into gigabytes. A chunk-based directory
  whose table pointed every chunk at one directory block listed 41 million entries
  (5 GB resident) from a 536 KB image. A directory's claimed size must fit the
  image and is held to 64 MiB, a listing is parsed in 64 KiB windows, and it stops
  at `max_dir_entries` with `FileTooLarge`.
- No allocation is sized from an image claim before a check. A directory claiming
  500 MiB or a symlink claiming over 64 KiB is refused before the buffer exists,
  buffers are allocated with `try_reserve` (a failure is an `Io` error), the
  parsed-inode cache is bounded at 16,384 entries and a plain file that is one
  hole reads as zeros instead of past the image.

## [0.1.3] - 2026-10-15

### Added

- **Chunk-based files** (`mkfs.erofs --chunksize`, composefs-style images): The
  4-byte block map after the inode locates each chunk, and a chunk at the null
  address is a hole that reads as zeros. 0.1.2 refused every such file.

### Fixed

- The compression configs are found after the superblock's extension slots
  (`sb_extslots`) rather than at a fixed offset.
- Linux 7.2's hole pclusters (the HEAD lcluster's hole bit in a full index, or
  a zero block count in a compact one) are refused rather than decoded as data.
  No released erofs-utils writes them yet.
- 8-byte chunk indexes, which mkfs.erofs writes only for chunks on a blob
  device, are refused with `Unsupported`.

## [0.1.2] - 2026-10-15

### Fixed

- LZ4 files could read back wrong with no error. On an `LZ4_0PADDING` image
  (every default lz4 and lz4hc image) a pcluster's stream starts at its first
  non-zero byte, and 0.1.1 tried offset 0 first, which also decodes
  "successfully" when there is one padding byte. Real executables hit this
  (`/bin/bash` came back with 1,740 wrong bytes). The stream now starts where
  the kernel starts it.
- Files whose compact index starts on a 32-byte boundary, as a 52- or 56-byte
  inline xattr area (an SELinux label) puts it, had every big pcluster placed
  one block too far: Wrong bytes or a decode error with zstd, lzma and deflate.
- Images with fragments or all-fragments (Fedora's live images, lorax) and
  compressed directories (`--zD`) read wrong with no error, or as an empty
  tree. They are refused at open with `Unsupported` until the packed inode is
  implemented.
- LZMA streams built with custom lc/lp/pb (erofs-utils 1.9) failed. The
  properties now come from each stream's first byte.
- Compressed files on images with blocks smaller than 4 KiB failed, because
  the logical cluster size was taken as 4 KiB. It now follows the block size.

### Changed

- `open` refuses what can't be read anywhere in the image: Unknown incompat
  features, the 48-bit layout, metabox and extra devices. Interlaced pclusters
  are refused per file.
- The description names Lamco Development LLC, and the README gains the
  current feature table and website, documentation, install and contributing
  sections.

### Added

- Fixtures built by erofs-utils 1.9.4 for each case above
  (`tests/fixtures/regenerate.sh`); every one fails on 0.1.1.

## [0.1.1] - 2026-06-06

### Added

- Compressed files with the compact index and big pclusters, and the lzma,
  deflate and zstd codecs.

## [0.1.0] - 2026-06-06

The uncompressed read path, compressed files with the full (legacy) index and
lz4, and the shepherd. (0.0.1 and 0.0.2 were the same stack before it moved to
0.1.x so that caret requirements work.)
