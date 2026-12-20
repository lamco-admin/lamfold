# lamfold

[![Crates.io](https://img.shields.io/crates/v/lamfold.svg)](https://crates.io/crates/lamfold)
[![Docs.rs](https://docs.rs/lamfold/badge.svg)](https://docs.rs/lamfold)
[![CI](https://github.com/lamco-admin/lamfold/actions/workflows/ci.yml/badge.svg)](https://github.com/lamco-admin/lamfold/actions/workflows/ci.yml)
[![Website](https://img.shields.io/badge/website-lamco.ai-blue.svg)](https://lamco.ai/products/lamboot/)

> `no_std` read-only media filesystem **stack**: The substrate core.

- **Website:** [LamBoot](https://lamco.ai/products/lamboot/), the bootloader lamfold is written for
- **Documentation:** [docs.rs/lamfold](https://docs.rs/lamfold) and the [LamBoot docs](https://lamco.ai/products/lamboot/docs/)
- **Repository:** [github.com/lamco-admin/lamfold](https://github.com/lamco-admin/lamfold)
- **Company:** [Lamco Development LLC](https://lamco.ai/)

A layered, integrity-verifying, read-only filesystem stack: a shared substrate
under thin, clean-room format frontends (the *flock*). The name is a sheepfold —
the enclosure that holds the flock of formats — and the layered/recursive
structure it reads. Spec: `the lamfold design spec`.

**This crate is the substrate (L2).** Format frontends (`lamfold-iso`, `-udf`,
`-squash`, `-erofs`, …) live in their own crates and depend on this one.

## Status — substrate core: real, building, host-tested

| Component | State |
| --------- | ----- |
| `read_cap` — bounded-allocation hardening (no OOM on hostile sizes) | ✅ done + tested |
| `BlockCache` — immutable decompressed-block LRU | ✅ done + tested |
| `codec` registry — **deflate (raw+zlib), lz4 (block), zstd, xz, lzo**, with a cap on the dictionary an xz or lzma stream may declare | ✅ all five wired + round-trip tested |
| `stream`: `decode_stream` for a whole stream of unknown size (gzip, zstd, xz, legacy `.lzma`, LZ4 legacy frames), capped, reporting the input it used; `StreamCodec::sniff` | ✅ 0.1.5, used by `lamfold-cpio` for compressed initramfs members |
| `BlockSource` / `SliceSource` — the byte source | ✅ done + tested |
| `FoldFrontend` trait — the flock contract | ✅ defined |
| `decode_into` and friends: decode into a caller's buffer, for every codec | ✅ additive, tested against the `Vec` API |
| `Verifier` (the shepherd) seam + `NoVerifier` | ✅ seam in; fs-verity (SHA-256 and SHA-512) and dm-verity landed |
| `fsverity_digest` and `MerkleVerifier`: fs-verity file digests, byte-identical to `fsverity digest` | ✅ both algorithms, 1 KiB to 64 KiB blocks, checked against fsverity-utils |
| `DmVeritySource`: a dm-verity hash tree reader over any `BlockSource`, against a root hash you trust | ✅ checked against `veritysetup` |

Verified: builds with default features **and** `--no-default-features` (genuine
`no_std` + `alloc`, for the UEFI targets too); the unit and integration tests
pass with every codec round-tripping; `#![forbid(unsafe_code)]`.

## Codecs (all permissive `no_std`, opt-in per cargo feature)

`miniz_oxide` (deflate/zlib), `lz4_flex` (lz4 block), `ruzstd` (zstd), `lzma-rust2`
(xz/lzma), `lzokay` (lzo), and `sha2` for the `verify` feature. See `the lamfold
design spec` §6 for the pinned set — zero copyleft anywhere in the tree.

## Cargo features

| Feature | In `default` | What it adds |
| ------- | :----------: | ------------ |
| `std` | yes | Only turns off `no_std`; the crate uses nothing from `std` |
| `verify` | yes | fs-verity (`fsverity_digest`, `MerkleVerifier`) and dm-verity (`DmVeritySource`), over `sha2` |
| `codec-deflate` | yes | zlib and raw deflate, and gzip in `decode_stream` (`miniz_oxide`) |
| `codec-lz4` | yes | LZ4 block, dictionary and legacy-frame decoding (`lz4_flex`) |
| `codec-zstd` | yes | zstd frames (`ruzstd`) |
| `codec-xz` | yes | xz, legacy `.lzma` and MicroLZMA (`lzma-rust2`) |
| `codec-lzo` | yes | LZO1X blocks (`lzokay`) |
| `codec-zstd-zrip` | **no** | **Experimental.** zstd through `zrip` in place of `ruzstd` (see below) |

### `codec-zstd-zrip` (experimental, off by default)

`codec-zstd-zrip` decodes zstd with [zrip](https://crates.io/crates/zrip) 0.8
(MIT, `alloc` only, no `unsafe` anywhere in the build, about three times faster
than ruzstd in the design study's measurements) behind the same `decode`, `decode_into` and
`decode_stream`. It is **experimental**, and **zrip isn't packaged in Debian**
(it is four crates, one maintainer, a few months old), so the Debian build and
the default build stay on ruzstd. It needs Rust 1.89, one more than the crate's
1.88. With both `codec-zstd` and `codec-zstd-zrip` on, zrip decodes. It is not
in the default set.

Fed the same frames, the two decoders produce the same bytes. We ran 294 frames
made by the system `zstd` 1.5.7 (levels -5 to 22, with and without checksums
and content sizes, `--long`, small blocks, 0 bytes to 400 KB, text, random,
zeros and mixed data), and every one decodes identically; lamfold doesn't
support dictionaries, so none were tried. The differences that exist, found by
cutting and bit-flipping those frames, are these:

- ruzstd accepts frames with a wrong content checksum, a wrong content size or
  corrupt sequences, which C zstd (and zrip) refuse. zrip refuses them, so a
  corrupt checksummed block is an error with zrip and wrong bytes with ruzstd.
- A frame longer than `expected_len`: `decode` with ruzstd stops there, and with
  zrip it's `FoldError::FileTooLarge`. (`decode_into` reports it with both.)
- A skippable frame ahead of the frame in a block: ruzstd refuses it, zrip skips
  it. (`decode_stream` skips them with both.)
- A declared window over 128 MiB: ruzstd refuses it, zrip takes it up to 2 GiB,
  because it decodes into the caller's buffer and doesn't allocate the window.

Every frame that ruzstd accepted and zrip refused was refused by C zstd too
(all 77 that weren't checksum failures, and a sample of 98 of the checksum
ones). None that C zstd accepts was refused by zrip, and none that ruzstd refused
was accepted by zrip except by the window rule above.

## Reading into a buffer

`decode_into(codec, input, &mut out)` writes into a buffer you own and returns
the length written, with nothing allocated. `out` must be at least as long as
the decompressed data (and no longer than `MAX_DECOMPRESSED_BLOCK_BYTES`, 16 MiB);
a shorter one is `FoldError::FileTooLarge { size: len + 1, max: len }`, never a
panic or a silently cut block. `lz4_block_with_dict_into` and
`microlzma_block_decode_into` fill a buffer of the exact size.

## Integrity: fs-verity and dm-verity

- `fsverity_digest(data, HashAlgorithm::Sha256 | Sha512, block_log, salt)` is the
  fs-verity file digest, the same bytes `fsverity digest` prints. `MerkleVerifier`
  checks blocks of one trusted file as a frontend reads them. Block sizes are
  1 KiB to 64 KiB.
- `DmVeritySource::open(data, hash, params, root)` is a `BlockSource` over the
  data of a dm-verity device. Every read is checked against the hash tree on
  `hash`, up to `root`, the root hash **you** supply and trust. Parameters come
  from the kernel table's fields or from the `veritysetup` superblock
  (`DmVerityParams::from_superblock`). Version 1 and 0 formats, SHA-256 and
  SHA-512 (any other algorithm is `FoldError::Unsupported`), 512-byte to 64 KiB
  blocks (its own range, apart from fs-verity's 1 KiB floor). Memory is one data
  block plus one hash block per tree level. The root hash covers the contents
  and the salt and block sizes, not the block count, so take `data_blocks` from
  the same trusted place as the root if the size matters.

## Deliberately not provided

- **No signature verification of a dm-verity or fs-verity root hash**, no
  CMS or PKCS#7. Signatures are verified by the kernel or systemd after the
  bootloader hands off, or the root hash arrives on a signed UKI command line,
  which Secure Boot already covers. The root hash is an input to `lamfold`,
  and where its trust comes from is the caller's decision.
- **No forward error correction (FEC).** A dm-verity block that fails its hash
  is an error and is never repaired; FEC data is ignored. Correcting a block is
  the kernel's job after the handoff.

## Installation

```sh
cargo add lamfold
```

Frontends depend on it with a caret requirement, so a substrate patch release
reaches the published frontends without republishing them (`RELEASING.md`).

## Build

```bash
cargo build              # default features: std (host), verify, and all five codecs
cargo test               # host tests
cargo build --no-default-features --features codec-deflate,codec-lz4   # no_std + alloc
```

The default feature set includes `std`, which only turns off `no_std` (the crate
uses nothing from `std`). A bootloader or other `no_std` consumer depends with
`default-features = false` and enables the codecs it needs, as LamBoot does.

**The minimum supported Rust version is 1.88** (`sha2` 0.11.3 declares it; the
`codec-zstd-zrip` feature needs 1.89).

**Build the UEFI targets with `--release`.** An unoptimized (opt-level 0) build
of anything that pulls in `sha2`, which includes `verify` and `codec-xz`, crashes
rustc's LLVM for `x86_64-unknown-uefi` and `aarch64-unknown-uefi`. Release builds
of every feature, alone or together, work:

```bash
cargo build --release -p lamfold --no-default-features --features verify,codec-xz \
    --target x86_64-unknown-uefi
```

The six-layer testing and fuzzing bar (`the lamfold design spec` §11) gates
every frontend before any "functional" claim.

## Contributing

Issues and pull requests are welcome at
[github.com/lamco-admin/lamfold](https://github.com/lamco-admin/lamfold).

## License

MIT OR Apache-2.0, copyright Lamco Development LLC.
