#!/bin/bash
# Build the fragment, ztailpacking and partial-reference fixtures:
#   frag_zt_lz4hc, frag_zt_lzma   mkfs.erofs 1.8.6  -E ztailpacking
#   frag_lz4                      1.8.6             -E fragments (plain pclusters interlaced)
#   frag_all_lzma                 1.8.6             -E all-fragments,fragdedupe=inode (packed inode compressed)
#   frag_zstd                     1.9.4             -E fragments,fragdedupe=inode
#   frag_dedupe_zt                1.8.6             -E fragments,dedupe,ztailpacking (OpenWrt's set)
#   dedupe_deflate                1.8.6             -E dedupe
#   dedupe_lzma                   1.8.6             -E dedupe over the `partial` tree
# MKFS is a 1.8.6 or later mkfs.erofs; MKFS94 is a 1.9.4 one (frag_zstd only).
# Each image has a manifest of "sha256 size /path" lines from fragments-tree.py:
# fragments.sha256 for the main tree, partial.sha256 for dedupe_lzma.
set -euo pipefail
cd "$(dirname "$0")"
MKFS="${MKFS:-mkfs.erofs}"
MKFS94="${MKFS94:-$MKFS}"
WORK=$(mktemp -d "${TMPDIR:-/var/tmp}/regen-frag.XXXXXX")
trap 'rm -rf "$WORK"' EXIT
python3 fragments-tree.py "$WORK/main" fragments.sha256
python3 fragments-tree.py "$WORK/partial" partial.sha256 partial
$MKFS -d0 -zlz4hc -E ztailpacking frag_zt_lz4hc.erofs "$WORK/main"
$MKFS -d0 -zlzma -E ztailpacking frag_zt_lzma.erofs "$WORK/main"
$MKFS -d0 -zlz4 -E fragments frag_lz4.erofs "$WORK/main"
$MKFS -d0 -zlzma -C16384 -E all-fragments,fragdedupe=inode frag_all_lzma.erofs "$WORK/main"
$MKFS94 -d0 -zzstd -C16384 -E fragments,fragdedupe=inode frag_zstd.erofs "$WORK/main"
$MKFS -d0 -zlz4hc,12 -C16384 -E fragments,dedupe,ztailpacking frag_dedupe_zt.erofs "$WORK/main"
$MKFS -d0 -zdeflate -E dedupe dedupe_deflate.erofs "$WORK/main"
$MKFS -d0 -zlzma -C16384 -E dedupe dedupe_lzma.erofs "$WORK/partial"
./pack-fixtures.sh
