# lamfold-romfs

[![Crates.io](https://img.shields.io/crates/v/lamfold-romfs.svg)](https://crates.io/crates/lamfold-romfs)
[![Docs.rs](https://docs.rs/lamfold-romfs/badge.svg)](https://docs.rs/lamfold-romfs)
[![CI](https://github.com/lamco-admin/lamfold/actions/workflows/ci.yml/badge.svg)](https://github.com/lamco-admin/lamfold/actions/workflows/ci.yml)
[![Website](https://img.shields.io/badge/website-lamco.ai-blue.svg)](https://lamco.ai/open-source/lamboot-filesystems/lamfold-romfs/)

> The romfs frontend of the [`lamfold`](https://crates.io/crates/lamfold) read-only media stack:
> Clean-room Linux romfs (`-rom1fs-`).

Reads over a `lamfold::BlockSource` and implements `lamfold::FoldFrontend`. romfs
is the minimal uncompressed read-only filesystem for tiny embedded and
early-boot images.

- **Website:** [lamfold-romfs on lamco.ai](https://lamco.ai/open-source/lamboot-filesystems/lamfold-romfs/), part of [LamBoot](https://lamco.ai/products/lamboot/), the bootloader lamfold is written for
- **Documentation:** [docs.rs/lamfold-romfs](https://docs.rs/lamfold-romfs) and the [LamBoot docs](https://lamco.ai/products/lamboot/docs/)
- **Repository:** [github.com/lamco-admin/lamfold](https://github.com/lamco-admin/lamfold)
- **Changelog:** [CHANGELOG.md](https://github.com/lamco-admin/lamfold/blob/main/crates/lamfold-romfs/CHANGELOG.md)
- **Company:** [Lamco Development LLC](https://lamco.ai/)

## What it reads

| Layer | State |
| ----- | ----- |
| Header (`-rom1fs-`, big-endian size, volume name) and 16-byte aligned file headers | Read |
| Directory chains, regular files, symlinks via `read_link` | Read; a looping chain, a directory over 1,048,576 headers and a target over 4096 bytes are refused |
| Executable flag, as permission bits in `mode` (0644, or 0755 when executable; 0777 for a symlink) | Read |
| **Hard links** (type 0, whose `info` names the target's header) | Read as the target (0.1.1) |

Verified against real `genromfs` images. Builds `no_std`;
`#![forbid(unsafe_code)]`.

## Installation

```sh
cargo add lamfold-romfs lamfold
```

Open a volume over any `lamfold::BlockSource` (here, an image already in memory),
list a directory, and read a file by path:

```rust
use lamfold::{read_dir_path, read_path, FoldFrontend, NoVerifier, SliceSource, SubstrateCtx};
use lamfold_romfs::Romfs;

fn read_file(image: &[u8]) -> lamfold::Result<Vec<u8>> {
    let mut cx = SubstrateCtx { verifier: &NoVerifier };
    let mut fs = Romfs::open(SliceSource::new(image), &mut cx)?;
    for entry in read_dir_path(&mut fs, &mut cx, "/")? {
        println!("{}", entry.name);
    }
    read_path(&mut fs, &mut cx, "/etc/os-release")
}
```

The minimum supported Rust version is 1.88. `std` is on by default. Without `std` the
crate is `no_std` and needs `alloc`, which suits a bootloader or firmware build
(`default-features = false`). The API is on [docs.rs](https://docs.rs/lamfold-romfs).

## Clean-room posture

Derived only from the public romfs format description. The GPL-2 `fs/romfs`
driver is fenced off. **`neotron-romfs` is a different, incompatible format and
GPL-3**, deliberately not consulted.

## Build / test

```bash
cargo build
cargo test                                   # every fixture in tests/fixtures/
cargo build --no-default-features            # no_std check
```

## Contributing

Issues and pull requests are welcome at
[github.com/lamco-admin/lamfold](https://github.com/lamco-admin/lamfold). A
change to the read path should come with a fixture built by a real tool
(`genromfs`, as `tests/fixtures/regenerate-hardlinks.sh` does).

## License

MIT OR Apache-2.0, at your option, copyright Lamco Development LLC. The license
texts are [LICENSE-MIT](https://github.com/lamco-admin/lamfold/blob/main/LICENSE-MIT) and
[LICENSE-APACHE](https://github.com/lamco-admin/lamfold/blob/main/LICENSE-APACHE).
