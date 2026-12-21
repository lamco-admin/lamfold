#!/bin/bash
# Build the metabox fixtures: images with `-m4096`, which put inode metadata in
# a compressed metabox inode (incompat METABOX 0x100 with 48BIT 0x80). The tree
# is fragments-tree.py's (manifest fragments.sha256).
#
#   MKFS94  erofs-utils 1.9.4        (metabox_94_lz4hc, metabox_94_zt_lz4hc)
#   MKFSDEV erofs-utils dev 0538bc0  (metabox_dev_lzma_allfrag, metabox_dev_chunk_blob)
#
# fsck.erofs of 1.9.4 extracts wrong data from a metabox image; the dev one
# agrees with the tree on every one of these except ztailpacking.
set -euo pipefail
cd "$(dirname "$0")"
WORK=$(mktemp -d "${TMPDIR:-/var/tmp}/regen-metabox.XXXXXX")
trap 'rm -rf "$WORK"' EXIT
python3 fragments-tree.py "$WORK/frag" "$WORK/frag.sha" > /dev/null
python3 devices-tree.py "$WORK/dev" "$WORK/dev.sha" small
cmp "$WORK/frag.sha" fragments.sha256
"${MKFS94:?}" -d0 -T0 -m4096 -zlz4hc metabox_94_lz4hc.erofs "$WORK/frag" > /dev/null
"${MKFS94:?}" -d0 -T0 -m4096 -zlz4hc -E ztailpacking metabox_94_zt_lz4hc.erofs "$WORK/frag" > /dev/null
"${MKFSDEV:?}" -d0 -T0 -m4096:lzma -zlzma -E all-fragments,fragdedupe=inode metabox_dev_lzma_allfrag.erofs "$WORK/frag" > /dev/null
: > metabox_dev_chunk_blob.blob
"${MKFSDEV:?}" -d0 -T0 -m4096 --chunksize=4096 --blobdev="$PWD/metabox_dev_chunk_blob.blob" metabox_dev_chunk_blob.erofs "$WORK/dev" > /dev/null
./pack-fixtures.sh
