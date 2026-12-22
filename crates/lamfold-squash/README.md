# lamfold-squash

[![Crates.io](https://img.shields.io/crates/v/lamfold-squash.svg)](https://crates.io/crates/lamfold-squash)
[![Docs.rs](https://docs.rs/lamfold-squash/badge.svg)](https://docs.rs/lamfold-squash)
[![CI](https://github.com/lamco-admin/lamfold/actions/workflows/ci.yml/badge.svg)](https://github.com/lamco-admin/lamfold/actions/workflows/ci.yml)
[![Website](https://img.shields.io/badge/website-lamco.ai-blue.svg)](https://lamco.ai/open-source/lamboot-filesystems/lamfold-squash/)

> The SquashFS frontend of the [`lamfold`](https://crates.io/crates/lamfold) read-only media stack:
> Clean-room SquashFS 4.0 (gzip, xz, zstd, lz4, lzo).

Reads over a `lamfold::BlockSource` and implements `lamfold::FoldFrontend`, so it
composes with the other lamfold frontends, including recursively over
a file inside another volume. SquashFS is the root filesystem inside almost every
Linux live ISO, so this frontend reads the live root straight out of an ISO.

- **Website:** [lamfold-squash on lamco.ai](https://lamco.ai/open-source/lamboot-filesystems/lamfold-squash/), part of [LamBoot](https://lamco.ai/products/lamboot/), the bootloader lamfold is written for
- **Documentation:** [docs.rs/lamfold-squash](https://docs.rs/lamfold-squash) and the [LamBoot docs](https://lamco.ai/products/lamboot/docs/)
- **Repository:** [github.com/lamco-admin/lamfold](https://github.com/lamco-admin/lamfold)
- **Changelog:** [CHANGELOG.md](https://github.com/lamco-admin/lamfold/blob/main/crates/lamfold-squash/CHANGELOG.md)
- **Company:** [Lamco Development LLC](https://lamco.ai/)

## What it reads

| Layer | State |
| ----- | ----- |
| Superblock, compressed metadata blocks, basic and extended directory, file and symlink inodes, directory listings | Read |
| Data blocks (compressed or stored), sparse blocks as zeros, fragment tails | Read |
| **`read_at` decodes only the blocks it touches**, so a file of any size reads in pieces | Read (0.1.1) |
| **A lookup reads only the listing and the entry it matches** | Read |
| Permission bits in `Metadata::mode`; the full `st_mode` with the file type, uid, gid and mtime from `SquashFs::attributes` | Read |
| xz with any branch filter (x86, ARM, ARM-Thumb, ARM64, PowerPC, IA-64, SPARC, RISC-V) | Read |
| Hard links as one node; devices, fifos and sockets as `FileKind::Other`, told apart by the `mode` from `SquashFs::attributes` | Read |
| The directory index of a long listing, which `lookup` uses | Read |
| Extended attributes (`user.`, `trusted.`, `security.`), inline and shared values, from `SquashFs::xattrs` | Read |
| The export table: A node from its inode number, `SquashFs::node_by_inode_number` | Read |

Legacy `lzma1` (id 2) and every version but 4.0 are refused with `Unsupported`. A
big-endian image from before 4.0 starts with `sqsh`, not `hsqs`, and is
`Corrupt` for its magic.
A superblock that contradicts itself or points outside the file system is
`Corrupt`. Verified against real
`mksquashfs` images, including a 600 MiB sparse file larger than lamfold's
whole-file read cap. `#![forbid(unsafe_code)]`.

### Inode types

| type | basic, extended | |
| ---- | --------------- | - |
| Directory | 1, 8 | Read, with the index of an extended one |
| Regular file | 2, 9 | Read, sparse blocks and fragment tail included |
| Symlink | 3, 10 | Read |
| Block and character device | 4 and 5, 11 and 12 | Read as `FileKind::Other`; the device number is ignored |
| Fifo and socket | 6 and 7, 13 and 14 | Read as `FileKind::Other` |
| Any other number | | `Corrupt` |

An inode's mode, owner, group, modification time, number and xattr index are
read. Its link count, a directory's parent number and a sparse file's saved byte
count are ignored.

### Superblock flags

The reader acts on one flag. The rest repeat what the image says elsewhere or
record how it was made.

| flag | | |
| ---- | - | - |
| `0x0001` | Inodes stored uncompressed | Ignored: Each metadata block says |
| `0x0002` | Data stored uncompressed | Ignored: Each block size says |
| `0x0004` | Unused in 4.0 | Ignored |
| `0x0008` | Fragments stored uncompressed | Ignored: Each block size says |
| `0x0010` | No fragments | Ignored: Each file inode says |
| `0x0020` | Always fragments | Ignored |
| `0x0040` | Duplicate files stored once | Ignored |
| `0x0080` | Exportable | Ignored: The export table's offset says |
| `0x0100` | Xattrs stored uncompressed | Ignored: Each metadata block says |
| `0x0200` | No xattrs | Ignored: The xattr table's offset says |
| `0x0400` | Compressor options follow the superblock | Read for xz, to refuse a bad dictionary size; other compressors' options don't change how a block decodes and are ignored |
| `0x0800` | Ids stored uncompressed | Ignored: Each metadata block says |

Of the rest of the superblock, the image's creation time is ignored.

## An image inside a larger file

`SquashFs::open_at(src, offset, policy)` mounts an image that starts `offset`
bytes into `src`, such as the file system after an AppImage's runtime. Nothing
before the offset is read. Finding the offset is up to the caller.

## Names and the shape of the tree

A listing that holds `.`, `..`, a name with `/` or NUL, a name over 256 bytes or
one name twice is `Corrupt`. A name that isn't UTF-8 is shown with U+FFFD in
place of the bytes that aren't. Symlinks are followed by lamfold's resolver,
which stops after 40, as Linux does.

A volume can't describe a directory loop: A subdirectory's inode has to be
written before its parent's, which a writer can't help doing, and `read_dir`
refuses a listing that holds one directory twice. Two different directories
that list the same one are read, since telling would take a memory of what was
asked before. A node id is made from the inode's location and the entry's type, so a caller that walks a whole volume and
keeps the ids it has visited sees the second listing and can stop there. Without
that, a crafted image can give a walker a number of paths that doubles with each
level.

What a call returns depends on the image and its arguments, not on the calls
before it or the size of the caches.

`lookup` stops at the entry with the name and looks one further, so it refuses a
name listed twice in a row, which is where a sorted listing puts both copies.
`read_dir` reads the whole listing and refuses a duplicate anywhere in it, so
other names of such a directory still resolve through `lookup`.

In a directory with an index, `lookup` starts at the last indexed header before
the name and stops at the first name after it. An index whose points are out of
order, lead outside their listing or don't match the names there is ignored.
Both rest on the sorted order the format requires: In a listing that breaks it,
a lookup through an index can miss a name that `read_dir` shows. An image
crafted to point its index at bytes inside an entry that read as a header can
make `lookup` find an entry `read_dir` doesn't list.

## Extended attributes

`SquashFs::xattrs(node)` returns a node's attributes as `Xattr { name, value }`,
in the order the image stores them, each name with its prefix and both as bytes.
Every inode type can have them: `mksquashfs` writes an extended inode for a node
that does. The table is read on the first call, so a damaged one doesn't stop a
volume mounting or its files being read.

A name is at most 255 bytes and a value at most 65,536, Linux's limits, and
`ReadPolicy` bounds how many attributes and how many bytes one call returns. A
type other than the three prefixes is `Unsupported`. A value the image shares
between lists is followed one step: What it points to is read as bytes, never as
another reference.

## Inode numbers

`Attributes::inode_number` is a node's number, which hard links share.
`node_by_inode_number` takes one back to its node through the export table,
which `mksquashfs` writes unless given `-no-exports`; without the table the call
is `Unsupported`. The entry is checked against the number of the inode it leads
to. A node found this way is the same one a listing gives.

## Owners

An inode holds two indexes into the id table, so uid and gid are any 32-bit
values, and a volume has up to 65,535 distinct ones between them. An index past
the table is `Corrupt`. `mksquashfs` 4.7.5 writes exactly 65,536 ids as a count
of 0, which is refused, as `unsquashfs` refuses it.

## Memory and limits

Nothing is allocated because an image says how long it is. Blocks are decoded
when a request first needs them and kept in caches bounded by bytes, and
`ReadPolicy` sets the bounds. `SquashFs::open` uses the defaults;
`SquashFs::open_with_policy` and `set_read_policy` take others.

| limit | default |
| ----- | ------- |
| Decoded metadata blocks kept | 1 MiB |
| Decoded data blocks kept | 2 MiB |
| Decoded fragment blocks kept | 4 MiB |
| Entries in one directory | 1,048,576 |
| Data blocks in one file | 16,777,216 |
| Extended attributes of one node | 4,096 |
| Bytes of names and values returned for one node | 1 MiB |

Each cache also keeps the block used last, whatever its cap. An xz block may
declare no more dictionary than the block size (8 KiB for smaller blocks), so a
decoder's window is bounded by the volume and not by the stream. Images whose xz
streams declare more, which the format doesn't allow, are refused.

## Compression features

A SquashFS image uses one compressor; each maps to a substrate codec behind an
opt-in feature (all on by default):

| feature | compression id | substrate codec |
| ------- | -------------- | --------------- |
| `gzip`  | 1 | `Codec::Zlib` (miniz_oxide) |
| `lzo`   | 3 | `Codec::Lzo` (lzokay) |
| `xz`    | 4 | `Codec::Xz` (lzma-rust2) |
| `lz4`   | 5 | `Codec::Lz4` (lz4_flex) |
| `zstd`  | 6 | `Codec::Zstd` (ruzstd) |

An image whose compressor is disabled fails with `Unsupported` rather than
misreading.

## Installation

```sh
cargo add lamfold-squash lamfold
```

Open a volume over any `lamfold::BlockSource` (here, an image already in memory),
list a directory, and read a file by path:

```rust
use lamfold::{read_dir_path, read_path, FoldFrontend, NoVerifier, SliceSource, SubstrateCtx};
use lamfold_squash::SquashFs;

fn read_file(image: &[u8]) -> lamfold::Result<Vec<u8>> {
    let mut cx = SubstrateCtx { verifier: &NoVerifier };
    let mut fs = SquashFs::open(SliceSource::new(image), &mut cx)?;
    for entry in read_dir_path(&mut fs, &mut cx, "/")? {
        println!("{}", entry.name);
    }
    read_path(&mut fs, &mut cx, "/etc/os-release")
}
```

The minimum supported Rust version is 1.88. `std`, `gzip`, `xz`, `zstd`, `lz4` and `lzo` are on by default (see Compression features above). Without `std` the
crate is `no_std` and needs `alloc`, which suits a bootloader or firmware build
(`default-features = false`). The API is on [docs.rs](https://docs.rs/lamfold-squash).

## Clean-room posture

Derived only from the public SquashFS 4.0 format documentation and the
permissive references in `NOTICE`. The GPL implementations (Linux `fs/squashfs`,
`squashfs-tools`) are fenced off: Never read or copied; squashfs-tools only
builds the fixtures.

## Build / test

```bash
cargo build
cargo test                                   # fixtures, hand-built images, kept inputs
cargo build --no-default-features            # no_std check
```

`tests/squash_sums.rs` reaches the offset sums that could run past `u64`, two of
them through a source of `u64::MAX` bytes. `tests/squash_regressions.rs` replays the inputs that once broke the reader, from
the workspace's `fuzz/regression/fuzz_squash_walk`.

## Contributing

Issues and pull requests are welcome at
[github.com/lamco-admin/lamfold](https://github.com/lamco-admin/lamfold). A
change to the read path should come with a fixture built by a real tool
(`mksquashfs`, as `tests/fixtures/regenerate-large.sh` does).

## License

MIT OR Apache-2.0, at your option, copyright Lamco Development LLC. The license
texts are [LICENSE-MIT](https://github.com/lamco-admin/lamfold/blob/main/LICENSE-MIT) and
[LICENSE-APACHE](https://github.com/lamco-admin/lamfold/blob/main/LICENSE-APACHE).
