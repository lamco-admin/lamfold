# lamfold-erofs

[![Crates.io](https://img.shields.io/crates/v/lamfold-erofs.svg)](https://crates.io/crates/lamfold-erofs)
[![Docs.rs](https://docs.rs/lamfold-erofs/badge.svg)](https://docs.rs/lamfold-erofs)
[![CI](https://github.com/lamco-admin/lamfold/actions/workflows/ci.yml/badge.svg)](https://github.com/lamco-admin/lamfold/actions/workflows/ci.yml)
[![Website](https://img.shields.io/badge/website-lamco.ai-blue.svg)](https://lamco.ai/open-source/lamboot-filesystems/lamfold-erofs/)

> The EROFS frontend of the [`lamfold`](https://crates.io/crates/lamfold) read-only media stack:
> Clean-room EROFS, compressed and uncompressed, **plus the shepherd**, the
> fs-verity integrity story.

Reads over a `lamfold::BlockSource` and implements `lamfold::FoldFrontend`.
EROFS is the forward standard for immutable images, and the metadata format
**composefs** builds on for content-addressed OS (bootc/Silverblue) and OCI
images, so this is where the lamfold stack meets the shepherd: read the
metadata here, anchor trust in lamfold's native fs-verity Merkle.

- **Website:** [lamfold-erofs on lamco.ai](https://lamco.ai/open-source/lamboot-filesystems/lamfold-erofs/), part of [LamBoot](https://lamco.ai/products/lamboot/), the bootloader lamfold is written for
- **Documentation:** [docs.rs/lamfold-erofs](https://docs.rs/lamfold-erofs) and the [LamBoot docs](https://lamco.ai/products/lamboot/docs/)
- **Repository:** [github.com/lamco-admin/lamfold](https://github.com/lamco-admin/lamfold)
- **Changelog:** [CHANGELOG.md](https://github.com/lamco-admin/lamfold/blob/main/crates/lamfold-erofs/CHANGELOG.md)
- **Company:** [Lamco Development LLC](https://lamco.ai/)

## Experimental layouts and the policy default

`ReadPolicy::allow_experimental` covers the 48-bit layout with its encoded
extents, the metabox, and hole pclusters, the layouts erofs-utils 1.9 labels
experimental or that no producer verifies. It defaults to `true`: The kernel
mounts them (48-bit since 6.15, the metabox since 6.17, holes since 7.2) and
erofs-utils writes them, so a boot path that refuses them could not read an
image its own OS reads. A caller that mounts media it doesn't trust and wants
only the long-tested layouts sets it to `false`, and a volume that sets the 48-bit
or metabox feature is then refused at open with `Unsupported`, and a hole
pcluster fails per file. Other switches: `max_extra_devices` (`0` refuses every
volume with a device table), `allow_compressed`, `allowed_algorithms`,
`max_dir_entries`, `cache_bytes`, `max_decoded_bytes_per_call`.

## What it reads

| Layer | State |
| ----- | ----- |
| Superblock, compact (32 B) and extended (64 B) inodes, directories, symlinks | Read |
| `FLAT_PLAIN` and `FLAT_INLINE` data | Read |
| Compressed files, full (legacy) and compact indexes, big pclusters, LZ4 with and without `LZ4_0PADDING` (`-E legacy-compress`, `-E dedupe`) | Read, with lz4, lzma (custom lc/lp/pb too), deflate and zstd behind their features |
| Block sizes from 512 bytes to 64 KiB, with the 4-byte compact index that 8 and 16 KiB blocks use and the full index of 32 and 64 KiB | Read (tested against `mkfs.erofs` 1.9.4 built with `MAX_BLOCK_SIZE=65536`) |
| Block sizes above 64 KiB | Refused at open with `Unsupported` (no oracle builds them, and the format names no limit) |
| Chunk-based files (`mkfs.erofs --chunksize`) with a 4-byte block map or 8-byte chunk indexes on one device (`-E force-chunk-indexes`), holes as zeros | Read |
| Compression configs after superblock extension slots | Read (0.1.3) |
| Composefs images (`mkcomposefs`): Metadata, symlinks and files kept in the image read; a file whose data is in the object store (`overlay.metacopy`) is refused with `Unsupported`, and `Erofs::external_data` returns its `overlay.redirect` | Read, refused per file |
| The shepherd: `MerkleVerifier` gates every data block read; tampered media fails with `VerifyFailed` | Done |
| ztailpacking (`-E ztailpacking`, a file's last pcluster inline in its metadata), fragments and the packed inode (`-E fragments`, `all-fragments`, `fragdedupe`: file tails or whole small files in one hidden file, which may itself be compressed), plain pclusters stored interlaced, and deduplicated pclusters (`-E dedupe`) for every algorithm | Read (`--zD` compressed directories too) |
| The 48-bit layout (`-E 48bit`): block addresses above 32 bits in inodes, 8-byte chunk indexes with a 48-bit address, the 8-byte root nid, the device table's high halves, dot-omitted directories, and the encoded-extents index of compressed files (4, 8, 16 and 32-byte records, holes, raw and shifted extents, a fragment as the last extent) | Read. The kernel and erofs-utils label it experimental; `ReadPolicy::allow_experimental` (default `true`) refuses it at open when `false`. Verified against 52 images from mkfs.erofs 1.9.4 and the `dev` branch; hand-built images cover block addresses above 2^32 and the 8- and 32-byte record sizes (no tool here writes them) |
| Metabox (`mkfs.erofs -m`): inodes whose nid has bit 63 set, kept in a regular file the superblock names that may itself be compressed | Read. Verified against 37 images from mkfs.erofs 1.9.4 and the `dev` branch; `fsck.erofs` of 1.9.4 extracts wrong data from them and that of `dev` agrees with the source tree on all but the ztailpacking ones, so the tree is the oracle. Xattrs are read where the volume keeps each area (inline entries with the inode, the shared area and long prefixes by the compat bits); a corpus image with xattrs in a metabox reads identical |
| An image embedded at a byte offset of a larger source (the kernel's `fsoffset`) | Read through `Erofs::open_at(source, offset, policy)` and `OffsetSource`, a `BlockSource` window. All addressing is relative to the image, nothing outside it is read, and the offset is bounds-checked against the source. Verified with 67 real images embedded at five offsets in noise with a decoy magic, and 16 images from `mkfs.erofs --offset` (the other 20 that `dev` wrote there are invalid to its own `fsck.erofs` too) |
| Unknown incompat features | Refused at open with `Unsupported` |
| Extra devices (`--blobdev`, the device table): 4- and 8-byte chunk indexes with device ids, the unified address space | Read; the caller supplies each device with `Erofs::attach_device` (see [DEVICES.md](https://github.com/lamco-admin/lamfold/blob/main/crates/lamfold-erofs/docs/DEVICES.md)). A file whose device wasn't supplied fails with `Unsupported`, never as zeros |
| Linux 7.2's hole pclusters in the legacy index (a HEAD with bit 14) | Read as zeros over the pcluster's range. SPEC-CONSISTENT, NOT TOOL-VERIFIED: No released erofs-utils writes them, the header says only that the pcluster "can also be regarded as a HOLE", and the tests use hand-built images and one real image with the bit set by hand. A zero-block count in a big pcluster's count entry stays `Corrupt` (the header defines no meaning for it) |

Compressed files are read a pcluster at a time: A read decodes only the
pclusters it needs into buffers held to the format's caps (1 MiB encoded, 12 MiB
decoded), and decoded pclusters are kept in a cache bounded in bytes (8 MiB by
default; `ReadPolicy::with_cache_bytes` changes it). Peak memory for a whole-file
read is the output plus one pcluster plus the cache.

Names are listed as UTF-8: Bytes that aren't valid UTF-8 come back as U+FFFD,
so such a name is listed but can't be looked up by its real bytes, and two of
them can look alike. A NUL inside a name, or a slash, makes the directory
`Corrupt`, because POSIX allows neither and either would alias another name. The
superblock's `dirblkbits` byte is declared in the format but unused by mkfs and by
erofs-utils' reader, which both cut directories at the block size; this reader
does the same, and an image that sets it reads as it does with it clear.

`Metadata::mode` is the permission bits only (`0o7777`); the file type is `kind`.
The superblock checksum is verified when the volume has one (`SB_CHKSUM`, which
`mkfs.erofs` sets by default), and a mismatch is `Corrupt` at open.

What it refuses, with a typed error and never a misread:

- Unknown incompatible features, and a block size above 64 KiB, at open
  (`Unsupported`).
- An inode that sets a reserved `i_format` bit, a chunk-based directory, and a
  compressed pcluster over the format's caps (1 MiB encoded, 12 MiB decoded), at
  the read (`Unsupported`).
- A composefs file whose data is in the object store, and a file on an extra
  device that wasn't attached (`Unsupported`, never zeros).
- Whatever `ReadPolicy` switches off: compressed files, an algorithm, the
  experimental layouts (`allow_experimental`), or more extra devices than
  `max_extra_devices`.
- A directory entry whose name holds a NUL or a slash, and an LZMA config with a
  dictionary above 8 MiB (`Corrupt`).
- A read that would cost more than 16 MiB plus 1 MiB per block asked of
  compressed data from the device (`Corrupt`), a directory over 64 MiB or a
  listing past `max_dir_entries` (`FileTooLarge`). Every allocation sized by the
  image is checked first and made with `try_reserve`.

Tested against images from erofs-utils 1.8.6 and 1.9.4 (and 1.9.4 built for
64 KiB blocks): Every option above over a mixed tree, a tree of real executables (which exposed a silent LZ4 misread
in 0.1.1), files whose inline xattrs put the index on a 32-byte boundary, and
smaller blocks. The committed fixtures and the script that builds them are in
`tests/fixtures/`, and `tests/fixtures/corpus.sh` rebuilds a wider set of images
with the mkfs.erofs you point it at and diffs every listing, hash and symlink
target against the source tree.

## Limits for untrusted media

`Erofs::open_with_policy(source, ReadPolicy)` sets what a volume may spend. The
defaults accept every image the crate reads; a boot path on a small heap or one
that mounts media it doesn't trust tightens them: switch compressed files off,
allow only the algorithms it needs, shrink the decoded-pcluster cache, and cap
the bytes one call may decode and the entries one listing may return.

```rust
use lamfold::SliceSource;
use lamfold_erofs::{AlgorithmSet, CompressionAlgorithm, Erofs, ReadPolicy};

fn mount(image: &[u8]) -> lamfold::Result<Erofs<SliceSource<'_>>> {
    let policy = ReadPolicy::default()
        .with_allowed_algorithms(AlgorithmSet::none().with(CompressionAlgorithm::Lz4))
        .with_cache_bytes(2 << 20)
        .with_max_decoded_bytes_per_call(64 << 20);
    Erofs::open_with_policy(SliceSource::new(image), policy)
}
```

## Installation

```sh
cargo add lamfold-erofs lamfold
```

Open a volume over any `lamfold::BlockSource` (here, an image already in memory),
list a directory, and read a file by path:

```rust
use lamfold::{read_dir_path, read_path, FoldFrontend, NoVerifier, SliceSource, SubstrateCtx};
use lamfold_erofs::Erofs;

fn read_file(image: &[u8]) -> lamfold::Result<Vec<u8>> {
    let mut cx = SubstrateCtx { verifier: &NoVerifier };
    let mut fs = Erofs::open(SliceSource::new(image), &mut cx)?;
    for entry in read_dir_path(&mut fs, &mut cx, "/")? {
        println!("{}", entry.name);
    }
    read_path(&mut fs, &mut cx, "/etc/os-release")
}
```

The minimum supported Rust version is 1.88. `std`, `verity` and `lz4` are on by default; `deflate`, `zstd` and `lzma` are opt-in. Without `std` the
crate is `no_std` and needs `alloc`, which suits a bootloader or firmware build
(`default-features = false`). The API is on [docs.rs](https://docs.rs/lamfold-erofs).

## The shepherd (integrity)

The `verity` feature (on by default) pulls `lamfold/verify`, the substrate's
native fs-verity Merkle for SHA-256 and SHA-512 (RustCrypto `sha2`). `lamfold::fsverity_digest`
reproduces the exact measurement of the `fsverity` userspace tool, the digest
composefs/bootc sign, and `lamfold::MerkleVerifier` implements the substrate
`Verifier` seam so any frontend's reads can be trust-gated. Build one with
`MerkleVerifier::over(data, algorithm, block_log, salt, trusted)`, giving it the
digest you trust from a signed source and never one read from the media being
checked, and put it in the `SubstrateCtx`: Tampered media then fails the
read. Use `NoVerifier` for unverified media.

## Clean-room posture

Derived only from the public EROFS format docs. The on-disk header
`fs/erofs/erofs_fs.h` is itself **SPDX MIT**, so its struct layout is referenced
directly; the GPL-2 EROFS *driver* (`fs/erofs/*.c`) is fenced off: Never read
or copied.

## Build / test

```bash
cargo build
cargo test --features deflate,zstd,lzma      # every fixture in tests/fixtures/
cargo build --no-default-features            # no_std check
```

## Contributing

Issues and pull requests are welcome at
[github.com/lamco-admin/lamfold](https://github.com/lamco-admin/lamfold). A
change to the read path should come with a fixture built by
`tests/fixtures/regenerate.sh`.

## License

MIT OR Apache-2.0, at your option, copyright Lamco Development LLC. The license
texts are [LICENSE-MIT](https://github.com/lamco-admin/lamfold/blob/main/LICENSE-MIT) and
[LICENSE-APACHE](https://github.com/lamco-admin/lamfold/blob/main/LICENSE-APACHE).
