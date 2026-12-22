#!/bin/sh
# Directories of 100 and 5,000 empty files, the second long enough for
# mksquashfs to give it an index. Name lengths vary so that headers and
# metadata block ends fall at different places in them.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d /var/tmp/lamfold-dirs.XXXXXX)
trap 'rm -rf "$work"' EXIT
python3 -I - "$work/tree" <<'PY'
import sys
import os

for count in (100, 5000):
    path = "%s/d%d" % (sys.argv[1], count)
    os.makedirs(path)
    for i in range(count):
        open("%s/n%05d%s" % (path, i, "x" * (i % 7)), "w").close()
PY
mksquashfs "$work/tree" "$work/dirs.sqfs" -noappend -quiet -no-progress \
    -comp gzip -all-root -all-time 0 -mkfs-time 0 -no-exports
zstd -19 -q -f "$work/dirs.sqfs" -o "$here/dirs.sqfs.zst"
