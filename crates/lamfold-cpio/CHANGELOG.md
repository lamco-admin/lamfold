# Changelog

All notable changes to lamfold-cpio are documented here. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Fixed

- An odc or binary record cut short inside its name or padding is
  `Corrupt("cpio_truncated")`. The reader returns an empty slice that points
  outside the input for such a record, and `open` took the record's offset from
  the pointer difference: A debug build panicked with a subtraction overflow,
  and a release build stored a wrapped offset that panicked on the first read of
  that node. The offset is now checked to lie inside the input.
- `Metadata::mode` is the permission bits only (`mode & 0o7777`, with setuid,
  setgid and sticky), as in the other lamfold crates, and `metadata` masks it
  itself rather than relying on what the tree stored. Published 0.1.2 already
  returned permission bits, so no value changes; the file type is in `kind`.
- `open` bounds the path lookups it does to 4,194,304 components in all,
  counting those of a link's target, and returns
  `Unsupported("cpio_path_work_exceeded")` past that. A name can lead through 40
  links of 4,000 bytes each, and such archives compress well: 4,000 records
  (640 KB) took 2.8 s. Real archives use a few lookups per record.
- A NUL inside a newc record's name ends the name, as the kernel reads it as a C
  string. The bytes after it stayed in the name.
- Input that isn't an archive is refused as `Corrupt("cpio_not_an_archive")`.
  `open` returned an empty tree for an empty input, zeros, text, and anything
  that wasn't a newc archive first, so a caller that skipped `probe` read a
  partition of zeros as an initramfs with nothing in it. An archive of only a
  trailer is still an empty tree.
- An initramfs that starts with zero bytes or with a compressed archive reads,
  as the kernel unpacks it. It opened as an empty tree before, though the
  compressed archive after a microcode archive already read. A compressed first
  archive whose codec is off is `Unsupported`, naming the codec. `probe` still
  looks only for an uncompressed archive's magic at the first byte.
- An odc or binary archive cut short is `Corrupt("cpio_truncated")`. It opened
  with the records before the cut and no error.
- `open` caps the tree it builds: 262,144 entries below the root, 524,288
  records in all, and 32 MiB of names. Past a limit it returns
  `Unsupported("cpio_too_many_entries")` or `Unsupported("cpio_names_too_large")`
  where it used to build every node. Each directory a record's name implies is a
  node with its own map, so an 8.5 KB gzip member of deep names took 929 MB. The
  limits are far above a real initramfs (Debian 13's has about 6,000 entries)
  and hold the tree to roughly 120 MB. The input buffer, the node list, the
  record list, `read_dir` and `read_link` allocate fallibly and report
  `Io("cpio: out of memory")`.
- A file or symlink record no longer replaces a directory that has entries. The
  kernel's `rmdir` fails on it and the directory stays, so a later archive that
  names a file or link where a populated directory is can't hide or redirect
  the tree. An empty directory is still replaced, as before.
- A directory record on a directory that exists sets its mode, including a
  directory first made because a child's name implied it. The mode stayed at
  the first one, or at 0755 for an implied directory.

### Changed

- A `..` in a record name is the parent directory, stopping at the root, as when
  the kernel unpacks the archive. It was stored as a directory entry named
  `..`. A record whose name has `..` after a non-directory, or ends in `..`, is
  skipped.
- Behavior change: A symlink in the middle of a record name is followed, as when
  the kernel unpacks the archive, so `bin/sh` with `bin -> usr/bin` is
  `usr/bin/sh`. It was stored under the link, where no path reached it. A record
  is skipped when its name leads through a link to something that isn't an
  existing directory, or through more than 40 links, and when a name goes
  through a non-directory. A directory record replaces a symlink or file at the
  same path.

## [0.1.2] - 2026-10-15

### Added

- **Compressed initramfs members read.** gzip, zstd, xz, legacy `.lzma` and LZ4
  legacy-frame members are decoded with `lamfold::decode_stream` and their
  archives folded into the tree, and an archive after a compressed member is
  found where the member ends. 0.1.1 refused every compressed member. Debian
  13's own initramfs now reads, every file identical to what `unmkinitramfs`
  extracts. The decompressed members together are capped at 512 MiB
  (`lamfold::MAX_BOOT_FILE_BYTES`).
- Features `gzip`, `zstd`, `xz` and `lz4` (on by default) select the codecs.

### Changed

- bzip2 and lzop members are refused as `Unsupported("stream_bzip2")` and
  `Unsupported("stream_lzo")` (they were `cpio_compressed_member`), and a
  compressed archive inside a decompressed one is corrupt, as the kernel
  treats it.
- Zero bytes between archives are skipped one at a time, and an archive must
  start at a 4-byte-aligned offset, as the kernel requires.

## [0.1.1] - 2026-10-15

### Fixed

- **Only the first archive of an initramfs was read.** Initramfs images are
  often an uncompressed early archive (CPU microcode) followed by the main
  one, and reading stopped at the first `TRAILER!!!`, so `/init` and
  everything else in the main archive were missing, with no error. Every
  newc or CRC archive in the chain is read now, skipping the zero padding
  between them as the kernel does.
- **Hard links read as empty files.** newc stores a hard-linked file's data
  once, on its last link; every link reads it now.
- **A compressed archive in the chain** (most distributions compress the main
  one) is refused as `Unsupported("cpio_compressed_member")` instead of
  leaving the tree with only the microcode archive.

### Added

- CRC-format (`070702`) regular files are checked against their checksum
  (`Corrupt("cpio_bad_crc")`), and anything other than padding between
  archives is `Corrupt("cpio_junk_between_archives")`.
- Fixtures built with GNU cpio (`tests/fixtures/regenerate.sh`); each test
  fails on 0.1.0.

### Changed

- `cpio_reader` is required from 0.1.2 rather than at exactly 0.1.2.
- The description names Lamco Development LLC, and the README gains website,
  documentation, install and contributing sections.

## [0.1.0] - 2026-06-06

- First release: a `FoldFrontend` tree over `cpio_reader`.
