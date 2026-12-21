# Changelog

All notable changes to lamfold-cramfs are documented here. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Fixed

- `read_at` inflates only the pages its window covers. It inflated the whole
  file on every call, so reading a file in pieces cost the square of its size:
  A 16,000,000-byte file took 13 seconds in 64 KiB calls, and `read_path` in
  the unreleased substrate, which asks for 1 MiB at a time, took 0.8 seconds
  where one pass takes 0.05.
- A page that inflates to less than its share of the file's size ends the read
  at its last byte, so `read_path` reports the file as corrupt. Later pages'
  data is never placed after the gap. A window that doesn't reach a damaged page
  no longer fails because of it.
- A block pointer past the end of the image, or one that asks for more than the
  substrate's block cap, is refused before anything is allocated for it.
- A file whose blocks inflate to less than its recorded size no longer panics
  `read_at` when the offset lies past the data.
