# Changelog

All notable changes to the lamfold substrate are documented here. The format is
based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate
follows [Semantic Versioning](https://semver.org/spec/v2.0.0.html). Each frontend
crate keeps its own changelog.

## [Unreleased]

### Breaking changes

- `resolve`, `read_path`, `read_dir_path` and `metadata_path` follow `..`, in
  the path and in symlink targets, where they returned
  `FoldError::InvalidPath("'..' not supported")`. It resolves as on Linux, with
  the volume root as the limit: `..` at the root stays there, after a link it's
  the parent of the link's target, and after a non-directory it's
  `FoldError::NotDirectory`. A caller that relied on `..` being refused has to
  check its own paths. On-disk `..` entries are never consulted.
- Behavior change: `file/`, `file/.` and a symlink target ending that way are
  `FoldError::NotDirectory` when what they name isn't a directory, as on Linux.
  They resolved to the file. A name after a non-directory is `NotDirectory`
  too, whatever the frontend's `lookup` says. A trailing `/` after a link to a
  directory still follows it.
- Behavior change: `MAX_SYMLINKS` is 40, the number Linux follows, where it was
  16. Chains of 17 to 40 links now resolve.
- One resolution is limited to 4096 components, symlink targets included
  (`InvalidPath("path too long")`), and 1024 levels below the root
  (`InvalidPath("path too deep")`).
- `verify` feature: `MerkleVerifier::over` takes the trusted fs-verity digest as
  a fifth argument, `over(data, algorithm, block_log, salt, trusted)`, and
  returns `FoldError::VerifyFailed("fs-verity measurement mismatch")` when the
  content doesn't have it. It took whatever bytes it was given as the reference,
  so a verifier built from tampered media passed every tampered block. Pass a
  `VerityDigest` from a signed source; one read from the same disk as the
  content anchors nothing.
- `SubstrateCtx` no longer has a `cache` field. Construct it with `verifier`
  alone. The cache was offered to nested formats as one to share, its keys were
  bare block numbers, so two formats that both keyed block 0 read each other's
  bytes, and no format crate ever read or wrote it. `BlockCache` stays public
  for a frontend or host that wants its own.
- `verify` feature: `fsverity_digest_sha256` and `MerkleVerifier::over` return
  `Result`, because they validate their parameters now (see Fixed), where they
  returned the digest and the verifier directly. `cargo semver-checks` doesn't
  detect a changed return type.
- `FoldError`, `Codec` and `FileKind` are `#[non_exhaustive]` (as `StreamCodec`
  already was), so a variant can be added later without another breaking
  release. A downstream `match` on any of them needs a wildcard arm. The
  frontends in this workspace already had one, and LamBoot's
  `fs_backend_lamfold` matches `FoldError` and `FileKind` exhaustively, so it
  needs arms for them. `cargo semver-checks` flags exactly this
  (`enum_marked_non_exhaustive`, for those three enums).

- `verify` feature: `fsverity_digest_sha256` is replaced by
  `fsverity_digest(data, algorithm, block_log, salt)`, and `MerkleVerifier::over`
  takes the same `algorithm` after `data`. `algorithm` is the new
  `#[non_exhaustive] HashAlgorithm { Sha256, Sha512 }`. The digest type is
  `VerityDigest` (the bytes, `as_bytes()`, and the algorithm that made it) in
  place of the `Sha256Digest` alias, which is removed, and
  `MerkleVerifier::measurement` returns it. Pass `HashAlgorithm::Sha256` for
  SHA-256 as before. `cargo semver-checks` reports the removed function
  (`function_missing`) and the changed parameter count of `over`
  (`method_parameter_count_changed`); it doesn't detect the removed alias or the
  changed return type of `measurement`.

### Fixed

- The README lists a second kind of damaged zstd frame that ruzstd decodes and
  no check above it can refuse: A run-length literals section with one sequence,
  in a frame with neither a checksum nor a content size.
- The MicroLZMA decoders refuse a `props` that isn't the inverse of the span's
  first byte, where that byte was ignored. Decoding with other properties than
  the stream's can succeed with wrong bytes. A caller that passed a fixed
  `0x5d` gets an error for a volume built with other lc, lp or pb, and can pass
  `!span[0]`, as `lamfold-erofs` does.
- A gzip header that carries a CRC16 (FHCRC) is checked against it, and a
  mismatch is `FoldError::Corrupt`. The two bytes were skipped.
- An LZ4 legacy stream cut inside a block is `FoldError::Corrupt`, where the
  blocks before the cut were returned as the whole stream. As a result, data
  after a stream whose first four bytes read as a possible block size (up to
  8421520) with less than that following is refused too. A gzip member shorter
  than 560 KB is such a case.
- `decode` of xz refuses a stream that holds more than `expected_len`
  (`FoldError::FileTooLarge`) and one that's cut off, where it returned the
  first `expected_len` bytes, or what a cut stream had given, as success. Every
  codec now treats `expected_len` alike: Longer data is an error, and shorter
  data comes back at its own length.
- `read_path` returns `FoldError::Corrupt` for a file that ends before the size
  its metadata records, where it returned the shorter data as success. None of
  the frontends ends a whole file early on purpose, so a caller got a cut-off
  kernel or initrd with no error. A caller that wants what's there reads with
  `FoldFrontend::read_at`.
- `BlockCache::insert` of a block too large to keep drops what was held under
  that key, where it went on serving the old bytes.
- `BlockCache` eviction is O(log n). It walked every entry to find the oldest,
  so 100,000 inserts of 2 KiB blocks at a 64 MiB cap took 5.4 s. They take
  0.07 s.
- `decode_stream` of zstd holds the output once. ruzstd's output went into a
  buffer per frame and was copied into the result after the frame's checks, so
  a stream cost twice its size, or more while the buffers grew. It's decoded
  straight into the result now, which is reserved once at its final size. A
  200 MiB stream went from a peak of 2.8 to 2.9 times its size to 1.0. A frame
  that declares no content size and has compressed blocks, as `zstd` writes
  from a pipe, is decoded twice with ruzstd, the first time only to count its
  bytes, so such a stream takes about twice the time. With
  `codec-zstd-zrip` it isn't counted, and the result grows by doubling.
- zstd frames are checked by lamfold itself, above the decoder, in one place
  that `decode`, `decode_into` and `decode_stream` all go through. ruzstd
  accepted frames that C zstd refuses, so a corrupt block could come back as
  wrong bytes with no error. Of about 200,000 bit flips in 42 frames made by
  `zstd` 1.5.7 (every bit of the small frames, a spread of the large ones),
  ruzstd accepted 79,950 that C zstd refuses, and lamfold now accepts 3 of them
  (see the README for those). The frame header and block headers are read with
  bounded, checked code, and the decoder gets exactly the frame's bytes. Then:
  the content checksum (the low 32 bits of XXH64, written in the crate, no new
  dependency) must match the decoded bytes, the decoded size must equal the
  declared content size, a set reserved bit in the frame header or in a
  compressed block's table-modes byte is refused, so is a reserved block type, a
  block over the block maximum (the smaller of the window and 128 KiB), a frame
  that needs a dictionary, a skippable frame cut short and a window over 128
  MiB. A declared content size over the caller's buffer or cap is refused before
  any decoding. The hash runs over each piece of output as it is written, in
  one pass with no extra allocation: XXH64 does about 20 GiB/s here, against
  300 to 450 MiB/s for ruzstd, so the check costs about 2 percent of a decode.
  The error is `FoldError::Corrupt` with one of `zstd_checksum`,
  `zstd_content_size`, `zstd_reserved_bit`, `zstd_reserved_bits`, `zstd_block_type`,
  `zstd_block_size`, `zstd_sequences_header`, `zstd_literals_size`, `zstd_magic`
  or `zstd_truncated`; a window over the limit is `FoldError::Decompress`
  (`zstd_window_too_large`) and a frame that needs a dictionary is
  `FoldError::Unsupported` (`zstd_dictionary_required`).
- With ruzstd, `decode` returns an error where it used to cut a frame at
  `expected_len` without a word: a frame that decodes to more than the filesystem
  recorded is corrupt, and a frame cut short can't have its checksum checked.
  `decode_into` already did this, and so did zrip.
- A skippable frame ahead of the frame is skipped by `decode` and `decode_into`
  with ruzstd as well (it refused the block); `decode_stream` already skipped them.
  An input that holds nothing but skippable frames is refused (`zstd_truncated`),
  where C zstd decodes it to no bytes.
- A zstd frame that declares a content size of 2^64-1 is refused
  (`FoldError::FileTooLarge`), as any declared size over the caller's buffer or
  cap is. C zstd reads that value as "no size declared" and decodes the frame.
- With `codec-zstd-zrip`, a declared window over 128 MiB is refused, as ruzstd
  and C zstd's command line refuse it; zrip alone took up to 2 GiB. A
  skippable frame cut short at the end of a stream is an error rather than
  trailing bytes.
- The two `lamfold-cpio` tests that need codec features (`compressed_main_archives_read`
  and `compression_inside_compression_is_refused`) are gated on them, so
  `cargo test --workspace --no-default-features` and each codec alone pass.

- The legacy `.lzma` reader in `decode_stream` bounds the dictionary a header
  declares on its own terms, not by the caller's output cap. A header naming a
  dictionary of up to 4 GiB made the decoder try to allocate it. The first
  version of this bound took the larger of the output cap and 64 MiB, then
  compared that to the decoder's memory estimate, which adds about 22 KiB to
  the dictionary, so a stream written by `xz --format=lzma -9` or `lzma -9`
  (64 MiB) was refused whenever the cap was under about 64 MiB plus 22 KiB.
  The bound is now `DEFAULT_MAX_LZMA_DICT_BYTES` (64 MiB, the dictionary of the
  highest preset of the tools that write these streams), and it is checked
  against the header's dictionary field itself.
- Every xz and lzma entry point bounds the dictionary the stream declares,
  through one module: `decode(Codec::Xz, ..)`, `decode_stream` for xz and
  `.lzma`, and `microlzma_block_decode` (the EROFS path, whose window is
  `max(dict_size, expected_len)`). An 88-byte `.xz` stream that declared a 1 GiB
  dictionary made `decode` and `decode_stream` allocate and touch 1 GiB (a peak
  of 1026 MiB resident). It's refused as `FoldError::Decompress` before anything
  is allocated now (a peak of 8 MiB for the whole test binary). The xz paths and
  the EROFS path had no bound at all.
- The crate no longer fails to compile (E0603, "trait `Read` is private") when
  anything else in the build turns on lzma-rust2's `std` feature. It named
  `lzma_rust2::Read`, which lzma-rust2 stops exporting in that case. The
  decoders now drive lzma-rust2's sans-I/O `XzStream` and `LzmaStream`, which
  also report exactly how much input a stream used.
- A crafted LZ4 legacy stream no longer costs memory writes out of proportion
  to its size. Every block was given the full 8 MiB of room and zero-filled
  before decoding, so a 5-byte record that decodes to nothing cost an 8 MiB
  fill (13.9 microseconds per input byte, with no output). A block now gets at
  most 255 times its compressed size, the most LZ4 can expand it, up to 8 MiB.
- The verity code no longer hangs, aborts or panics on parameters a caller can
  reach. `verify_block` with more data than a block panicked in a debug build
  and looped for good in a release build. `fsverity_digest_sha256` and
  `MerkleVerifier::over` with a `block_log` of 5 or less never finished (a `block_log` of 0 allocated until the process aborted), and
  with 64 or more panicked or shifted by the wrong count. A salt over 32 bytes was cut in the descriptor
  but fully hashed. Every parameter is validated up front now: A `block_log`
  outside `MIN_BLOCK_LOG..=MAX_BLOCK_LOG` (10 to 16, 1 KiB to 64 KiB, the
  kernel's fs-verity range up to the largest page size) or a salt over
  `MAX_SALT_LEN` (32) is `FoldError::Unsupported`, and a block longer than the
  block size is `FoldError::VerifyFailed`.
- `MerkleVerifier::verify_block` no longer accepts a truncated or empty block
  whenever the missing tail is zeros. fs-verity hashes the last block of a file
  zero-padded, and the verifier didn't know the file's length, so the last byte
  of a 4097-byte file ending in zero verified as `[0x00]` and as an empty slice,
  and a second block that was zeros after offset 100 verified as its first 100
  bytes. The verifier records the file length now and requires a block to be
  exactly the length the file gives it: A full block, or, only for the last
  block, the bytes up to the end of the file. A mismatch is
  `FoldError::VerifyFailed("block length mismatch")`. The `node` argument is
  still ignored (the verifier is for one file), which the docs say now.

### Added

- `microlzma_block_decode_prefix_into_with_dict_limit`: decodes the first
  `out.len()` bytes of a MicroLZMA stream that holds more, and stops without
  checking where the stream ends. The `_into` functions insist that the stream
  decodes to exactly the buffer, which a pcluster that two EROFS files share
  doesn't (one file takes the start of it), and the end check of the decoder
  rejected the prefix. The erofs frontend uses it for deduplicated pclusters.

- `DEFAULT_MAX_LZMA_DICT_BYTES` (64 MiB, the dictionary of the highest preset
  of the tools that write these streams) and `decode_stream_with_dict_limit`,
  which takes the dictionary cap as an argument. `decode_stream` keeps its
  signature and uses the default. The cap is independent of the output cap.
- `decode_with_dict_limit` and `microlzma_block_decode_with_dict_limit`, which
  take the dictionary cap as an argument like `decode_stream_with_dict_limit`
  does. `decode` and `microlzma_block_decode` keep their signatures and use
  `DEFAULT_MAX_LZMA_DICT_BYTES`.
- `MIN_BLOCK_LOG`, `MAX_BLOCK_LOG` and `MAX_SALT_LEN`, the verity bounds.
- `MerkleVerifier::file_len`.
- fs-verity with SHA-512, through the same `fsverity_digest` and
  `MerkleVerifier` as SHA-256, with no new dependency (`sha2` has both). The
  digest is the hash of the fs-verity descriptor, which carries the algorithm's
  id, and the salt pads to 128 bytes for SHA-512 where SHA-256 pads to 64. Every
  digest was checked against `fsverity digest` (fsverity-utils 1.6) for both
  algorithms at every block size from 1 KiB to 64 KiB, with no salt, a 13-byte
  and a 32-byte salt, and files of 0 bytes, 1 byte, one block, one block plus
  one, three blocks and a bit, a large file and a sparse one (294 digests).
- A dm-verity hash tree reader and verifier (`verify` feature):
  `DmVeritySource::open(data, hash, params, root)` is a `BlockSource` over the
  data of a dm-verity device whose every read is checked against the tree, up
  to a root hash the caller supplies and trusts. `DmVerityParams` takes the
  kernel table's parameters or reads the `veritysetup` superblock
  (`DmVerityParams::from_superblock`, the `"verity\0\0"` header at any offset).
  `DmVerityParams` is `#[non_exhaustive]`: Build it with `DmVerityParams::new`
  and `with_version`, `with_salt` and `with_hash_start`, not a struct literal.
  Version 1 (salt prepended) and version 0 (salt appended) are supported;
  SHA-256 and SHA-512 are, and any other algorithm in a superblock is
  `FoldError::Unsupported`. Block sizes run from 512 bytes to 64 KiB
  (`DM_VERITY_MIN_BLOCK_LOG` to `DM_VERITY_MAX_BLOCK_LOG`), a range of its own,
  apart from fs-verity's 1 KiB floor. Memory is one data block plus one hash
  block per tree level, each hash block is verified once and kept, and a
  tamper in any level, a wrong root, a short source or an overflowing geometry
  is an error. There is no signature verification and no forward error
  correction: A block that fails its hash is an error, never repaired. The
  oracle is `veritysetup` 2.7.5: 116 hash trees it built (both algorithms,
  block sizes 512, 1024, 4096 and 65536 for data and hash blocks, with and
  without salt, with a superblock at several offsets and with
  `--no-superblock`, versions 0 and 1, from one data block to trees of four
  levels with exactly full and partly full top blocks) all verify, and a flipped
  bit in the data, in every hash block of small trees, in a spread of large
  ones, in the root and in the meaningful superblock fields is refused.
- `codec-zstd-zrip`, an **experimental** cargo feature, off by default and not in
  the default set: zstd decoding through zrip 0.8 (MIT, `alloc` only, no
  `unsafe`) in place of ruzstd, behind the same `decode`, `decode_into` and
  `decode_stream`. **zrip isn't packaged in Debian**, so the Debian and default
  builds stay on ruzstd; the feature needs Rust 1.89. The decoders agree on
  every byte of 294 frames made by `zstd` 1.5.7, and, since lamfold checks the
  frame itself (see Fixed), on which damaged frames they refuse. They differ
  only in the error they give, in how fast they are, and in the corrupt
  Huffman streams the README lists, which zrip refuses and ruzstd doesn't.
- `VerityDigest` compares in constant time (an in-house loop, no `subtle`
  dependency), builds from bytes or hex (`VerityDigest::new`, `from_hex`), and
  prints as lowercase hex (`{:x}`). `HashAlgorithm::digest_len`, `name` and
  `from_name` are public.
- `decode_into` and `decode_into_with_dict_limit` decode into a caller's
  `&mut [u8]` and return the length written, for every `Codec`. Nothing is
  allocated for the output, and the buffer needs no zeroing, so a frontend can
  reuse one buffer across blocks. The buffer must be at least as long as the
  decompressed data and no longer than `MAX_DECOMPRESSED_BLOCK_BYTES`. One that
  is too short is `FoldError::FileTooLarge { size: len + 1, max: len }`, the
  error `decode_stream` gives for output past its cap, never a panic or a
  silently truncated block. (`decode` still stops quietly at `expected_len` for
  zstd and xz.) `lz4_block_with_dict_into`, `microlzma_block_decode_into` and
  `microlzma_block_decode_into_with_dict_limit` do the same for the two EROFS
  entry points, filling a buffer of the exact size. All of this is additive.

### Changed

- CI builds every feature but `codec-zstd-zrip` on the minimum Rust, 1.88, and
  builds and tests that one on stable. The feature needs Rust 1.89, as the
  README's feature table says.
- The `lzma-rust2` requirement is `>=0.25.0, <0.28` (was `^0.19.0`, which
  meant 0.19 only), and the lock moves to 0.27.0. 0.25.0 is the first release
  whose sans-I/O decoders take a memory limit. Tested at 0.25.0, 0.26.1 and
  0.27.0.
- An xz block that chains more than one non-LZMA2 filter (for example two
  branch converters) is refused; lzma-rust2's sans-I/O decoder takes one
  filter before LZMA2, which covers what `xz` and `mksquashfs` write.
- The unused `zerocopy` dependency is gone. No source file used it; it stays
  in a build only beneath `lzokay`, which depends on it. The README, the crate
  docs and `NOTICE` no longer say it does the parsing, `NOTICE` no longer lists
  `heapless` (never a dependency), and it lists `sha2` and what sits under it.
- The `sha2` lock moves from 0.11.0 to 0.11.3, and the minimum supported Rust
  version is 1.88 (was 1.87) because 0.11.3 declares it. The `sha2` requirement
  is still `^0.11.0`. 0.11.3 still raises the future-incompatibility warning
  that 0.11.0 did when building for x86_64-unknown-uefi ("enabling the `sse`
  target feature on the current target is unsupported", in sha2's
  `x86_sha.rs`); that's sha2's code, not lamfold's.
- The README, the crate docs and the `std` feature comment say what the default
  features are: `std` is in the default set and only switches off `no_std`, and
  the crate uses nothing from it, so `default-features = false` gives `no_std` +
  `alloc` (what LamBoot depends on). The stale text that called zstd, xz and lzo
  "declared" and counted 18 tests is corrected: All five codecs are wired and
  tested.
- Development only, not in the published crate: Fuzz targets for the substrate
  decoders and for every frontend, a long-campaign runner and a crash triage
  script, regression seeds for each fix under `fuzz/regression/`, and CI jobs
  that deny panic sites in library code (clippy `unwrap_used`, `expect_used`,
  `panic`, `todo`, `unimplemented`, `unreachable`) and run each fuzz target for
  60 seconds.
- The frontend fixes since 0.1.5 need no substrate change. They are recorded in
  the changelogs of lamfold-erofs, -romfs, -squash and -udf.

## [0.1.5] - 2026-10-15

### Added

- `decode_stream` and `StreamCodec`: Decode a whole compressed stream whose
  size isn't recorded anywhere (gzip with its CRC-32 and size trailer checked,
  zstd frames and skippable frames, xz, the legacy `.lzma` format and LZ4
  legacy frames), refusing output past a caller's cap, and report how much
  input the stream used so the caller can continue after it.
  `StreamCodec::sniff` recognises a stream by its magic, bzip2 and lzop
  included (those are refused). lamfold-cpio uses it for compressed initramfs
  members.

## [0.1.4] - 2026-10-15

### Changed

- Dependencies are minimums at the versions in the Debian archive instead of
  exact pins, so Debian builds lamfold against whatever its archive holds and
  crates.io users get bug-fix releases (`miniz_oxide` 0.9.1, `lz4_flex`
  0.13.0, `lzokay` 2.0.1, `sha2` 0.11.0). Exact pins also forced every
  consumer down to them: LamBoot's `lz4_flex` went from 0.13.1 back to
  0.13.0.
- `lzma-rust2` 0.16.4 to 0.19.0, the version in Debian's archive. The LZMA
  and xz call sites are unchanged.

## [0.1.3] - 2026-10-15

### Security

- ruzstd 0.9.1, the first release with the fix for RUSTSEC-2026-0344, in place
  of the exact 0.8.3 pin. The requirement is now a caret from 0.9.1. The zstd
  codec's call sites are unchanged.

### Changed

- The description names Lamco Development LLC, the README gains website,
  documentation, install and contributing sections, and CI also runs weekly.

## [0.1.2] - 2026-08-19

### Changed

- Dependencies aligned with the versions in the Debian archive.

## [0.1.1] - 2026-06-06

### Added

- `microlzma_block_decode`, for EROFS MicroLZMA pclusters.

## [0.1.0] - 2026-06-06

First 0.1.x release: the codec registry, block cache, bounded reads, the
frontend trait and the verifier seam. (0.0.1 and 0.0.2 were the same stack
before it moved to 0.1.x so that caret requirements work.)
