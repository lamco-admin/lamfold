# Changelog

All notable changes to the lamfold substrate are documented here. The format is
based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate
follows [Semantic Versioning](https://semver.org/spec/v2.0.0.html). Each frontend
crate keeps its own changelog.

## [Unreleased]

## [0.2.0] - 2026-12-22

### Breaking

- `SubstrateCtx` has no `cache` field. Build it with `verifier` alone. The cache
  was keyed by bare block numbers, so two formats that both used block 0 would
  have read each other's bytes, and no format crate ever used it. `BlockCache`
  stays public for a frontend or host that wants its own.
- `FoldError`, `Codec` and `FileKind` are `#[non_exhaustive]`, as `StreamCodec`
  already was. A `match` on any of them needs a wildcard arm, so a variant can be
  added later without another breaking release.
- `verify` feature: `fsverity_digest_sha256` is replaced by
  `fsverity_digest(data, algorithm, block_log, salt)`, which returns
  `Result<VerityDigest>`. The `Sha256Digest` alias is gone. `VerityDigest` holds
  the bytes and the algorithm that made them, and `HashAlgorithm` (`Sha256` or
  `Sha512`, `#[non_exhaustive]`) names the algorithm. Pass
  `HashAlgorithm::Sha256` for the old behavior.
- `verify` feature: `MerkleVerifier::over` is now
  `over(data, algorithm, block_log, salt, trusted) -> Result<MerkleVerifier>`.
  It returns `FoldError::VerifyFailed("fs-verity measurement mismatch")` when
  `data` doesn't measure to the `trusted` digest. It used to take whatever it
  was given as the reference, so a verifier built from tampered media passed
  every tampered block. Pass a digest from a signed source: One read from the
  same disk as the content anchors nothing. `MerkleVerifier::measurement`
  returns a `VerityDigest`. `cargo semver-checks` doesn't flag the changed return
  types.
- `resolve`, `read_path`, `read_dir_path` and `metadata_path` follow `..`, in the
  path and in symlink targets, where they returned `InvalidPath("'..' not
  supported")`. It resolves as on Linux with the volume root as the limit: `..`
  at the root stays there, after a link it's the parent of the link's target, and
  after a non-directory it's `NotDirectory`. A caller that relied on the refusal
  has to check its own paths. On-disk `..` entries are never consulted.
- A trailing `/`, `/.` or a name after a non-directory is `NotDirectory`, as on
  Linux, where `file/` used to resolve to the file. A trailing `/` after a link
  to a directory still follows it.
- `MAX_SYMLINKS` is 40, the number Linux follows, where it was 16. One resolution
  is limited to 4096 components, symlink targets included
  (`InvalidPath("path too long")`), and 1024 levels below the root
  (`InvalidPath("path too deep")`).
- `read_path` returns `Corrupt("read_path: file ends early")` for a file that
  ends before the size its metadata records. It returned the short data as
  success, so a caller got a cut-off kernel or initrd with no error. To read what
  is there, use `FoldFrontend::read_at`.
- `decode` treats `expected_len` alike for every codec: Longer data is an error
  (`FileTooLarge` for xz, a corrupt-frame error for zstd) and shorter data comes
  back at its own length. xz and zstd used to cut the output at `expected_len`
  and report success, and a cut-off xz stream returned what it had given.
- The MicroLZMA decoders refuse a `props` that isn't the inverse of the span's
  first byte. Decoding with other properties than the stream's can succeed with
  wrong bytes. A caller that passed a fixed `0x5d` gets an error for a volume
  built with other lc, lp or pb, and can pass `!span[0]`, as `lamfold-erofs` does.
- The `lzma-rust2` requirement is `>=0.25.0, <0.28`, where it was `^0.19.0`, and
  the minimum supported Rust version is 1.88, where it was 1.87, because
  `sha2` 0.11.3 declares it. `codec-zstd-zrip` needs 1.89.

### Added

- `decode_into` and `decode_into_with_dict_limit` decode into a caller's
  `&mut [u8]` and return the length written, for every `Codec`, with nothing
  allocated for the output. A buffer that's too short is `FileTooLarge`, never a
  panic or a truncated block. `lz4_block_with_dict_into`,
  `microlzma_block_decode_into` and
  `microlzma_block_decode_into_with_dict_limit` do the same for the EROFS entry
  points, and `microlzma_block_decode_prefix_into_with_dict_limit` decodes the
  first `out.len()` bytes of a stream that holds more, as a pcluster that two
  EROFS files share does.
- `DEFAULT_MAX_LZMA_DICT_BYTES` (64 MiB, the dictionary of the highest preset of
  the tools that write xz and `.lzma`) and `decode_with_dict_limit`,
  `decode_stream_with_dict_limit` and `microlzma_block_decode_with_dict_limit`,
  which take the cap as an argument. `decode`, `decode_stream` and
  `microlzma_block_decode` keep their signatures and use the default.
- fs-verity with SHA-512 through the same `fsverity_digest` and `MerkleVerifier`
  as SHA-256, with no new dependency. Digests match `fsverity digest`
  (fsverity-utils 1.6) for both algorithms at every block size from 1 KiB to
  64 KiB, with no salt and with salts of 13 and 32 bytes (294 digests).
- A dm-verity reader (`verify` feature): `DmVeritySource::open(data, hash,
  params, root)` is a `BlockSource` whose every read is checked against the hash
  tree up to a root hash the caller supplies and trusts. `DmVerityParams` takes
  the kernel table's parameters or reads a `veritysetup` superblock
  (`from_superblock`), and is `#[non_exhaustive]`: Build it with `new` and the
  `with_` methods. Versions 0 and 1, SHA-256 and SHA-512, and block sizes from
  512 bytes to 64 KiB are supported. It does no signature verification and no
  forward error correction: A block that fails its hash is an error, never
  repaired. Checked against 116 trees built by `veritysetup` 2.7.5.
- `VerityDigest` compares in constant time, builds from bytes or hex (`new`,
  `from_hex`) and prints as lowercase hex. `HashAlgorithm::digest_len`, `name` and
  `from_name`, `MIN_BLOCK_LOG`, `MAX_BLOCK_LOG`, `MAX_SALT_LEN` and
  `MerkleVerifier::file_len` are public.
- `codec-zstd-zrip`, an experimental feature that is off by default. It decodes zstd
  through zrip 0.8 in place of ruzstd, behind the same `decode`,
  `decode_into` and `decode_stream`. zrip isn't packaged in Debian, so the Debian
  and default builds stay on ruzstd, and the feature needs Rust 1.89. The two
  decoders agree on every byte of 294 frames made by `zstd` 1.5.7 and on which
  damaged frames they refuse. The README lists the corrupt Huffman streams zrip
  refuses and ruzstd doesn't.

### Changed

- zstd frames are checked by lamfold, above the decoder, for `decode`,
  `decode_into` and `decode_stream` alike. ruzstd accepted damaged frames that C
  zstd refuses, so a corrupt block could come back as wrong bytes. Of about
  200,000 bit flips in 42 frames made by `zstd` 1.5.7, ruzstd accepted 79,950 that
  C zstd refuses, and lamfold accepts 3 (the README lists them). The content
  checksum is verified and the decoded size must equal the declared one. Errors
  are `Corrupt` with `zstd_checksum`, `zstd_content_size`, `zstd_reserved_bit`,
  `zstd_reserved_bits`, `zstd_block_type`, `zstd_block_size`,
  `zstd_sequences_header`, `zstd_literals_size`, `zstd_magic` or
  `zstd_truncated`, plus `Decompress("zstd_window_too_large")` and
  `Unsupported("zstd_dictionary_required")`. The check costs about 2 percent of a
  decode.
- `decode_stream` of zstd holds the output once, where it kept a buffer per frame
  and copied it into the result: A 200 MiB stream peaks at 1.0 times its size
  instead of 2.8 to 2.9. A frame with compressed blocks and no declared content
  size (what `zstd` writes from a pipe) is decoded twice with ruzstd, the first
  time only to count, so such a stream takes about twice as long. With
  `codec-zstd-zrip` it isn't counted.
- `BlockCache` eviction is O(log n), where it walked every entry. 100,000 inserts
  of 2 KiB blocks at a 64 MiB cap took 5.4 s and take 0.07 s.
- The decoders drive lzma-rust2's sans-I/O `XzStream` and `LzmaStream`, so the
  crate compiles when anything else in the build turns on lzma-rust2's `std`
  feature, where it failed with E0603. They also report exactly how much input a
  stream used.
- An xz block that chains more than one non-LZMA2 filter is refused. lzma-rust2's
  sans-I/O decoder takes one filter before LZMA2, which covers what `xz` and
  `mksquashfs` write.
- The `zerocopy` dependency is gone (only `lzokay` still pulls it in), and the
  `sha2` lock moves to 0.11.3.
- The README, the crate docs and `NOTICE` say what the default features are:
  `std` only switches off `no_std`, so `default-features = false` gives `no_std`
  plus `alloc`.

### Fixed

- A gzip header that carries a CRC16 (FHCRC) is checked against it, and a
  mismatch is `Corrupt("gzip_header_crc")`. The two bytes were skipped.
- An LZ4 legacy stream cut inside a block is `Corrupt("lz4_legacy_truncated")`,
  where the blocks before the cut were returned as the whole stream. Data after a
  stream whose first four bytes read as a possible block size (up to 8421520)
  with less than that following is refused too. A gzip member shorter than
  560 KB is such a case.
- `BlockCache::insert` of a block too large to keep drops what was held under
  that key, where it went on serving the old bytes.
- With ruzstd, a skippable frame ahead of the frame is skipped by `decode` and
  `decode_into`, as `decode_stream` already did. An input of nothing but
  skippable frames is refused (`zstd_truncated`), where C zstd decodes it to no
  bytes. A frame that declares a content size of 2^64-1 is refused
  (`FileTooLarge`), as any size over the caller's buffer or cap is.
- With `codec-zstd-zrip`, a declared window over 128 MiB is refused, as ruzstd
  and C zstd's command line refuse it (zrip alone took up to 2 GiB), and a
  skippable frame cut short at the end of a stream is an error.
- `MerkleVerifier::verify_block` no longer accepts a truncated or empty block
  whenever the missing tail is zeros. The verifier records the file's length and
  requires a full block or, for the last block only, exactly the bytes to the end
  of the file. A mismatch is `VerifyFailed("block length mismatch")`. The `node`
  argument is still ignored, since a verifier is for one file.

### Hardening

- Every xz and lzma entry point bounds the dictionary the stream declares
  (`decode`, `decode_stream` for xz and `.lzma`, and `microlzma_block_decode`),
  and refuses a larger one as `Decompress("lzma dictionary over the limit")`
  before anything is allocated. An 88-byte `.xz` stream that declared 1 GiB used
  to make `decode` touch 1 GiB. The legacy `.lzma` header's dictionary field is
  checked against the cap itself, so a stream from `xz --format=lzma -9` (64 MiB)
  reads whatever the output cap is.
- fs-verity parameters are validated up front. A `block_log` outside
  `MIN_BLOCK_LOG..=MAX_BLOCK_LOG` (10 to 16) or a salt over `MAX_SALT_LEN` (32
  bytes) is `Unsupported`, and a block longer than the block size is
  `VerifyFailed`. Before, `verify_block` with too much data panicked in a debug
  build and looped for good in a release build, a `block_log` of 5 or less never
  finished, and 64 or more panicked or shifted by the wrong count.
- A crafted LZ4 legacy stream no longer costs memory writes out of proportion to
  its size. A block gets at most 255 times its compressed size, up to 8 MiB,
  where each was given 8 MiB and zero-filled (a 5-byte record cost an 8 MiB fill).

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
