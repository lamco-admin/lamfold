# lamfold-iso

[![Crates.io](https://img.shields.io/crates/v/lamfold-iso.svg)](https://crates.io/crates/lamfold-iso)
[![Docs.rs](https://docs.rs/lamfold-iso/badge.svg)](https://docs.rs/lamfold-iso)
[![CI](https://github.com/lamco-admin/lamfold/actions/workflows/ci.yml/badge.svg)](https://github.com/lamco-admin/lamfold/actions/workflows/ci.yml)
[![Website](https://img.shields.io/badge/website-lamco.ai-blue.svg)](https://lamco.ai/open-source/lamboot-filesystems/lamfold-iso/)

> The optical frontend of the [`lamfold`](https://crates.io/crates/lamfold) read-only media stack:
> Clean-room ISO 9660 with Rock Ridge, Joliet, El Torito and zisofs.

Reads over a `lamfold::BlockSource` and implements `lamfold::FoldFrontend`, so it
composes with the other lamfold frontends, including recursively over
a file inside another volume (an `.iso` inside a partition).

- **Website:** [lamfold-iso on lamco.ai](https://lamco.ai/open-source/lamboot-filesystems/lamfold-iso/), part of [LamBoot](https://lamco.ai/products/lamboot/), the bootloader lamfold is written for
- **Documentation:** [docs.rs/lamfold-iso](https://docs.rs/lamfold-iso) and the [LamBoot docs](https://lamco.ai/products/lamboot/docs/)
- **Repository:** [github.com/lamco-admin/lamfold](https://github.com/lamco-admin/lamfold)
- **Changelog:** [CHANGELOG.md](https://github.com/lamco-admin/lamfold/blob/main/crates/lamfold-iso/CHANGELOG.md)
- **Company:** [Lamco Development LLC](https://lamco.ai/)

## What it reads

| Layer | State |
| ----- | ----- |
| ISO 9660 / ECMA-119 base: PVD, directory records, file extents | Read |
| Rock Ridge: real names (to 255 bytes), symlinks through `read_link` (to 4096), permission bits from `PX` as `mode`, continuation areas (`CE`) | Read |
| Joliet (UCS-2 supplementary descriptor; Rock Ridge, then Joliet, then the base names) | Read |
| El Torito: the UEFI boot image through `el_torito_uefi_image()`, sized from its FAT boot sector when the catalog's count is 0 | Read |
| zisofs version 1 (paged zlib through the substrate codec, `zisofs` feature), 32 to 128 KiB blocks | Read |
| zisofs2 | `Unsupported` |
| Multi-extent files, how a file of 4 GiB or more is recorded, as one node read across every extent with 64-bit sizes | Read (0.1.2) |
| `CL`/`PL`/`RE` deep-directory relocation | Read |
| Extended attribute records | Skipped |
| Interleaved files | Not yet |

`Metadata::mode` is the permission bits of `PX` (`0o7777`), and 0 on a volume
without Rock Ridge. Logical block sizes are 512, 1024 and 2048; any other is
`Corrupt`. One listing is capped at 1,048,576 entries and 16 MiB of names and link
targets, a directory extent at 64 MiB (`FileTooLarge`), a Rock Ridge name at 255
bytes and a link target at 4096 (`Corrupt`).

Tested against `xorriso` images: plain ISO 9660, `-R`, `-J`, `-e` UEFI El Torito,
`--zisofs`, and (since 0.1.1) a Rock Ridge tree whose empty files and symlinks
share one extent address, with a 250-character name and a long link target, and
an appended EFI partition entered the way archiso enters it. `#![forbid(unsafe_code)]`;
every on-disk field is read through bounds-checked helpers, and allocations sized
by the image are capped.

## Installation

```sh
cargo add lamfold-iso lamfold
```

Open a volume over any `lamfold::BlockSource` (here, an image already in memory),
list a directory, and read a file by path:

```rust
use lamfold::{read_dir_path, read_path, FoldFrontend, NoVerifier, SliceSource, SubstrateCtx};
use lamfold_iso::Iso9660;

fn read_file(image: &[u8]) -> lamfold::Result<Vec<u8>> {
    let mut cx = SubstrateCtx { verifier: &NoVerifier };
    let mut fs = Iso9660::open(SliceSource::new(image), &mut cx)?;
    for entry in read_dir_path(&mut fs, &mut cx, "/")? {
        println!("{}", entry.name);
    }
    read_path(&mut fs, &mut cx, "/boot/vmlinuz")
}
```

The minimum supported Rust version is 1.88. `std` and `zisofs` are on by default. `zisofs` reads zisofs files through the substrate's deflate codec. Without `std` the
crate is `no_std` and needs `alloc`, which suits a bootloader or firmware build
(`default-features = false`). The API is on [docs.rs](https://docs.rs/lamfold-iso).

## Clean-room posture

Derived only from ECMA-119 / IEEE P1281+P1282 / El Torito specs and the permissive
references in `NOTICE`. The GPL implementations (libcdio, Linux `fs/isofs`) are
fenced off: References and test oracles only, never copied.

## Build / test

```bash
cargo build
cargo test --all-features                    # every fixture in tests/fixtures/
cargo build --no-default-features            # no_std check
```

## Contributing

Issues and pull requests are welcome at
[github.com/lamco-admin/lamfold](https://github.com/lamco-admin/lamfold). A
change to the read path should come with an `xorriso` fixture
(`tests/fixtures/regenerate-xorriso.sh`).

## License

MIT OR Apache-2.0, at your option, copyright Lamco Development LLC. The license
texts are [LICENSE-MIT](https://github.com/lamco-admin/lamfold/blob/main/LICENSE-MIT) and
[LICENSE-APACHE](https://github.com/lamco-admin/lamfold/blob/main/LICENSE-APACHE).
