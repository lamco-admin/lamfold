# Changelog

All notable changes to lamfold-cramfs are documented here. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.0] - 2026-12-22

### Breaking

- A superblock with a flag the format doesn't define is `Unsupported("cramfs:
  unknown superblock flags")`. It was ignored, though such a flag can mean a
  different layout.
- A name that holds a slash makes its directory `Corrupt("cramfs: slash in a
  name")`, and entries named `.`, `..` or nothing are no longer listed. No path
  reaches either.

### Changed

- The minimum Rust version is 1.88 (was 1.87) and the minimum `lamfold` is 0.1.5
  (was 0.1). Use the crate with the `lamfold` release it ships with: `SubstrateCtx`
  no longer has a `cache` field.
- The published package includes this changelog.

### Fixed

- A block pointer that lies before its page's start is `Corrupt("cramfs: block
  pointer runs backward")`. It was taken for a hole, so a damaged image read as
  zeros with no error.
- `read_at` inflates only the pages its window covers. It inflated the whole file
  on every call, so reading a file in pieces cost the square of its size: A
  16,000,000-byte file took 13 seconds in 64 KiB calls.
- A page that inflates to less than its share of the file's size ends the read at
  its last byte, so a whole-file read reports the file as corrupt, and later
  pages' data is never placed after the gap. A window that doesn't reach a
  damaged page no longer fails because of it.
- A file whose blocks inflate to less than its recorded size no longer panics
  `read_at` when the offset lies past the data.

### Hardening

- A block pointer past the end of the image, or one that asks for more than the
  substrate's block cap, is refused before anything is allocated for it. A
  128-byte image could make 0.1.0 request 4 GiB and abort.
- An allocation that fails while listing or reading returns `Io("cramfs: out of
  memory")` instead of aborting.

## [0.1.0] - 2026-06-06

Initial release: A `no_std` cramfs reader for little-endian images with zlib
pages, holes and symlinks.
