# lamfold-cpio

[![Crates.io](https://img.shields.io/crates/v/lamfold-cpio.svg)](https://crates.io/crates/lamfold-cpio)
[![Docs.rs](https://docs.rs/lamfold-cpio/badge.svg)](https://docs.rs/lamfold-cpio)
[![CI](https://github.com/lamco-admin/lamfold/actions/workflows/ci.yml/badge.svg)](https://github.com/lamco-admin/lamfold/actions/workflows/ci.yml)
[![Website](https://img.shields.io/badge/website-lamco.ai-blue.svg)](https://lamco.ai/open-source/lamboot-filesystems/lamfold-cpio/)

> The initramfs and cpio frontend of the [`lamfold`](https://crates.io/crates/lamfold) read-only media
> stack.

Reads over a `lamfold::BlockSource` and implements `lamfold::FoldFrontend`, so an
initramfs reads like a filesystem.
cpio is a flat `(header, path, data)` stream; this frontend folds it into a
directory tree.

- **Website:** [lamfold-cpio on lamco.ai](https://lamco.ai/open-source/lamboot-filesystems/lamfold-cpio/), part of [LamBoot](https://lamco.ai/products/lamboot/), the bootloader lamfold is written for
- **Documentation:** [docs.rs/lamfold-cpio](https://docs.rs/lamfold-cpio) and the [LamBoot docs](https://lamco.ai/products/lamboot/docs/)
- **Repository:** [github.com/lamco-admin/lamfold](https://github.com/lamco-admin/lamfold)
- **Changelog:** [CHANGELOG.md](https://github.com/lamco-admin/lamfold/blob/main/crates/lamfold-cpio/CHANGELOG.md)
- **Company:** [Lamco Development LLC](https://lamco.ai/)

## What it reads

| Layer | State |
| ----- | ----- |
| **Initramfs chains**: Several newc or CRC archives back to back, with the zero padding between them, as initramfs-tools and dracut write them | Read, as the kernel unpacks them |
| **Hard links** (newc stores the data once, on the last link) | Every link reads the data |
| **CRC archives** (`070702`) | Regular files' checksums verified |
| **odc and old binary archives** (single archive, through `cpio_reader`) | Read |
| Tree construction (explicit and path-implied directories; a symlink in the middle of a record name is followed and a `..` is the parent, stopping at the root, as the kernel does while unpacking), regular files as zero-copy views, symlinks via `read_link` | Read |
| **A compressed archive in the chain** (gzip, zstd, xz, legacy `.lzma` and LZ4 legacy frames from `lz4 -l`, what the kernel accepts) | Decoded with `lamfold::decode_stream`, and the archives inside folded in (0.1.2) |
| A bzip2 or LZO (lzop) archive | Refused: `Unsupported("stream_bzip2")`, `Unsupported("stream_lzo")` |
| A compressed archive inside a decompressed one | Refused as corrupt, as the kernel does |
| An initramfs that starts with zero bytes or with a compressed archive | Read, as the kernel unpacks it (`probe` looks only for an uncompressed archive's magic at the first byte) |
| Input that holds no archive (empty, zeros, text) | Refused: `Corrupt("cpio_not_an_archive")`; an odc or binary archive cut short is `Corrupt("cpio_truncated")` |
| A file or link record on a directory that has entries | The directory stays, as the kernel's `rmdir` fails on it; an empty directory is replaced |
| A name with a NUL in it | Ends at the NUL, as the kernel reads it |
| A tree past 262,144 entries, 524,288 records or 32 MiB of names, or 4,194,304 path lookups | Refused: `Unsupported("cpio_too_many_entries")`, `"cpio_names_too_large"` or `"cpio_path_work_exceeded"` |

`Metadata::mode` is the permission bits only (`mode & 0o7777`); the file type is
`kind`.

The whole input is read into memory once (read-capped), and the decompressed
members together are capped at `lamfold::MAX_BOOT_FILE_BYTES` (512 MiB). Debian
13's own initramfs (57 MiB, a microcode archive and then a compressed main one)
reads with every file identical to what `unmkinitramfs` extracts.
`#![forbid(unsafe_code)]`.

### Features

`gzip`, `zstd`, `xz` (also the legacy `.lzma` format) and `lz4` enable the
matching lamfold codec (all on by default). With one off, an archive that needs
it is refused instead of read.

## Installation

```sh
cargo add lamfold-cpio lamfold
```

Open an initramfs over any `lamfold::BlockSource` (here, an image already in memory),
list a directory, and read a file by path:

```rust
use lamfold::{read_dir_path, read_path, FoldFrontend, NoVerifier, SliceSource, SubstrateCtx};
use lamfold_cpio::Cpio;

fn read_file(image: &[u8]) -> lamfold::Result<Vec<u8>> {
    let mut cx = SubstrateCtx { verifier: &NoVerifier };
    let mut fs = Cpio::open(SliceSource::new(image), &mut cx)?;
    for entry in read_dir_path(&mut fs, &mut cx, "/")? {
        println!("{}", entry.name);
    }
    read_path(&mut fs, &mut cx, "/init")
}
```

The minimum supported Rust version is 1.88. `std`, `gzip`, `zstd`, `xz` and `lz4` are on by default (see Features above). Without `std` the
crate is `no_std` and needs `alloc`, which suits a bootloader or firmware build
(`default-features = false`). The API is on [docs.rs](https://docs.rs/lamfold-cpio).

## Reuse

The newc and CRC records an initramfs uses are parsed here, since an initramfs
is several archives and the parser has to know where each one ends. The odc and
old binary formats reuse [`cpio_reader`](https://crates.io/crates/cpio_reader)
(MIT OR Apache-2.0).

## Build / test

```bash
cargo build
cargo test                                   # every fixture in tests/fixtures/
cargo build --no-default-features            # no_std check
```

## Contributing

Issues and pull requests are welcome at
[github.com/lamco-admin/lamfold](https://github.com/lamco-admin/lamfold). A
change to the read path should come with a GNU cpio fixture
(`tests/fixtures/regenerate.sh`).

## License

MIT OR Apache-2.0, at your option, copyright Lamco Development LLC. The license
texts are [LICENSE-MIT](https://github.com/lamco-admin/lamfold/blob/main/LICENSE-MIT) and
[LICENSE-APACHE](https://github.com/lamco-admin/lamfold/blob/main/LICENSE-APACHE).
