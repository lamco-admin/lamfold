# Changelog

All notable changes to lamfold-romfs are documented here. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.0] - 2026-12-22

### Changed

- `Metadata::mode` carries permission bits, where it was always 0: 0644, or 0755
  when the header's executable flag is set, and 0777 for a symlink. The file type
  is in `kind`.
- A directory of more than 1,048,576 headers is `FileTooLarge`, and so is a
  symlink target over 4096 bytes (Linux's `PATH_MAX`).
- Use the crate with the `lamfold` release it ships with: `SubstrateCtx` no longer
  has a `cache` field.

### Fixed

- A directory chain whose next pointer loops is `Corrupt("romfs: directory chain
  loops")`. It made one listing cost a million header reads and return a million
  entries. The chain is checked with Brent's cycle detection before anything is
  collected, so a loop costs a few reads and constant memory however large the
  image is.

### Hardening

- A symlink header claiming hundreds of megabytes made `read_link` allocate that
  much before reading anything, which aborts where the heap is smaller. The
  length is checked first, and an allocation that fails is `Io("romfs: out of
  memory")`.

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
