# lamfold-cramfs

[![Crates.io](https://img.shields.io/crates/v/lamfold-cramfs.svg)](https://crates.io/crates/lamfold-cramfs)
[![Docs.rs](https://docs.rs/lamfold-cramfs/badge.svg)](https://docs.rs/lamfold-cramfs)
[![CI](https://github.com/lamco-admin/lamfold/actions/workflows/ci.yml/badge.svg)](https://github.com/lamco-admin/lamfold/actions/workflows/ci.yml)
[![Website](https://img.shields.io/badge/website-lamco.ai-blue.svg)](https://lamco.ai/open-source/lamboot-filesystems/lamfold-cramfs/)

> The cramfs frontend of the [`lamfold`](https://crates.io/crates/lamfold) read-only media stack:
> Clean-room Compressed ROM filesystem (per-page zlib).

Reads over a `lamfold::BlockSource` and implements `lamfold::FoldFrontend`.
cramfs is the small per-page-zlib read-only format for embedded firmware and
rescue images, compressed like squashfs but with a far terser structure (a
12-byte bitfield inode, a flat per-page block index) for where squashfs is too
heavy.

- **Website:** [lamfold-cramfs on lamco.ai](https://lamco.ai/open-source/lamboot-filesystems/lamfold-cramfs/), part of [LamBoot](https://lamco.ai/products/lamboot/), the bootloader lamfold is written for
- **Documentation:** [docs.rs/lamfold-cramfs](https://docs.rs/lamfold-cramfs) and the [LamBoot docs](https://lamco.ai/products/lamboot/docs/)
- **Repository:** [github.com/lamco-admin/lamfold](https://github.com/lamco-admin/lamfold)
- **Changelog:** [CHANGELOG.md](https://github.com/lamco-admin/lamfold/blob/main/crates/lamfold-cramfs/CHANGELOG.md)
- **Company:** [Lamco Development LLC](https://lamco.ai/)

## Status

| Layer | State |
| ----- | ----- |
| **Superblock** (magic `0x28CD3D45`, root inode at byte 64) | ✅ done + tested |
| **Inodes** (12-byte bitfield: mode/uid, size/gid, namelen/offset) | ✅ done + tested |
| **Directory records** (`inode + name` run over the inode size) | ✅ done + tested |
| **Per-page zlib block index** (u32 end-offsets → substrate `Codec::Zlib`, hole zero-fill) | ✅ done + tested |
| **Symlinks** via `read_link` (zlib-stored target) | ✅ done + tested |
| big-endian images, `EXT_BLOCK_POINTERS` extension, unknown superblock flags | rejected `Unsupported` (not mis-read) |
| padded images (`mkfs.cramfs -p`, superblock at byte 512) | not read: `Corrupt("cramfs: bad magic")` |
| `Metadata::mode` | the permission bits only (`0o7777`); the file type is `kind` |
| a block pointer that runs backward or past the image, a name with a slash | `Corrupt`, before anything is allocated |
| a block over the substrate's block cap | `FileTooLarge`, before anything is allocated |
| entries named `.`, `..` or nothing | not listed |
| a file that inflates short of its recorded size | the read ends at the damaged page and a whole-file read is `Corrupt` |

The superblock has to start at byte 0. An image written with 512 bytes of
padding for a boot block (`mkfs.cramfs -p`) is refused; the reader doesn't look
for a second superblock position. Pages are 4 KiB: An image built with another
block size (`mkfs.cramfs -b`) opens, and reading a file longer than one page
fails. The superblock's CRC and size aren't verified.

**Complete.** Verified against a **real** `mkcramfs` (cramfs-tools) image,
cross-checked with `cramfsck`: probe, tree walk, a 300 KB file across 74
zlib-compressed pages (full + partial across a page boundary + EOF), a nested
directory, and a symlink. Builds default + `--no-default-features` (`no_std`),
clippy `-D warnings` clean, `#![forbid(unsafe_code)]`, every page inflated
through the shared substrate codec.

## Installation

```sh
cargo add lamfold-cramfs lamfold
```

Open a volume over any `lamfold::BlockSource` (here, an image already in memory),
list a directory, and read a file by path:

```rust
use lamfold::{read_dir_path, read_path, FoldFrontend, NoVerifier, SliceSource, SubstrateCtx};
use lamfold_cramfs::Cramfs;

fn read_file(image: &[u8]) -> lamfold::Result<Vec<u8>> {
    let mut cx = SubstrateCtx { verifier: &NoVerifier };
    let mut fs = Cramfs::open(SliceSource::new(image), &mut cx)?;
    for entry in read_dir_path(&mut fs, &mut cx, "/")? {
        println!("{}", entry.name);
    }
    read_path(&mut fs, &mut cx, "/etc/os-release")
}
```

The minimum supported Rust version is 1.88. `std` is on by default. Without `std` the
crate is `no_std` and needs `alloc`, which suits a bootloader or firmware build
(`default-features = false`). The API is on [docs.rs](https://docs.rs/lamfold-cramfs).

## Clean-room posture

Derived only from the kernel cramfs format docs (`cramfs_fs.h` is the on-disk
structure). The GPL-2 `fs/cramfs` driver is fenced off. The upstream `cramfs`
crate is unbuildable, so there was nothing permissive to reuse.

## Build / test

```bash
cargo build
cargo test                                   # walks tests/fixtures/cramfs.img
cargo build --no-default-features            # no_std check
```

## Contributing

Issues and pull requests are welcome at
[github.com/lamco-admin/lamfold](https://github.com/lamco-admin/lamfold). A
change to the read path should come with a fixture built by a real tool
(`mkcramfs`, as the image in `tests/fixtures` was).

## License

MIT OR Apache-2.0, at your option, copyright Lamco Development LLC. The license
texts are [LICENSE-MIT](https://github.com/lamco-admin/lamfold/blob/main/LICENSE-MIT) and
[LICENSE-APACHE](https://github.com/lamco-admin/lamfold/blob/main/LICENSE-APACHE).
