#!/bin/sh
# One tree under each compressor and layout this reader claims, with a manifest
# taken from the source tree. Devices, fifos, sockets and the xattrs that turn
# their inodes into the extended types come from pseudo definitions, so no root
# is needed. MKSQUASHFS has to be 4.7 or later.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
: "${MKSQUASHFS:=mksquashfs}"
work=$(mktemp -d /var/tmp/lamfold-features.XXXXXX)
trap 'rm -rf "$work"' EXIT
umask 022
python3 -I "$here/features-tree.py" "$work/tree" "$here/features.manifest"

pack() {
    name=$1
    shift
    "$MKSQUASHFS" "$work/tree" "$work/$name.sqfs" -noappend -quiet -no-progress \
        -b 16K -all-root -mkfs-time 0 \
        -p 'chr c 600 0 0 1 3' -p 'blk b 600 0 0 7 1' \
        -p 'fifo i 600 0 0 f' -p 'sock i 600 0 0 s' \
        -p 'xchr c 600 0 0 1 5' -p 'xchr x security.a=1' \
        -p 'xblk b 600 0 0 8 1' -p 'xblk x security.a=2' \
        -p 'xfifo i 600 0 0 f' -p 'xfifo x security.a=3' \
        -p 'xsock i 600 0 0 s' -p 'xsock x security.a=4' \
        -p 'xlink s 777 0 0 small' -p 'xlink x security.a=5' \
        "$@"
    zstd -19 -q -f "$work/$name.sqfs" -o "$here/features-$name.sqfs.zst"
}
pack gzip -comp gzip -tailends
pack lz4 -comp lz4
pack lz4hc -comp lz4 -Xhc
pack lzo -comp lzo
pack zstd1 -comp zstd -Xcompression-level 1
pack zstd19 -comp zstd -Xcompression-level 19 -always-use-fragments
pack zstd22 -comp zstd -Xcompression-level 22 -no-fragments
