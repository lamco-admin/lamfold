# Changelog

All notable changes to lamfold-squash are documented here. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- `ReadPolicy`, `SquashFs::open_with_policy`, `SquashFs::read_policy` and
  `SquashFs::set_read_policy`: Byte caps for the metadata, data block and
  fragment block caches (1 MiB, 2 MiB and 4 MiB by default), a limit on the
  entries of one directory (2^20) and on the data blocks of one file (2^24).
- `SquashFs::attributes` and `Attributes`: A node's mode, uid, gid and
  modification time.
- `SquashFs::xattrs` and `Xattr`: A node's extended attributes, `user.`,
  `trusted.` and `security.`, with inline and shared values.
  `ReadPolicy::max_xattrs` (4096) and `ReadPolicy::max_xattr_bytes` (1 MiB)
  bound one call, and a value over 65,536 bytes is `FileTooLarge`.
- `SquashFs::node_by_inode_number` and `Attributes::inode_number`: Look a node
  up by its inode number through the export table.
- `OffsetSource` and `SquashFs::open_at`: Mount an image that starts at a byte
  offset of a larger source, as an AppImage's does.
- README tables of every inode type and superblock flag, saying which are
  read and which are ignored.
- Tests against `mksquashfs` images for lz4, lz4hc, lzo, zstd levels, each xz
  branch filter, sparse files, hard links, devices, fifos and sockets.
- Tests that reach each sum of image-supplied offsets through a superblock that
  holds up. The inputs first kept for them are refused at the superblock now.

### Changed

- **A lookup in a long directory uses the directory's index** and reads only the
  part of the listing the name can be in. An index that doesn't agree with its
  listing is ignored and the listing is searched whole.
- A lookup refuses a name that's listed twice in a row, as `read_dir` does.
- **Blocks are decoded once and kept, up to the caps above.** A small read
  no longer decodes its whole block again, and files that share a fragment
  block no longer decode it once each.
- **A lookup walks the directory listing and reads nothing about the other
  entries.** A listing reads no child inode either: Each entry's kind comes from
  the listing.
- Needs a lamfold with `decode_into_with_dict_limit`, which 0.1.5 doesn't have.
- A node id is now made of the inode reference and the entry's type, and the
  root's id is no longer 0. Ids stay opaque and stable for a volume.

### Fixed

- A data or fragment block's size word with a bit above the stored flag set was
  read as if the bit weren't there. It's part of the length, so the block is now
  refused as `Corrupt`.
- A metadata block read through one table could be served to a read through
  another whose end it runs past, so whether that read failed depended on what
  had been read before it and on the cache size.
- **`Metadata::mode` was always 0.** It's now the permission bits, setuid,
  setgid and sticky included, and nothing else, as in every other lamfold
  format. `SquashFs::attributes` keeps the file type in its `mode`.
- **A few bytes could make the reader allocate hundreds of MiB or several GiB,**
  which ends the boot on a UEFI heap. Directory sizes, symlink targets and block
  counts from the image are no longer allocated up front: Listings are walked
  entry by entry, a symlink target is at most 65,535 bytes, a file's block list
  is read only as far as a read reaches, and a stored block is no larger than
  the block size.
- A directory listing had no limit on its entries.
- **Names are checked.** A listing that holds `.`, `..`, a name with `/` or NUL,
  a name over 256 bytes or the same name twice is `Corrupt`.
- **A directory could list itself or an ancestor,** which gave a caller that
  walks the tree endless paths. A subdirectory's inode has to be written before
  its parent's, which every writer does, one listing may not hold a directory
  twice, and an entry's type has to match its inode.
- **An xz block may declare no more dictionary than the volume's blocks need**
  (the block size, or 8 KiB if that is larger), where it could declare 64 MiB.
  A compressor options block that states a dictionary of zero, a larger one or
  an impossible one is `Corrupt` at open.
- A fragment index is checked against the fragment count, and an inode's owner
  and group indexes against the id count.
- A listing shorter than its inode says was returned without its missing
  entries.
- **The superblock is checked before anything is read through it.** Only version
  4.0 is mounted (a 3.x image is `Unsupported` by name), the block size must be a
  power of two from 4 KiB to 1 MiB that agrees with `block_log`, `bytes_used`
  must fit the source, every table and stored block must lie inside
  `bytes_used`, and the root must be a directory. A block size of 1 overflowed
  the block list length, and a truncated source failed later with an I/O error.
- A metadata read stops at the end of its table instead of running on into
  whatever follows it.

- An offset sum from the image no longer wraps. The inode reference added to the
  inode table start, the metadata block and fragment table reads, the directory
  table start plus a directory inode's block, and the data block offsets are all
  checked, and the end of a read near the top of the file's claimed size
  saturates.

### Tests

- The inputs kept in `fuzz/regression/fuzz_squash_walk` are replayed by
  `cargo test`. One of them had a zlib checksum that only a fuzzing build skips,
  so in an ordinary build it failed before reaching the sum it was kept for.

## [0.1.1] - 2026-10-15

### Fixed

- **Files over 512 MiB couldn't be read at all.** Every `read_at` decoded the
  whole file, so it was refused past lamfold's whole-file read cap, and a
  small read of a large file decoded all of it. Only the blocks a read
  touches are decoded now: A 600 MiB file's last bytes read without the file
  in memory.

### Changed

- The description names Lamco Development LLC; the README gains website,
  documentation, install and contributing sections; the crate ships this
  changelog.

## [0.1.0] - 2026-06-06

- First release: SquashFS 4.0 over the lamfold substrate.
