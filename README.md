# lamfold

> A `no_std`, integrity-verifying **read-only media filesystem stack**: a shared
> substrate under thin, clean-room format frontends.

This is a **metacrate workspace** (one repo, many published crates). The name is a sheepfold, the
enclosure holding the *flock* of formats, and the layered, recursive structure it
reads. Every frontend reads over a `lamfold::BlockSource` and implements
`lamfold::FoldFrontend`, so a volume can sit inside another volume (an `.iso` in a
partition, a SquashFS root inside the ISO). [LamBoot](https://lamco.ai/products/lamboot/),
the bootloader lamfold is written for, is its first consumer.

- **Website:** [LamBoot filesystem crates on lamco.ai](https://lamco.ai/open-source/lamboot-filesystems/), part of [LamBoot](https://lamco.ai/products/lamboot/)
- **Documentation:** [docs.rs/lamfold](https://docs.rs/lamfold), one page per crate
- **Repository:** [github.com/lamco-admin/lamfold](https://github.com/lamco-admin/lamfold)
- **Changelogs:** One per crate, in `crates/NAME/CHANGELOG.md` ([lamfold](https://github.com/lamco-admin/lamfold/blob/main/crates/lamfold/CHANGELOG.md))
- **Company:** [Lamco Development LLC](https://lamco.ai/)

## Crates

| Crate | Role | Reads | Refuses |
| ----- | ---- | ----- | ------- |
| [`lamfold`](https://crates.io/crates/lamfold) | Substrate core: codecs, block cache, bounded parsing and read caps, the `FoldFrontend` trait, path resolution, the integrity seam | deflate, zlib, lz4, zstd, xz, legacy lzma and lzo; whole streams of unknown size (`decode_stream`); fs-verity (SHA-256 and SHA-512) and dm-verity | zstd frames C zstd refuses, xz and lzma dictionaries over 64 MiB, a verity digest that doesn't match the trusted one |
| [`lamfold-iso`](https://crates.io/crates/lamfold-iso) | Optical media | ISO 9660 with Rock Ridge (names, symlinks, `PX` permissions, `CL`/`PL`/`RE` relocation), Joliet, El Torito, zisofs version 1 | zisofs2 (`Unsupported`), logical block sizes other than 512, 1024 and 2048, listings and extents past the caps; extended attribute records are skipped |
| [`lamfold-udf`](https://crates.io/crates/lamfold-udf) | UDF (ECMA-167, OSTA) | Block sizes 512 to 4096, anchors at sector 256 and the backups, partition maps, File Entries and Extended File Entries, symlinks, permission bits | Sparable, VAT and metadata partitions and more than one partition (`Unsupported`); descriptors with a bad tag |
| [`lamfold-squash`](https://crates.io/crates/lamfold-squash) | SquashFS 4.0, the live-ISO root | gzip, xz (every branch filter), zstd, lz4 and lzo; directory-index lookups; byte-capped caches; attributes, xattrs, the export table; an image at a byte offset | Other versions and legacy lzma1 (`Unsupported`), a bad superblock, bad names, a directory that isn't a tree |
| [`lamfold-erofs`](https://crates.io/crates/lamfold-erofs) | EROFS and the shepherd (fs-verity block gating) | Uncompressed and lz4, lzma, deflate and zstd; fragments, ztailpacking, the packed inode; the 48-bit layout and metabox; extra devices; block sizes to 64 KiB; composefs; an image at a byte offset; a `ReadPolicy` for limits | Unknown incompatible features, block sizes over 64 KiB, chunk-based directories, composefs files whose data is in the object store, a bad superblock checksum |
| [`lamfold-cramfs`](https://crates.io/crates/lamfold-cramfs) | Legacy compressed ROM | Little-endian cramfs, per-page zlib, symlinks | Big-endian images, `EXT_BLOCK_POINTERS`, unknown superblock flags, padded images, block pointers that run backward or past the image |
| [`lamfold-romfs`](https://crates.io/crates/lamfold-romfs) | Minimal embedded filesystem | Linux romfs (`-rom1fs-`), hard links, symlinks | Looping directory chains, directories over 1,048,576 headers, symlink targets over 4096 bytes |
| [`lamfold-cpio`](https://crates.io/crates/lamfold-cpio) | Initramfs | Chained newc and CRC archives, odc and binary archives, gzip, zstd, xz, lzma and lz4 members, as the kernel unpacks them | bzip2 and lzop members, input that isn't an archive or is cut short, trees past 262,144 entries, 524,288 records or 32 MiB of names |

Each frontend is a thin member that depends on `lamfold` and contains only on-disk
structure parsing: Codecs, caching, bounded parsing and verification come from the
substrate. Each member publishes as its own crate (Debian and crates.io
granularity) while the workspace builds and tests them together. The workspace has
461 tests (496 with every feature on), checked against images from the real tools
(`mksquashfs`, `mkfs.erofs`, `xorriso`, `mkudffs`, `genromfs`, GNU `cpio` and others).

## Use

Each crate is on [crates.io](https://crates.io/crates/lamfold) and [docs.rs](https://docs.rs/lamfold). Add the ones you need:

```sh
cargo add lamfold-iso                 # ISO 9660, Rock Ridge, Joliet, El Torito, zisofs
cargo add lamfold-erofs               # EROFS and fs-verity gating
cargo add lamfold-udf lamfold-squash lamfold-cramfs lamfold-romfs lamfold-cpio
cargo add lamfold                     # the substrate core, for codecs or your own frontend
```

A `no_std` build (a bootloader) turns off the default features and picks the codecs
it needs, for example `cargo add lamfold-erofs --no-default-features --features
verity,lz4`. Every crate builds `no_std` with `alloc`.

The minimum supported Rust version is 1.88. The experimental `codec-zstd-zrip`
feature of `lamfold` (off by default) needs 1.89, because zrip does.

## Behavior you can rely on

- **`Metadata::mode` is the permission bits only** (`mode & 0o7777`, setuid, setgid
  and sticky included) in every frontend, and the file type is `kind`. A format
  that stores none reports what it can: romfs gives 0644, 0755 for an executable
  and 0777 for a symlink, and iso gives 0 on a volume without Rock Ridge.
  `SquashFs::attributes` carries the full `st_mode` with the file type.
- **Paths resolve like Linux.** `resolve`, `read_path`, `read_dir_path` and
  `metadata_path` follow `..` (the volume root is the limit), a trailing `/` or
  `/.` after a non-directory is `NotDirectory`, and up to 40 symlinks are followed,
  within 4096 components and 1024 levels.
- **Allocations driven by on-disk values are bounded and fallible.** A size or
  count from an image is checked against a cap before anything is allocated, and an
  allocation that fails is an `Io` error. A hostile image gets an error, not an
  abort or gigabytes of memory.
- **No `unsafe`.** Every crate is `#![forbid(unsafe_code)]`.
- **Errors say why.** `FoldError`, `Codec` and `FileKind` are `#[non_exhaustive]`,
  so match them with a wildcard arm. `Corrupt` means the image is damaged and
  `Unsupported` means it is valid but uses something the reader doesn't read.
  Damage comes back as one of these and not as wrong data, apart from the zstd
  frames the `lamfold` README lists. A short file is an error from `read_path`.
- **Integrity is anchored outside the media.** `MerkleVerifier::over` and
  `DmVeritySource::open` take the digest or root hash you trust and refuse content
  that doesn't match it. A digest read from the same disk as the content anchors
  nothing.

## Build / test (whole workspace)

```bash
cargo test                                   # all members
cargo build --no-default-features            # no_std check
cargo clippy --all-targets -- -D warnings
```

The pinned, all-permissive dependency set lives once in the workspace root's
`[workspace.dependencies]` (zero copyleft in the tree).

## Contributing

Issues and pull requests are welcome at
[github.com/lamco-admin/lamfold](https://github.com/lamco-admin/lamfold).

## License

MIT OR Apache-2.0, at your option, copyright Lamco Development LLC. The license
texts are [LICENSE-MIT](https://github.com/lamco-admin/lamfold/blob/main/LICENSE-MIT) and
[LICENSE-APACHE](https://github.com/lamco-admin/lamfold/blob/main/LICENSE-APACHE).
