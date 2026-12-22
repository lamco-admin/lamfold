# Changelog

All notable changes to lamfold-romfs are documented here. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Changed

- `metadata` returns permission bits in `mode`, which was always 0:
  0644, or 0755 with the header's executable flag, and 0777 for a symlink.
- A directory of more than 1,048,576 headers is refused with `FileTooLarge`.
- A symlink target over 4096 bytes is refused with `FileTooLarge`.

### Fixed

- A directory chain whose next pointer loops is refused as corrupt. It made one
  listing cost a million header reads and return a million entries. The chain is
  checked with Brent's cycle detection before anything is collected, so a loop
  costs a few reads and no memory, however large the image is.
- A symlink header claiming hundreds of megabytes made `read_link` allocate that
  much before reading anything, which aborts where the heap is smaller.

## [0.1.1] - 2026-10-15

### Fixed

- **Hard links read as empty `Other` entries.** genromfs writes the second and
  later names of a file as type-0 headers naming the first; they resolve to
  that file now, same node and same data.

### Changed

- The description names Lamco Development LLC; the README gains website,
  documentation, install and contributing sections; the crate ships this
  changelog.

## [0.1.0] - 2026-06-06

- First release: Linux romfs over the lamfold substrate.
