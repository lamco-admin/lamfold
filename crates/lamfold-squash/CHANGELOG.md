# Changelog

All notable changes to lamfold-squash are documented here. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.0] - 2026-12-22

### Breaking

- The crate needs a `lamfold` with `decode_into_with_dict_limit`, which 0.1.5
  doesn't have, so it ships with the next `lamfold`, and `SubstrateCtx` no longer
  has a `cache` field.
- A node id is made of the inode reference and the entry's type, and the root's
  id is no longer 0. Ids stay opaque and stable for a volume, but one saved from
  an earlier version doesn't match.
- The superblock is checked before anything is read through it. Only version 4.0
  is mounted (a 3.x image is `Unsupported`, by name), the block size must be a
  power of two from 4 KiB to 1 MiB that agrees with `block_log`, `bytes_used`
  must fit the source, every table and stored block must lie inside `bytes_used`,
  and the root must be a directory. A block size of 1 overflowed the block list
  length, and a truncated source failed later with an I/O error.
- A listing that holds `.`, `..`, a name with `/` or NUL, a name over 256 bytes or
  the same name twice is `Corrupt`, and so is a listing that holds a directory
  twice, a subdirectory whose inode is written after its parent's, or an entry
  whose type doesn't match its inode.
- A data or fragment block's size word with a bit above the stored flag set is
  `Corrupt`. It's part of the length, and it was read as if the bit weren't there.
  A fragment index past the fragment count and an owner or group index past the id
  count are `Corrupt` too.
- A compressor options block that states an xz dictionary of zero, a larger one
  than the volume's blocks need (the block size, or 8 KiB if that is larger) or an
  impossible one is `Corrupt` at open. An xz block could declare 64 MiB.

### Added

- `ReadPolicy`, `SquashFs::open_with_policy`, `read_policy` and `set_read_policy`:
  Byte caps for the metadata, data block and fragment block caches (1 MiB, 2 MiB
  and 4 MiB by default), a limit on the entries of one directory (2^20) and on
  the data blocks of one file (2^24), and `max_xattrs` (4096) and
  `max_xattr_bytes` (1 MiB) for one call.
- `SquashFs::attributes` and `Attributes`: A node's full `st_mode` with the file
  type, uid, gid, modification time and inode number.
- `SquashFs::xattrs` and `Xattr`: A node's extended attributes (`user.`,
  `trusted.` and `security.`), inline and shared values. A value over 65,536 bytes
  is `FileTooLarge`, and another prefix is `Unsupported`.
- `SquashFs::node_by_inode_number`: Look a node up by its inode number through
  the export table, which `mksquashfs` writes unless given `-no-exports`. Without
  the table the call is `Unsupported`.
- `OffsetSource` and `SquashFs::open_at`: Mount an image that starts at a byte
  offset of a larger source, as an AppImage's does.
- README tables of every inode type and superblock flag, saying which are read
  and which are ignored.

### Changed

- `Metadata::mode` is the permission bits, setuid, setgid and sticky included
  and nothing else, as in every other lamfold format. It was always 0.
  `SquashFs::attributes` keeps the file type in its `mode`.
- A lookup in a long directory uses the directory's index and reads only the part
  of the listing the name can be in. An index that doesn't agree with its listing
  is ignored. A lookup refuses a name that's listed twice in a row, as `read_dir`
  does, and reads no child inode: A listing takes each entry's kind from the
  listing itself.
- Blocks are decoded once and kept, up to the caps above. A small read no longer
  decodes its whole block again, and files that share a fragment block no longer
  decode it once each.

### Fixed

- A metadata block read through one table could be served to a read through
  another whose end it runs past, so whether that read failed depended on what had
  been read before it and on the cache size. A metadata read now stops at the end
  of its table instead of running on into whatever follows.
- A listing shorter than its inode says was returned without its missing entries.
  It's `Corrupt("squashfs: directory listing does not match its size")`.
- Each of the offset sums that came from the image is checked: The inode reference
  added to the inode table start, the metadata block and fragment table reads, the
  directory table start plus a directory inode's block and the data block
  offsets. The end of a read near the top of the file's claimed size saturates.

### Hardening

- A few bytes could make the reader allocate hundreds of MiB or several GiB, which
  ends the boot on a UEFI heap. Directory sizes, symlink targets and block counts
  from the image are no longer allocated up front: Listings are walked entry by
  entry, a symlink target is at most 65,535 bytes, a file's block list is read only
  as far as a read reaches, and a stored block is no larger than the block size.
  A directory listing is limited to `max_dir_entries`, and an allocation that fails
  is `Io("squashfs: out of memory")`.
- A directory can't list itself or an ancestor, so a caller that walks the tree
  can't be given endless paths.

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
