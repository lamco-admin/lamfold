#!/bin/bash
# Build the extra-device fixtures: chunk-based images whose file data is on a
# `--blobdev` device. Each NAME.erofs is the main device and NAME.blob the extra
# one. The tree is devices-tree.py's small tree (manifest devices.sha256).
#
#   MKFS86  erofs-utils 1.8.6 or later   (devices_86_c4k)
#   MKFS94  erofs-utils 1.9.4            (devices_94_c8k)
#   MKFSDEV erofs-utils dev (0538bc0)    (devices_dev_b1024_c4k, blocks of 1024)
#
# 1.8.6 opens the blob device without creating it, so it must exist first.
set -euo pipefail
cd "$(dirname "$0")"
WORK=$(mktemp -d "${TMPDIR:-/var/tmp}/regen-devices.XXXXXX")
trap 'rm -rf "$WORK"' EXIT
python3 devices-tree.py "$WORK/tree" devices.sha256 small
build() {  # tool name options...
  local mk=$1 name=$2; shift 2
  : > "$name.blob"
  $mk -d0 -T0 "$@" --blobdev="$PWD/$name.blob" "$name.erofs" "$WORK/tree" > /dev/null
}
build "${MKFS86:-mkfs.erofs}" devices_86_c4k --chunksize=4096
build "${MKFS94:?}" devices_94_c8k --chunksize=8192
build "${MKFSDEV:?}" devices_dev_b1024_c4k -b1024 --chunksize=4096
./pack-fixtures.sh
