# lamfold

[![Crates.io](https://img.shields.io/crates/v/lamfold.svg)](https://crates.io/crates/lamfold)
[![Docs.rs](https://docs.rs/lamfold/badge.svg)](https://docs.rs/lamfold)
[![CI](https://github.com/lamco-admin/lamfold/actions/workflows/ci.yml/badge.svg)](https://github.com/lamco-admin/lamfold/actions/workflows/ci.yml)
[![Website](https://img.shields.io/badge/website-lamco.ai-blue.svg)](https://lamco.ai/open-source/lamboot-filesystems/lamfold/)

> `no_std` read-only media filesystem **stack**: The substrate core.

- **Website:** [lamfold on lamco.ai](https://lamco.ai/open-source/lamboot-filesystems/lamfold/), part of [LamBoot](https://lamco.ai/products/lamboot/), the bootloader lamfold is written for
- **Documentation:** [docs.rs/lamfold](https://docs.rs/lamfold) and the [LamBoot docs](https://lamco.ai/products/lamboot/docs/)
- **Repository:** [github.com/lamco-admin/lamfold](https://github.com/lamco-admin/lamfold)
- **Changelog:** [CHANGELOG.md](https://github.com/lamco-admin/lamfold/blob/main/crates/lamfold/CHANGELOG.md)
- **Company:** [Lamco Development LLC](https://lamco.ai/)

A layered, integrity-verifying, read-only filesystem stack: a shared substrate
under thin, clean-room format frontends (the *flock*). The name is a sheepfold, the
enclosure that holds the flock of formats, and the layered, recursive structure it
reads.

**This crate is the substrate.** Format frontends (`lamfold-iso`, `-udf`,
`-squash`, `-erofs`, …) live in their own crates and depend on this one.

## What the substrate provides

| Component | State |
| --------- | ----- |
| `read_cap`: bounded-allocation hardening (no OOM on hostile sizes) | ✅ done + tested |
| `BlockCache`: immutable decompressed-block LRU, one per volume, for a frontend or host that wants one | ✅ done + tested |
| `codec` registry: **deflate (raw+zlib), lz4 (block), zstd, xz, lzo**, with a cap on the dictionary an xz or lzma stream may declare | ✅ all five wired + round-trip tested |
| `stream`: `decode_stream` for a whole stream of unknown size (gzip, zstd, xz, legacy `.lzma`, LZ4 legacy frames), capped, reporting the input it used; `StreamCodec::sniff` | ✅ since 0.1.5, used by `lamfold-cpio` for compressed initramfs members |
| `BlockSource` / `SliceSource`: the byte source | ✅ done + tested |
| `FoldFrontend` trait: the flock contract | ✅ defined |
| `decode_into` and friends: decode into a caller's buffer, for every codec | ✅ additive, tested against the `Vec` API |
| `resolve`, `read_path`, `read_dir_path`, `metadata_path`: access by path over any frontend, following up to 40 symlinks, `..` and a trailing `/` as Linux does, never above the volume root, within 4096 components and 1024 levels | ✅ done + tested |
| `Verifier` (the shepherd) seam + `NoVerifier` | ✅ seam in, with fs-verity (SHA-256 and SHA-512) and dm-verity behind it |
| `fsverity_digest` and `MerkleVerifier`: fs-verity file digests, byte-identical to `fsverity digest` | ✅ both algorithms, 1 KiB to 64 KiB blocks, checked against fsverity-utils |
| `DmVeritySource`: a dm-verity hash tree reader over any `BlockSource`, against a root hash you trust | ✅ checked against `veritysetup` |

Verified: builds with default features **and** `--no-default-features` (genuine
`no_std` + `alloc`, for the UEFI targets too); the unit and integration tests
pass with every codec round-tripping; `#![forbid(unsafe_code)]`.

## Codecs (all permissive `no_std`, opt-in per cargo feature)

`miniz_oxide` (deflate/zlib), `lz4_flex` (lz4 block), `ruzstd` (zstd), `lzma-rust2`
(xz/lzma), `lzokay` (lzo), and `sha2` for the `verify` feature. The pinned set has
zero copyleft anywhere in the tree.

`decode(codec, input, expected_len)` treats `expected_len` as the most the block
may decompress to, for every codec: Longer data is an error, never a prefix, and
shorter data comes back at its own length, so compare the lengths where the
filesystem records an exact one.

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
| `codec-zstd-zrip` | **no** | **Experimental.** zstd through `zrip` in place of `ruzstd`. Needs Rust 1.89 (see below) |

### `codec-zstd-zrip` (experimental, off by default)

`codec-zstd-zrip` decodes zstd with [zrip](https://crates.io/crates/zrip) 0.8
(MIT, `alloc` only, no `unsafe` anywhere in the build, about three to four times faster
than ruzstd in our measurements) behind the same `decode`, `decode_into` and
`decode_stream`. It is **experimental**, and **zrip isn't packaged in Debian**
(it is four crates, one maintainer, a few months old), so the Debian build and
the default build stay on ruzstd. It needs Rust 1.89, one more than the crate's
1.88. With both `codec-zstd` and `codec-zstd-zrip` on, zrip decodes. It is not
in the default set.

Fed the same frames, the two decoders produce the same bytes. We ran 294 frames
made by the system `zstd` 1.5.7 (levels -5 to 22, with and without checksums
and content sizes, `--long`, small blocks, 0 bytes to 400 KB, text, random,
zeros and mixed data), and 1,856 more (every level from 1 to 19, 0 to 3,000
bytes, and 2 and 5 MiB at levels 3 and 19), and every one decodes identically;
lamfold doesn't support dictionaries, so none were tried. Both go through the
frame checks below, so a damaged frame gets the same verdict from either, with
the Huffman exception listed there. Their errors differ in wording (zrip's own
checks fire first, as `FoldError::Decompress("zstd read failed")`), and zrip is
about three to four times faster.

## zstd frame checks

ruzstd accepts frames that C zstd refuses: a content checksum that doesn't match,
a content size the frame doesn't produce, a set reserved bit, and some corrupt
sequences. Left alone, a damaged block comes back as wrong bytes with no error. So
lamfold reads each frame itself before the decoder sees it (RFC 8878), for
`decode`, `decode_into` and `decode_stream` alike, and with either decoder.

What is refused, and why each is checkable without decoding:

| Check | What it catches |
| ----- | --------------- |
| Content checksum | A wrong checksum, and any flipped bit in the data, tables or sequences of a frame that carries one (the `zstd` tool writes one by default). XXH64 is written in the crate and checked against the tool's own frames. |
| Content size | A frame that decodes to other than the size its header declares, and a declared size over the caller's buffer or cap (refused before decoding) |
| Header | The reserved descriptor bit; a dictionary id other than 0 (no dictionaries); a window over 128 MiB; a frame that is cut short anywhere |
| Block headers | The reserved block type; any block over the block maximum (the smaller of the window and 128 KiB); a missing last block |
| Compressed block | Reserved bits in the table-modes byte; a literals section or sequences header that runs past the block; bytes after a block with no sequences |

The checks cost about 2 percent of a ruzstd decode (XXH64 runs at about 20 GiB/s,
against 300 to 450 MiB/s for ruzstd), in one pass over the output as it is
written, with no extra allocation. zrip checks the checksum itself, so lamfold
doesn't hash twice with it. The UEFI release build grows by 2 KiB (x86_64) and
1.5 KiB (aarch64) with ruzstd, and by 0.5 KiB and 1 KiB with zrip.

**What the checks can't catch.** Anything only the decoder can see stays the
decoder's to refuse, and ruzstd is more lenient than C zstd there. Two classes
have been found, in both of which ruzstd decodes a damaged frame and C zstd
refuses it ("Data corruption detected"):

- A Huffman-coded literals stream whose last bits aren't used the way C zstd
  requires. In about 200,000 bit flips in 42 frames made by `zstd`, lamfold
  accepted 3, all in one frame with no checksum, and the bytes can differ from
  the original.
- A block with a run-length literals section and one sequence coded with the
  predefined tables. A second run of random damage against libzstd 1.5.7 found
  5 such frames, with neither a checksum nor a content size: One decodes to
  300,012 bytes where the original held 300,000.
  [`tests/zstd_frame_checks.rs`](https://github.com/lamco-admin/lamfold/blob/main/crates/lamfold/tests/zstd_frame_checks.rs) pins the five as accepted, so a change in the
  decoder shows up.

A checksum catches both (it covers the output). A content size catches damage
that changes the length, which the second class does. A frame with neither has
nothing to be held against. Whether ruzstd accepts other kinds (a bad offset, a
bad FSE table) is for the fuzz target `fuzz_zstd_frame_checks` to find, and any
it finds are listed here. **Write the frames with the content checksum on** if
the data has to be trusted: The `zstd` tool does by default, and libzstd's
one-shot call does not. With `codec-zstd-zrip` the decoder refuses both classes.

What is deliberately accepted that C zstd's command line refuses: bytes after the
last frame. A filesystem pads a compressed block to its own boundary, so
`decode` and `decode_into` read the first frame and ignore the rest, and
`decode_stream` returns how many bytes the frames took and leaves the rest for
the caller. What lamfold refuses that C zstd's library accepts: a window over
128 MiB (the library's one-shot call takes it; its command line refuses it
without `--long`), the legacy formats v0.2 to v0.7 (magic 0xFD2FB522 to
0xFD2FB527), an input with no frame but skippable ones (C decodes it to no
bytes), and a frame that declares a content size of 2^64-1. C zstd, library and
command line alike, uses that value for "no size declared", so it decodes the
frame whatever it holds. RFC 8878 makes the field the decoded size, so lamfold
refuses it: As `FoldError::FileTooLarge` against the caller's buffer or cap, like
any declared size over it.

The evidence is [`tests/zstd_frame_checks.rs`](https://github.com/lamco-admin/lamfold/blob/main/crates/lamfold/tests/zstd_frame_checks.rs) and its fixtures, and the
[`zstd_leniency`](https://github.com/lamco-admin/lamfold/blob/main/fuzz/tools/zstd_leniency.rs) tool in `fuzz/tools`, which tabulates ruzstd, zrip, C zstd and
lamfold on the same damaged frames.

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
  checks blocks of one file as a frontend reads them. `MerkleVerifier::over`
  takes the content and the digest **you** trust, and refuses content that
  doesn't have that digest. The digest is the whole of the trust: Take it from a
  signed kernel command line, a signed manifest or your own signed binary, never
  from the same disk as the content. Block sizes are 1 KiB to 64 KiB.
- `DmVeritySource::open(data, hash, params, root)` is a `BlockSource` over the
  data of a dm-verity device. Every read is checked against the hash tree on
  `hash`, up to `root`, the root hash **you** supply and trust. Parameters come
  from the kernel table's fields or from the `veritysetup` superblock
  (`DmVerityParams::from_superblock`), or are built with `DmVerityParams::new`
  and its `with_` methods. Version 1 and 0 formats, SHA-256 and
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

Decode one compressed block with the codec its filesystem names, and the most it
may decompress to:

```rust
use lamfold::{decode, Codec};

fn inflate(block: &[u8], max_len: usize) -> lamfold::Result<Vec<u8>> {
    decode(Codec::Zlib, block, max_len)
}
```

A format frontend such as [`lamfold-iso`](https://crates.io/crates/lamfold-iso)
or [`lamfold-erofs`](https://crates.io/crates/lamfold-erofs) builds on this crate;
its README shows how to open a volume and read a file.

Frontends depend on it with a caret requirement, so a substrate patch release
reaches the published frontends without republishing them ([RELEASING.md](https://github.com/lamco-admin/lamfold/blob/main/RELEASING.md)).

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

## Contributing

Issues and pull requests are welcome at
[github.com/lamco-admin/lamfold](https://github.com/lamco-admin/lamfold).

## License

MIT OR Apache-2.0, at your option, copyright Lamco Development LLC. The license
texts are [LICENSE-MIT](https://github.com/lamco-admin/lamfold/blob/main/LICENSE-MIT) and
[LICENSE-APACHE](https://github.com/lamco-admin/lamfold/blob/main/LICENSE-APACHE).
