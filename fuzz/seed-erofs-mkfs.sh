#!/bin/bash
# Seeds the erofs fuzz targets with small images from a real mkfs.erofs, one per
# compression option, over the tree the LZ4 fixtures use. Needs mkfs.erofs
# (set MKFS to another binary, such as a 1.9.4 build) and python3. Safe to rerun.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
fx="$here/../crates/lamfold-erofs/tests/fixtures"
MKFS=${MKFS:-mkfs.erofs}
work=$(mktemp -d "${TMPDIR:-/var/tmp}/erofs-seed.XXXXXX")
trap 'rm -rf "$work"' EXIT
python3 "$fx/lz4-nopadding-tree.py" "$work/tree" "$work/manifest" >/dev/null
build() {  # build NAME OPTS...
    name=$1; shift
    $MKFS -d0 "$@" "$work/$name.erofs" "$work/tree" >/dev/null 2>&1 || return 0
    for t in fuzz_erofs_walk fuzz_erofs_read fuzz_erofs_compressed fuzz_erofs_policy; do
        mkdir -p "$here/corpus/$t"
    done
    cp -n "$work/$name.erofs" "$here/corpus/fuzz_erofs_walk/mkfs-$name.erofs"
    python3 - "$work/$name.erofs" "$here/corpus" "mkfs-$name.erofs" <<'PY'
import os, struct, sys
img, out, name = sys.argv[1:4]
image = open(img, "rb").read()
ops = b"".join(struct.pack("<BBHIHH", p, 0, o & 0xFFFF, o >> 16, n, 0)
               for p, o, n in [(0, 0, 4096), (1, 5000, 9000), (2, 70000, 3000), (3, 0, 65535), (4, 300000, 4096), (5, 1000000, 50000)])
body = struct.pack("<I", len(image)) + image + ops
for t in ("fuzz_erofs_read", "fuzz_erofs_compressed"):
    open(os.path.join(out, t, name), "wb").write(body)
open(os.path.join(out, "fuzz_erofs_policy", name), "wb").write(bytes([0x1F, 0, 16, 255, 255, 255, 255]) + body)
PY
}
build lz4 -zlz4
build lz4hc -zlz4hc,12 -C65536
build lz4-legacy -zlz4 -E legacy-compress
build lz4-dedupe -zlz4 -E dedupe
build lz4-b1024 -zlz4 -b1024
build lzma -zlzma -C65536
build deflate -zdeflate -C65536
build zstd -zzstd -C65536
build mixed -zlz4:lzma -C32768
build chunk --chunksize=8192
build chunk-indexes --chunksize=8192 -E force-chunk-indexes
build ztailpacking -zlz4 -E ztailpacking
build plain
build lz4-fragments -zlz4 -E fragments
build lzma-allfrag -zlzma -C16384 -E all-fragments,fragdedupe=inode
build zt-lz4hc -zlz4hc -E ztailpacking
build fragments-dedupe-zt -zlz4hc,12 -C16384 -E fragments,dedupe,ztailpacking
build zstd-fragments -zzstd -E fragments
# Blocks above 4 KiB need a mkfs.erofs built with MAX_BLOCK_SIZE=65536.
build lz4-b8k -zlz4 -b8192
build zstd-b16k -zzstd -b16384
build frag-b16k -zlz4 -E fragments -b16384
build lzma-b64k -zlzma -b65536
build lz4-b64k -zlz4 -b65536 -E fragments
