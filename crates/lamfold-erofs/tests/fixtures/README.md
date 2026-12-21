# Fixtures

The images here are test data, not source. `regenerate.sh` rebuilds the ones
made by `mkfs.erofs` (it needs erofs-utils 1.9 for a few of them). The hostile
images below are assembled byte by byte by `craft-hostile.py` (run it as
`CRAFT_OUT=. python3 craft-hostile.py NAME [ARG]`, then `./pack-fixtures.sh`; the zstd frames need the
`zstd` command line tool). They are sparse, so each is a few blocks of content
inside zeroes. They are not valid filesystems on purpose. Each one claims
something its bytes don't back, and the tests pin what the reader does about it.

| Image | Claim | Test |
| ----- | ----- | ---- |
| `zstdshort3.erofs` | Three 4096-byte pclusters, the first zstd frame decodes to 1000 bytes | `erofs_hostile_zstd.rs` |
| `dir500m.erofs` | A root directory of 500 MiB in a 12 KiB image | `erofs_hostile_bounds.rs` |
| `chunkdir-8192.erofs` | A chunk-based directory whose 8192 chunks all name one real directory block | `erofs_hostile_bounds.rs` |
| `chunkend.erofs` | A chunk-based file of `u64::MAX` bytes | `erofs_chunk_indexes.rs` |

`lz4_legacy.erofs` and `lz4_dedupe.erofs` are real `mkfs.erofs` 1.8.6 images
(`-E legacy-compress` and `-E dedupe`) of the tree `lz4-nopadding-tree.py` writes;
`lz4_nopadding.sha256` lists each file's SHA-256, size and path.

`chunk_indexes.erofs` is a real `mkfs.erofs` 1.9.4 image built with
`--chunksize=8192 -E force-chunk-indexes` (8-byte chunk indexes on one device)
from the tree `chunk-indexes-tree.py` writes; `chunk_indexes.sha256` lists each
file's SHA-256, size and path.

`hole_full.erofs` was edited after mkfs wrote it (a hole bit set in one index
entry) and its superblock checksum recomputed, so it still opens.

`composefs_small.erofs` is a real `mkcomposefs` 1.0.8 image (`--digest-store`)
of the tree `composefs-tree.py` writes. Its `big.txt` and `sub/mid.bin` keep
their data in the object store (`composefs-info ls` prints the object paths the
tests compare against).

## Fragments, ztailpacking, dedupe and large blocks

`frag_*.erofs`, `dedupe_deflate.erofs` and `dedupe_lzma.erofs` are real
`mkfs.erofs` images (1.8.6, and 1.9.4 for `frag_zstd`) of the trees
`fragments-tree.py` writes; `fragments.sha256` and `partial.sha256` list each
file's SHA-256, size and path. `regenerate-fragments.sh` has the options of each:
`-E ztailpacking`, `-E fragments`, `-E all-fragments,fragdedupe=inode`,
OpenWrt's `-E fragments,dedupe,ztailpacking`, and `-E dedupe`.

`blk8k_*`, `blk16k_*`, `blk32k_*` and `blk64k_*` are 1.9.4 images with the
block size in their name, built by `regenerate-blocks.sh`. They need an
erofs-utils built with `./configure MAX_BLOCK_SIZE=65536`, because the packaged
tool refuses blocks above 4 KiB. The trees come from `blocks-tree.py`
(`blocks.sha256` for 8 and 16 KiB, `blocks-large.sha256` for 32 and 64 KiB).

`names_*.erofs`, `dirblkbits_set.erofs` and `lz4_distance.erofs` are assembled
by `craft-hostile.py names-fixtures`: directory names with a NUL, a slash and
bytes that aren't UTF-8, a superblock with `dirblkbits` set, and an LZ4 volume
whose `lz4_max_distance` has bit 1 set and whose bytes after the superblock
look like an LZMA config.

Every image and payload is stored as `NAME.zst` (zstd -19; the images are mostly
zero padding), about 2 MB together against 4.4 MB raw. `tests/support/fixture.rs`
unpacks them (`fixture!("NAME")`), `pack-fixtures.sh` packs new ones and each
`regenerate*.sh` ends by running it. To use an image with a tool, unpack it
first: `zstd -d NAME.zst`. A test (`fixture_storage.rs`) fails if a raw image is
committed.

`corpus.sh` is the wider regression run: It builds the images of 65
option sets from the same trees with whichever mkfs.erofs builds you give it,
walks each with `examples/walk.rs` and diffs the listing, every file's SHA-256
and every symlink target against `tree-manifest.py` of the source tree. Run it
before a release.
