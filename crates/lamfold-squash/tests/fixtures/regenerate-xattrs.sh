#!/bin/sh
# A tree with extended attributes on every inode type, long lists, shared and
# large values, and more xattr ids than one id block holds. MKSQUASHFS has to be
# 4.7 or later.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
: "${MKSQUASHFS:=mksquashfs}"
work=$(mktemp -d /var/tmp/lamfold-xattrs.XXXXXX)
trap 'rm -rf "$work"' EXIT
umask 022
python3 -I "$here/xattr-tree.py" "$work/tree" "$work/pseudo" "$here/xattrs.manifest"
"$MKSQUASHFS" "$work/tree" "$work/xattrs.sqfs" -noappend -quiet -no-progress \
    -b 16K -all-root -mkfs-time 0 -pf "$work/pseudo"
zstd -19 -q -f "$work/xattrs.sqfs" -o "$here/xattrs.sqfs.zst"
