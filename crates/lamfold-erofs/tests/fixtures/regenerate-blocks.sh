#!/bin/bash
# Build the large-block fixtures (blk*.erofs) and their manifests.
# mkfs.erofs refuses blocks above its build's EROFS_MAX_BLOCK_SIZE, which is
# 4096 unless set at configure time, so MKFS must be erofs-utils 1.9.4 built
# with `./configure ... MAX_BLOCK_SIZE=65536`. Manifests are "sha256 size /path"
# lines from blocks-tree.py: blocks.sha256 for the 8 and 16 KiB images,
# blocks-large.sha256 for the 32 and 64 KiB ones.
set -euo pipefail
cd "$(dirname "$0")"
MKFS="${MKFS:-mkfs.erofs}"
WORK=$(mktemp -d "${TMPDIR:-/var/tmp}/regen-blocks.XXXXXX")
trap 'rm -rf "$WORK"' EXIT
python3 blocks-tree.py "$WORK/small" blocks.sha256
python3 blocks-tree.py "$WORK/large" blocks-large.sha256 large
$MKFS -d0 -b8192 -zlz4 blk8k_lz4.erofs "$WORK/small"
$MKFS -d0 -b8192 -zlzma -C32768 blk8k_lzma_C32k.erofs "$WORK/small"
$MKFS -d0 -b8192 -zlz4hc -E ztailpacking blk8k_zt_lz4hc.erofs "$WORK/small"
$MKFS -d0 -b16384 -zzstd blk16k_zstd.erofs "$WORK/small"
$MKFS -d0 -b16384 -zlz4 -E fragments blk16k_frag_lz4.erofs "$WORK/small"
$MKFS -d0 -b16384 -zlzma -E all-fragments,fragdedupe=inode blk16k_allfrag_lzma.erofs "$WORK/small"
$MKFS -d0 -b32768 -zdeflate blk32k_deflate.erofs "$WORK/large"
$MKFS -d0 -b65536 -zlzma blk64k_lzma.erofs "$WORK/large"
$MKFS -d0 -b65536 -zlz4 -E fragments blk64k_lz4_frag.erofs "$WORK/large"
./pack-fixtures.sh
