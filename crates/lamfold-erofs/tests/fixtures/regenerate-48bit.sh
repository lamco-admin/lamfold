#!/bin/bash
# Build the 48-bit layout fixtures: encoded extents (4-byte and 16-byte
# records), dot-omitted directories, and 48-bit chunk indexes on a blob device.
# Compressed ones use the tree of fragments-tree.py (manifest fragments.sha256),
# the chunk one the small tree of devices-tree.py (manifest devices.sha256).
#
#   MKFS94  erofs-utils 1.9.4       (bits48_94_lz4hc)
#   MKFSDEV erofs-utils dev 0538bc0 (the others; MAX_BLOCK_SIZE=65536 not needed)
set -euo pipefail
cd "$(dirname "$0")"
WORK=$(mktemp -d "${TMPDIR:-/var/tmp}/regen-48bit.XXXXXX")
trap 'rm -rf "$WORK"' EXIT
python3 fragments-tree.py "$WORK/frag" "$WORK/frag.sha" > /dev/null
python3 devices-tree.py "$WORK/dev" "$WORK/dev.sha" small
cmp "$WORK/frag.sha" fragments.sha256
cmp "$WORK/dev.sha" devices.sha256
"${MKFS94:?}" -d0 -T0 -E 48bit -zlz4hc bits48_94_lz4hc.erofs "$WORK/frag" > /dev/null
"${MKFSDEV:?}" -d0 -T0 -E 48bit -zlzma -C1048576 bits48_dev_lzma_C1M.erofs "$WORK/frag" > /dev/null
"${MKFSDEV:?}" -d0 -T0 -E 48bit,fragments -zzstd -C16384 bits48_dev_frag_zstd.erofs "$WORK/frag" > /dev/null
"${MKFSDEV:?}" -d0 -T0 -E 48bit -b1024 -zlz4 bits48_dev_b1024_lz4.erofs "$WORK/frag" > /dev/null
: > bits48_dev_dot_blob.blob
"${MKFSDEV:?}" -d0 -T0 -E 48bit,dot-omitted --chunksize=4096 --blobdev="$PWD/bits48_dev_dot_blob.blob" bits48_dev_dot_blob.erofs "$WORK/dev" > /dev/null
./pack-fixtures.sh
