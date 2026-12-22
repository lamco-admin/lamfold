# lamfold-udf

[![Crates.io](https://img.shields.io/crates/v/lamfold-udf.svg)](https://crates.io/crates/lamfold-udf)
[![Docs.rs](https://docs.rs/lamfold-udf/badge.svg)](https://docs.rs/lamfold-udf)
[![CI](https://github.com/lamco-admin/lamfold/actions/workflows/ci.yml/badge.svg)](https://github.com/lamco-admin/lamfold/actions/workflows/ci.yml)
[![Website](https://img.shields.io/badge/website-lamco.ai-blue.svg)](https://lamco.ai/products/lamboot/)

> The UDF frontend of the [`lamfold`](../lamfold) read-only media stack:
> Clean-room UDF (ECMA-167 / OSTA UDF), for volumes with one physical partition.

Reads over a `lamfold::BlockSource` and implements `lamfold::FoldFrontend`, so it
composes through `dispatch_fs_over_source` and co-resides with `lamfold-iso` on
UDF Bridge optical media.

- **Website:** [LamBoot](https://lamco.ai/products/lamboot/), the bootloader lamfold is written for
- **Documentation:** [docs.rs/lamfold-udf](https://docs.rs/lamfold-udf) and the [LamBoot docs](https://lamco.ai/products/lamboot/docs/)
- **Repository:** [github.com/lamco-admin/lamfold](https://github.com/lamco-admin/lamfold)
- **Company:** [Lamco Development LLC](https://lamco.ai/)

## What it reads

| Capability | State |
| ---------- | ----- |
| Logical blocks of 512, 1024, 2048 and 4096 bytes; anchors at sector 256, N-256 and N | Read |
| Main volume descriptor sequence, File Set, root ICB; descriptor tags verified | Read |
| File Entries and Extended File Entries (UDF 2.00 and later) | Read |
| Inline, short_ad and long_ad data, with allocation-extent continuation; sparse files | Read |
| Names (Latin-1 and UTF-16), symbolic links, and permission bits as `Metadata::mode`; lookup is case-sensitive | Read |
| Sparable (CD-RW, DVD-RW), virtual (VAT, write-once) and metadata (UDF 2.50 and later) partitions; more than one partition; extended_ad | Refused as `Unsupported` |
| Extended attributes, named streams, owners, times, volume label; the reserve descriptor sequence; multisession | Not read |

A name that is `.`, `..`, empty or undecodable, or that holds `/` or NUL, isn't
listed, and a File Entry that can't be read lists as `Other` instead of failing its
directory. A block address that would wrap is `Corrupt`, and a file with too many
extents or a directory with too many entries is `Unsupported`.

Checked against `mkudffs` images (UDF 1.02 to 2.01, every block size) populated
by the kernel through a loop mount, and against `genisoimage -udf` images.
Windows install media haven't been checked against this version. Builds
`no_std`; `#![forbid(unsafe_code)]`.

## Installation

```sh
cargo add lamfold-udf
```

## Clean-room posture

Derived only from the ECMA-167 and OSTA UDF specifications and the permissive
references in `NOTICE`. Linux `fs/udf` and `udftools` (GPL) are fenced off:
Never read or copied; udftools only builds the fixtures.

## Contributing

Issues and pull requests are welcome at
[github.com/lamco-admin/lamfold](https://github.com/lamco-admin/lamfold). A
change to the read path should come with a fixture built by a real tool
(`mkudffs` and a loop mount, as the scripts in `tests/fixtures` do).

## License

MIT OR Apache-2.0, copyright Lamco Development LLC.
