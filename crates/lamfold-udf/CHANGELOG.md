# Changelog

All notable changes to lamfold-udf are documented here. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.0] - 2026-12-22

### Breaking

- Partition maps are read, where every volume was taken to be physically
  addressed. Only a volume with a single physical partition opens. Sparable (CD-RW
  and DVD-RW), virtual (VAT) and metadata partitions are `Unsupported`, each with
  its own reason, and so is a second partition. A sparable volume with a remapped
  packet used to return the old bytes of a file with no error. The refusal also
  covers CD-RW and DVD-RW volumes with nothing remapped, which did read before.
- Every descriptor's tag is checked (header checksum, CRC and recorded location),
  and a block that only carries the right identifier is `Corrupt`.
- Names that are `.`, `..`, empty, undecodable, or that contain `/` or NUL aren't
  listed. One undecodable name no longer fails its whole directory.
- Use the crate with the `lamfold` release it ships with: `SubstrateCtx` no longer
  has a `cache` field. The minimum Rust version is 1.88.

### Added

- `Metadata::mode` carries the File Entry's permissions as POSIX bits (owner,
  group and other read, write and execute, plus setuid, setgid and sticky) with no
  file type bits. It was always 0. Owners and times aren't exposed.
- Symbolic links: Their targets are read, so paths resolve through them, and
  `metadata` reports the target's length. Every link used to fail resolution as
  corrupt.
- Logical block sizes of 512, 1024 and 4096 bytes, where only 2048 opened. `mkudffs`
  writes 512 on an image file.
- The backup anchors, 256 sectors before the last sector and in the last sector,
  are tried when sector 256 has none.

### Changed

- A lookup compares names from the directory's data and reads only the File Entry
  that matches, where it read every sibling's.

### Fixed

- Allocation-extent continuation is followed. A directory of a few thousand entries
  written by the kernel, or one holding a fragmented file, couldn't be read, and
  neither could its parent.
- A File Entry that can't be read no longer fails its directory's listing. It lists
  as `Other`, and reading it returns the reason.

### Hardening

- A block address (a 32-bit partition start plus a 32-bit block number) that would
  wrap is `Corrupt("udf: block address out of range")`. The five sites that added
  them go through one checked helper, and inline file data is sliced with a checked
  range.
- Allocation is bounded by what a volume can ask for: A file with too many extents
  is `Unsupported("udf: file has too many extents")`, a directory with too many
  entries is `Unsupported("udf: directory has too many entries")`, and an
  allocation that fails is `Io("udf: out of memory")`.

## [0.1.1] - 2026-10-15

### Added

- **UDF 2.01, mkudffs's default revision.** Its File Entries are Extended File
  Entries (tag 266), which were refused as unsupported; they read now. The
  fixture is a mkudffs 2.01 image the kernel populated.

### Changed

- The description names Lamco Development LLC; the README gains website,
  documentation, install and contributing sections; the crate ships this
  changelog.

## [0.1.0] - 2026-06-06

- First release: UDF 1.02 over the lamfold substrate.
