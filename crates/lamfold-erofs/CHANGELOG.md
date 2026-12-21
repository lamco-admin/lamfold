# Changelog

All notable changes to lamfold-erofs are documented here. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- **`ReadPolicy::allow_experimental`** (default `true`, with
  `with_allow_experimental`). Off, a volume that sets the 48-bit or metabox
  feature is refused at open with `Unsupported`, and a hole pcluster fails per
  file. It defaults to accepting because the kernel mounts all three layouts
  (6.15, 6.17 and 7.2) and erofs-utils 1.9 writes them; a hardened caller turns it
  off.
- **An image at a byte offset.** `Erofs::open_at(source, offset, policy)` mounts an
  EROFS image that starts `offset` bytes into a larger source (a partition image
  in a disk file, the kernel's `fsoffset`), through the new `OffsetSource`, a
  `BlockSource` window that is also usable for devices. Addresses are relative to
  the image, reads past its end fail, and an offset past the source is `Corrupt`.
  Tested with 67 real images embedded at offsets 0, 512, 4096, 4097 and 70001 in
  random bytes with a decoy magic at byte 1024, with every read checked to stay
  inside the image, and with 16 images written by `mkfs.erofs --offset` (the dev
  build writes 20 more that its own `fsck.erofs` rejects too).
- **The metabox.** Volumes made with `mkfs.erofs -m` (METABOX with 48BIT) were
  refused at open. A nid with bit 63 set now names an inode kept in the metabox, the
  regular file the superblock's first extension slot names; its header, xattrs,
  chunk table, compression index and inline tail are read from that file at byte
  `(nid & mask) * 32`, and its data blocks stay on the main device. The box is
  read as any file is, so a compressed one goes through the pcluster decoder and
  cache, and the root nid may be in it. The nid is refused if it is in the box, is
  not a regular file or the slot is missing; so is a packed nid in the box. Verified
  against 37 images from mkfs.erofs 1.9.4 and the `dev` branch (lz4, lz4hc, lzma,
  zstd and deflate boxes of 4 KiB to 8 KiB pclusters, ztailpacking, fragments,
  dedupe, chunks on a blob device, block sizes 8 and 64 KiB), all identical to the
  source tree. `fsck.erofs` of 1.9.4 is wrong on these (6 of 41 agree with the
  tree); that of `dev` agrees except on ztailpacking, so the tree was the oracle.
  Hand-built images (labeled) cover an inline tail and a chunk table in the box.
  Xattrs are read where the volume keeps each area: The inline entries with the
  inode, the shared area in the box only with `SHARED_EA_IN_METABOX`, and the long
  prefix table plain, in the box or in the packed inode as erofs-utils does.
- **Hole pclusters in the legacy index** (`Z_EROFS_LI_HOLE`, bit 14 of a HEAD
  entry, Linux 7.2) read as zeros over the pcluster's range instead of failing.
  SPEC-CONSISTENT, NOT TOOL-VERIFIED: No released erofs-utils writes them and the
  header says only that the pcluster "can also be regarded as a HOLE", so the tests
  use hand-built images and a real image with the bit set by hand.
- **The 48-bit layout and encoded extents.** Volumes made with `mkfs.erofs -E 48bit`
  (and `-E dot-omitted`, which needs it) were refused at open. They read now:
  Block addresses have a high half (inodes, 8-byte chunk indexes with the 48-bit
  format bit, device table slots), the root nid can be 8 bytes, and compressed
  files use the encoded-extents index (`Z_EROFS_ADVISE_EXTENTS`) that mkfs writes
  with 48bit: records of 4 bytes (the lengths of consecutive extents), 8, 16 or
  32 bytes, with algorithm and partial-reference bits in the length, raw extents
  stored at unaligned addresses, holes (a zero length), and a fragment as the last
  extent. A compact inode's address has a high half only when it is a
  non-directory with NLINK_1, as in erofs-utils; a 4-byte extent index keeps a
  cursor so reading a file in order costs one record a step. Physical addresses
  are checked against wrap and the 48-bit block limit. Dot-omitted directories
  needed nothing, since listings skip `.` and `..`. Verified against 52 images
  from mkfs.erofs 1.9.4 and the `dev` branch (plain, chunked, blob device,
  lz4, lz4hc, lzma, zstd, deflate, big pclusters, ztailpacking, fragments,
  dedupe, `--zD`, block sizes 1 KiB to 64 KiB), all identical to the source tree;
  `fsck.erofs` from `dev` agrees with the tree on all of the dev ones. Block
  addresses above 2^32 and the 8- and 32-byte record sizes are HAND-BUILT test
  images, labeled so (`fsck.erofs` reads the extent ones to the same bytes).
  The format and the kernel call this layout experimental.
- `i_format` bits above bit 4 are reserved; an inode that sets one fails with
  `Unsupported`, as erofs-utils refuses it.
- **Extra devices.** A volume with a device table (`mkfs.erofs --blobdev`) was
  refused at open. It opens now, `Erofs::extra_device_count` and
  `Erofs::extra_devices` (a `DeviceInfo` each: id, tag, declared blocks, start in
  the unified address space, whether attached) say what it needs, and
  `Erofs::attach_device` supplies each one as a source of the volume's type. Chunk
  indexes pick a device by their masked id, and data addressed with id 0 is looked
  up in the unified address space, as erofs-utils does (`erofs_map_dev`). A file
  on a device that wasn't supplied fails with `Unsupported`, never as zeros; reads
  past a device's declared blocks are `Corrupt`; `ReadPolicy::max_extra_devices`
  (256 by default) bounds the table. Design and semantics in `docs/DEVICES.md`.
  Verified against 34 `--blobdev` images from mkfs.erofs 1.8.6, 1.9.4 and the `dev`
  branch, all identical to the source tree; the two-device and masked-id layouts
  no mkfs writes are hand-built test images, labeled as such, and `fsck.erofs`
  from `dev` reads the two-device one to the expected bytes.
- **ztailpacking, fragments and the packed inode, interlaced plain pclusters.**
  These were refused (fragments at open, the other per file); they read now.
  Fedora's live images (`-E all-fragments,fragdedupe=inode`), OpenWrt's
  (`-E fragments,dedupe,ztailpacking`) and archiso's (`-E ztailpacking`) use them.
  - ztailpacking: A file whose header says its last pcluster is inline reads it
    from where the index of its last lcluster ends, as `h_idata_size` bytes.
  - Fragments: A file's tail, or with `all-fragments` the whole file (the header's
    top bit), is a range of the packed inode named by the superblock's
    `packed_nid`. Reading one reads that inode at an offset through the same
    bounded decoder and cache, so a fragment in a compressed packed inode costs
    one of its pclusters. The packed inode can't hold fragments, so nesting is one
    deep whatever the image says; a fragment past the packed inode's end, or one
    on a volume with no packed inode, is `Corrupt`.
  - Interlaced pclusters: A plain pcluster of an `-E fragments` image is its
    block rotated by the extent's offset in the block, and is un-rotated on read.
    It applies only when the pcluster's address and length are block aligned, the
    kernel's rule since CVE-2026-43166.
  - Compressed directories (`--zD`) read as well, since mkfs stores them through
    fragments.
- **Block sizes of 8, 16, 32 and 64 KiB.** Images built on 16 KiB or 64 KiB page
  hosts (mkfs defaults to the page size) use them. The 8 and 16 KiB ones use the
  compact index with four bytes an entry (`COMPACTED_2B` clear), whose entries
  hold a logical cluster of up to 14 bits; the reader refused it as "compact
  index with lclusterbits above 12". Entries are now `max(lclusterbits, 12)`
  value bits and a 2-bit type, as in erofs-utils. 32 and 64 KiB blocks use the
  full index and read as before. Tested with mkfs.erofs 1.9.4 built with
  `MAX_BLOCK_SIZE=65536`: 17 combinations of algorithm, `-C`, fragments,
  ztailpacking, dedupe, inode size and chunk size per block size, 68 images.
  A block size above 64 KiB (`blkszbits` 17 to 24) is `Unsupported` where it was
  `Corrupt`, because no oracle can build one and the format names no limit; the
  kernel only mounts block sizes up to its page size, which doesn't bind a boot
  reader.
- `examples/walk.rs` and `tests/fixtures/corpus.sh`: the walker prints every
  node of an image (kind, mode, size, SHA-256, symlink target) in the format of
  `tree-manifest.py`, and the script builds the images of 65 option sets with the
  mkfs.erofs builds you give it and diffs the two. Run it before a release.
- Deduplicated (`-E dedupe`) pclusters read for every algorithm. They decode to
  more bytes than a file uses, and the reader insisted on its own length: LZ4 was
  fixed earlier in this release, and deflate, zstd and lzma failed with
  `Corrupt` or `Decompress` (13 of 338 files of a tailtree image with deflate,
  one with lzma). The decoder is now given room for the longer stream and the file
  takes its start; lzma needs the substrate's new
  `microlzma_block_decode_prefix_into_with_dict_limit`.

### Changed

- **Compressed files are read a pcluster at a time.** A read maps its offset to
  the pclusters it needs through the index, decodes each into a buffer sized from
  the format's own caps (1 MiB encoded, 12 MiB decoded per pcluster), and keeps
  decoded pclusters in a cache bounded in bytes. 0.1.3 decoded the whole file on
  the first read of any byte, kept it for the life of the volume, and allocated
  from the file size the image claimed. A 4 KiB read near the end of a large
  compressed file now costs one pcluster instead of the whole file, and a whole
  file read decodes each pcluster once. `read_at`, `read_dir` and `read_link`
  keep their signatures and results.
- The index is walked the way erofs-utils does: Each pcluster's block address
  comes from its pack's base block, so images whose pclusters aren't laid out
  back to back (deduplicated data) place them correctly.
- LZ4 pclusters no longer take the preceding output as a dictionary. The format
  has no cross-pcluster references; a stream that makes one is now an error.
- The reader no longer holds a compressed file's size to 512 MiB, because no
  buffer is sized from it (a whole-file `lamfold::read_path` still is). Ranges of
  a larger file read by pcluster.
- The crate now calls `lamfold::decode_into`, `lz4_block_with_dict_into` and
  `microlzma_block_decode_into_with_dict_limit`, so it needs a lamfold release that
  has them; the published 0.1.5 doesn't (`cargo publish --dry-run` fails to verify
  against it). `cargo semver-checks` against 0.1.3 reports no change: Everything
  here is additive.

### Fixed

- A read's bytes or error no longer depend on the cache size or on what was
  read before. A cached pcluster answered for any offset in the range it claimed,
  but a corrupt index can claim a range and then say something else (or nothing
  valid) for an offset inside it: A read after one of the file's start returned
  `Ok` with data where the same read on a fresh mount returned `Corrupt`. The
  index is now asked about every offset, and a cached pcluster is served only to
  a lookup that names exactly the same extent. The last few index blocks are kept,
  so this costs fewer reads of the source than before, not more.
- A volume that had parsed 16384 inodes dropped its whole inode cache, including
  inodes the current call was using, so a read of a fragment or metabox file could
  fail with `NotFound`. The cache is now trimmed only between calls, and the
  metabox inode stays.
- `ReadPolicy::max_decoded_bytes_per_call` counts each pcluster a call uses, cached
  or not. It counted only cache misses, so the same call failed with `FileTooLarge`
  or succeeded depending on what was cached. The metabox is no longer counted.
- Replacing an extra device's source with `attach_device` discards what was
  decoded from the old one.
- A plain LZ4 volume whose superblock bytes 84 and 85 happen to have bit 1 set
  opened as an LZMA volume. Without `COMPR_CFGS` those bytes are
  `lz4_max_distance` (mkfs writes 0xffff for larger blocks), not a bitmap of
  algorithms, and the reader parsed whatever followed the superblock as an LZMA
  config and refused the volume at open ("lzma dictionary above the format's
  8 MiB cap"). The config is only read when the feature says there is one.
- LZ4 images without `LZ4_0PADDING` read correctly. `mkfs.erofs -E legacy-compress`
  stores each stream from the start of its block with zero padding after it, and
  `-E dedupe` shares a pcluster between files so it decodes to more bytes than a
  file takes from it. Both are valid, the kernel and `fsck.erofs` read them, and
  the reader failed with `Decompress` on every file that hit either (8 files of
  the test tree for legacy images, 2 for dedupe). The stream's end is found by
  walking its sequences, and a partially referenced pcluster contributes its
  first bytes.
- A zstd pcluster that decodes to fewer bytes than its index entry says is an
  error. It used to shift the bytes of every pcluster after it, and a block read
  came back `Ok` with the wrong contents. The substrate's frame checks catch a
  frame that yields more than expected, and the reader now insists on exactly the
  decoded length for every algorithm.
- A read in the last chunk of a chunk-based file of near `u64::MAX` bytes no
  longer overflows. The segment end `(idx + 1) * chunk` and the table offset
  `idx * entry size` are checked, and a build with overflow checks panicked on
  the first.

- A directory entry whose name holds a NUL, or a slash, is an error
  (`Corrupt`) instead of a listed alias. A name ends where the next one starts, so
  only the block's last name can be followed by zero padding; `x\0y` used to list
  as a second `x`, which a lookup of `x` could return, and `a/b` was listed but
  unreachable by path. Names that aren't UTF-8 still list with U+FFFD, and the
  README says so.

### Security

- A call reads no more compressed data than its output earns: 16 MiB, plus
  1 MiB per block asked of compressed files. Extent records could put every
  byte of a file in an extent of its own over one 1 MiB pcluster, so a read of
  200 bytes read 200 MiB from the device. Such a read is now `Corrupt`.
- **Composefs files whose data lives in the object store no longer read as
  zeros.** A composefs image stores such a file as an inode of the right size with
  no data blocks and marks it `overlay.metacopy` (`trusted.` or `user.`), with the
  object's path in `overlay.redirect`. The reader never looked at xattrs, so
  `read_at` returned zeros and `Ok`; with `mkcomposefs` 1.0.8, 18 files of the
  test tree came back as zeros. `read_at` now returns
  `Unsupported("erofs: file data is in an external object store ...")` for them,
  and `Erofs::external_data(node)` returns an `ExternalData` with the redirect
  (raw bytes, usually `/ab/cdef...`) so a caller can fetch the object itself.
  Inline and shared xattrs and long name prefixes are understood for this; no other
  xattr is exposed.
- **A directory can no longer amplify a small image into gigabytes.** A
  chunk-based directory whose chunk table points every chunk at one real
  directory block listed 41 million entries (5 GB resident) from a 536 KB image.
  Chunk-based directories (mkfs never writes one) are refused with
  `Unsupported`; a directory's claimed size must fit the image for flat layouts
  and is held to 64 MiB; a listing is parsed in 64 KiB windows straight into the
  result; and a listing stops at `ReadPolicy::max_dir_entries` (1,048,576 by
  default) with `FileTooLarge`. The first dirent offset must be a multiple of 12
  inside the block.
- **No allocation is sized from an image claim before a check.** A directory
  claiming 500 MiB, or a symlink claiming more than 64 KiB, is refused before the
  buffer exists (a 12,288-byte image made `read_dir` reserve 500 MiB, which
  aborts under a 300 MiB address-space limit). Buffers are allocated with
  `try_reserve` and an allocation failure is an `Io` error. A plain file that is
  one hole (`FLAT_PLAIN` with the null block address) reads as zeros instead of
  reading past the image. The parsed-inode cache is bounded at 16,384 entries.

### Added

- **The superblock checksum is verified.** An image whose `feature_compat` has
  `SB_CHKSUM` (mkfs sets it by default) is refused with `Corrupt` when the
  CRC-32C of the superblock block doesn't match, so a flipped bit in a field the
  reader uses is caught at open instead of surfacing as a misread. The CRC covers
  the block from byte 1024 with the checksum field read as zero, starts at `!0`
  and has no final inversion. Images without the flag are accepted as before. The
  table is built at compile time, so there is no new dependency. An image that
  0.1.3 opened with a bad checksum now fails to open. A fixture that was edited
  after mkfs wrote it (`hole_full.erofs`) had its checksum redone.
- **The LZMA dictionary cap.** A superblock LZMA config with a dictionary above
  8 MiB (`Z_EROFS_LZMA_MAX_DICT_SIZE`, eight times the 1 MiB pcluster cap) is
  `Corrupt`, and the substrate's `microlzma_block_decode_into_with_dict_limit`
  is given the 12 MiB window a valid stream can need (the larger of the
  dictionary and the pcluster's output).
- **8-byte chunk indexes on a single device.** erofs-utils 1.9 writes them with
  `-E force-chunk-indexes`, and 0.1.3 refused every chunk-based file of such an
  image with `Unsupported("erofs: chunk indexes not supported")`. The 0.1.3 notes
  and the README said mkfs writes them only for chunks on a blob device, which
  was wrong. The device id is masked to zero as in erofs-utils (volumes with
  extra devices are still refused at open); 48-bit chunk indexes stay refused.
- **`ReadPolicy`**, the switches for what a volume may spend, with defaults that
  accept every image 0.1.3 read. `Erofs::open_with_policy`, `read_policy` and
  `set_read_policy` take and return it, and `FoldFrontend::open` uses the
  defaults. The type is `#[non_exhaustive]`, with `with_` methods.
  - `allow_compressed` (default `true`): `false` makes every read of a compressed
    file fail with `Unsupported`.
  - `allowed_algorithms` (default all, an `AlgorithmSet` of `CompressionAlgorithm`
    values): a pcluster of another algorithm fails with `Unsupported`.
  - `cache_bytes` (default 8 MiB): the decoded-pcluster cache, which always keeps
    the pcluster being read.
  - `max_decoded_bytes_per_call` (default unlimited): the most one `read_at`,
    `read_dir` or `read_link` may decode, else `FileTooLarge`.
  - `max_dir_entries` (default 1,048,576): the most entries one listing may
    return, else `FileTooLarge`.
  Tightening the policy with `set_read_policy` drops pclusters decoded under the
  old one.

### Fixed

- A file size or offset near the top of `u64` no longer wraps. The end of a read
  saturates in both read paths, the sum of a block address and a file offset is
  checked through one helper, and the block loop ends at the last block instead
  of wrapping to the successor of `u64::MAX`.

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
