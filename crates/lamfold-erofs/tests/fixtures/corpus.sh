#!/bin/bash
# The regression corpus: Build an image with each option set below, walk it with
# `examples/walk.rs` and compare every file's SHA-256, every symlink target and
# the listing with the source tree. Every image must come out identical, or be
# refused with the typed error named for it. Run it before a release.
#
#   MKFS86=mkfs.erofs MKFS94=/path/to/1.9.4/mkfs.erofs MKFS64=/path/to/MAX64K/mkfs.erofs \
#     tests/fixtures/corpus.sh
#
# MKFS86 is erofs-utils 1.8.6 or later, MKFS94 is 1.9.4 or later, MKFS64 is 1.9.4
# built with MAX_BLOCK_SIZE=65536 (blocks above 4 KiB). A line for a tool that
# isn't set is skipped. The trees are the fixtures' own (fragments-tree.py and
# blocks-tree.py); the tail-size and block-size classes are in them.
set -uo pipefail
cd "$(dirname "$0")/../.."
FX=tests/fixtures
WORK=$(mktemp -d "${TMPDIR:-/var/tmp}/erofs-corpus.XXXXXX")
trap 'rm -rf "$WORK"' EXIT
cargo build --release --example walk --features lz4,deflate,zstd,lzma >/dev/null 2>&1 || { echo "build failed"; exit 2; }
WALK=$(cargo metadata --format-version 1 --no-deps | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')/release/examples/walk
python3 $FX/fragments-tree.py "$WORK/frag" "$WORK/frag.sha" >/dev/null
python3 $FX/blocks-tree.py "$WORK/blocks" "$WORK/blocks.sha" >/dev/null
python3 $FX/blocks-tree.py "$WORK/blocks-large" "$WORK/blocks-large.sha" large >/dev/null
for t in frag blocks blocks-large; do python3 $FX/tree-manifest.py "$WORK/$t" > "$WORK/$t.manifest"; done
fail=0; total=0
# name|tool|tree|options|expected (ok, or a substring of the open error)
while IFS='|' read -r name tool tree opts expect; do
  [ -z "$name" ] && continue
  case $tool in 86) mk=${MKFS86:-};; 94) mk=${MKFS94:-};; 64) mk=${MKFS64:-};; esac
  [ -z "$mk" ] && continue
  total=$((total + 1))
  if ! $mk -d0 $opts "$WORK/$name.erofs" "$WORK/$tree" >/dev/null 2>&1; then echo "SKIP $name (mkfs refused the options)"; continue; fi
  "$WALK" "$WORK/$name.erofs" > "$WORK/$name.out" 2>&1
  if [ "$expect" = ok ]; then
    if diff -q "$WORK/$name.out" "$WORK/$tree.manifest" >/dev/null; then echo "ok   $name"; else echo "FAIL $name"; fail=$((fail + 1)); fi
  else
    if head -1 "$WORK/$name.out" | grep -qF "$expect"; then echo "ok   $name (refused: $expect)"; else echo "FAIL $name (expected refusal: $expect)"; fail=$((fail + 1)); fi
  fi
done <<'COMBOS'
plain|86|frag||ok
inode-compact|86|frag|-E force-inode-compact|ok
chunk4k|86|frag|--chunksize=4096|ok
lz4|86|frag|-zlz4|ok
lz4hc12-C64k|86|frag|-zlz4hc,12 -C65536|ok
lz4-legacy|86|frag|-zlz4 -E legacy-compress|ok
lz4-dedupe|86|frag|-zlz4 -E dedupe|ok
lzma-C1M|86|frag|-zlzma -C1048576|ok
lzma-dedupe|86|frag|-zlzma -C16384 -E dedupe|ok
deflate-C32k|86|frag|-zdeflate -C32768|ok
deflate-dedupe|86|frag|-zdeflate -E dedupe|ok
zstd-C64k|86|frag|-zzstd -C65536|ok
zstd-dedupe|86|frag|-zzstd -E dedupe|ok
mixed-algs|94|frag|-zlz4:lzma|ok
b1024-lz4|86|frag|-b1024 -zlz4|ok
b2048-zstd|86|frag|-b2048 -zzstd|ok
ztailpacking-lz4hc|86|frag|-zlz4hc -E ztailpacking|ok
ztailpacking-lzma|86|frag|-zlzma -E ztailpacking|ok
fragments-lz4|86|frag|-zlz4 -E fragments|ok
fragments-lzma-C1M|86|frag|-zlzma,6 -C1048576 -E fragments|ok
allfragments-lzma|86|frag|-zlzma -C16384 -E all-fragments,fragdedupe=inode|ok
allfragments-zstd|86|frag|-zzstd -E all-fragments|ok
allfragments-deflate|86|frag|-zdeflate -E all-fragments|ok
fragments-zstd-fragdedupe|94|frag|-zzstd -C16384 -E fragments,fragdedupe=inode|ok
openwrt|86|frag|-zlz4hc,12 -C16384 -E fragments,dedupe,ztailpacking|ok
zD|94|frag|-zlz4 --zD=1|ok
zD-allfragments|94|frag|-zlz4 --zD=1 -E all-fragments|ok
b8k-lz4|64|blocks|-b8192 -zlz4|ok
b8k-lzma-C32k|64|blocks|-b8192 -zlzma -C32768|ok
b8k-ztailpacking|64|blocks|-b8192 -zlz4hc -E ztailpacking|ok
b8k-compact-inodes|64|blocks|-b8192 -zlz4 -E force-inode-compact|ok
b16k-zstd|64|blocks|-b16384 -zzstd|ok
b16k-fragments|64|blocks|-b16384 -zlz4 -E fragments|ok
b16k-allfragments|64|blocks|-b16384 -zlzma -E all-fragments,fragdedupe=inode|ok
b16k-dedupe|64|blocks|-b16384 -zzstd -E dedupe|ok
b16k-chunk|64|blocks|-b16384 --chunksize=65536|ok
b32k-deflate|64|blocks-large|-b32768 -zdeflate|ok
b64k-plain|64|blocks-large|-b65536|ok
b64k-lzma|64|blocks-large|-b65536 -zlzma|ok
b64k-fragments|64|blocks-large|-b65536 -zlz4 -E fragments|ok
b64k-chunk|64|blocks-large|-b65536 --chunksize=131072|ok
48bit|94|frag|-E 48bit|48-bit layout
48bit-lz4|94|frag|-zlz4 -E 48bit|48-bit layout
metabox|94|frag|-zlz4 -m4096|metabox
COMBOS
echo "$((total - fail)) of $total as expected"
exit $((fail > 0))
