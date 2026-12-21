# Changelog

All notable changes to lamfold-udf are documented here. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- `Metadata::mode` carries the File Entry's permissions as POSIX bits: owner,
  group and other read, write and execute, plus setuid, setgid and sticky, with
  no file type bits. It was always 0. Owners and times are still not exposed.
- Symbolic links. Their targets are read, so paths resolve through them, and
  `metadata` reports the target's length. Every link used to fail resolution
  as corrupt.
- Logical block sizes of 512, 1024 and 4096 bytes. Only 2048 opened before,
  and `mkudffs` writes 512 on an image file.
- The backup anchors, at 256 sectors before the last one and in the last one,
  are tried when sector 256 has none.

### Changed

- The `lamfold` substrate requirement moves with its next release, which
  changes `SubstrateCtx`, and the minimum Rust version becomes 1.88.
- A lookup compares names from the directory's data and reads only the File
  Entry that matches, where it read every sibling's.

### Fixed

- Allocation-extent continuation is followed. A directory of a few thousand
  entries the kernel wrote, or one holding a fragmented file, couldn't be read
  and neither could its parent.
- A File Entry that can't be read no longer fails its directory's listing. It
  lists as `Other`, and reading it returns the reason.
- A block address (a 32-bit partition start plus a 32-bit block number) that
  would wrap is refused. The five sites that added them (extent, file set, root
  ICB and directory entries) go through one checked helper.
- Inline file data is sliced with a checked range. No input that reached past
  the end is known.
- Partition maps weren't read, so every volume was taken to be physically
  addressed. On a sparable volume with a remapped packet that returned the old
  bytes of a file with no error. Only a single physical partition is opened
  now; sparable, virtual (VAT) and metadata partitions are refused as
  unsupported, each with its own reason. That includes CD-RW and DVD-RW
  volumes with nothing remapped, which did read before.
- Every descriptor's tag is checked: Header checksum, CRC and recorded
  location. A block that only carries the right identifier is refused.
- Names that are `.`, `..`, empty, undecodable, or contain `/` or NUL aren't
  listed. One undecodable name no longer fails its whole directory.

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
