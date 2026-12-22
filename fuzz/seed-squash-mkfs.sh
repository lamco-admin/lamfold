#!/bin/sh
# Seeds the squashfs fuzz targets with small images from a real mksquashfs, one
# per compressor and layout option. Needs mksquashfs (set MKSQUASHFS to another
# binary, such as a 4.7 build) and python3. Safe to rerun.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
MKSQUASHFS=${MKSQUASHFS:-mksquashfs}
work=$(mktemp -d "${TMPDIR:-/var/tmp}/squash-seed.XXXXXX")
trap 'rm -rf "$work"' EXIT
python3 - "$work/tree" <<'PY'
import os, sys
t = sys.argv[1]
os.makedirs(t + "/d/e")
os.makedirs(t + "/many")
def put(name, data):
    with open(os.path.join(t, name), "wb") as f:
        f.write(data)
put("empty", b"")
put("small", b"small file\n")
put("d/two-blocks", bytes(range(256)) * 40)
put("d/e/tail", b"abc" * 3000)
with open(t + "/sparse", "wb") as f:
    f.seek(300000)
    f.write(b"end")
for i in range(300):
    put("many/f%03d" % i, b"x" * (i % 40))
os.makedirs(t + "/indexed")
for i in range(1500):
    put("indexed/n%05d" % i, b"")
os.symlink("d/e/tail", t + "/link")
with open(os.path.dirname(t) + "/xattrs", "w") as f:
    # Repeated values are stored once and referred to.
    for i in range(40):
        f.write("many/f%03d x user.same=%s\n" % (i, "v" * 200))
        f.write("many/f%03d x trusted.n=%d\n" % (i, i))
    for i in range(60):
        f.write("small x user.k%02d=%s\n" % (i, "w" * i + "w"))
    f.write("d x security.big=%s\n" % ("b" * 9000))
    f.write("link x security.a=1\n")
with open(os.path.dirname(t) + "/xattrs-small", "w") as f:
    f.write("small x user.a=1\nd x user.a=1\nlink x trusted.b=22\n")
os.link(t + "/small", t + "/d/again")
PY
for target in fuzz_squash_walk fuzz_squash_read; do
    mkdir -p "$here/corpus/$target"
done
build() {
    name=$1
    shift
    "$MKSQUASHFS" "$work/tree" "$work/$name.sqfs" -noappend -no-progress -quiet -nopad "$@" >/dev/null 2>&1 || return 0
    for target in fuzz_squash_walk fuzz_squash_read; do
        cp "$work/$name.sqfs" "$here/corpus/$target/mkfs-$name.sqfs"
    done
}
build gzip -b 4096
build xz -comp xz -b 4096
build xz-options -comp xz -b 8192 -Xbcj x86
build zstd -comp zstd -b 4096
build lz4 -comp lz4 -b 4096
build lzo -comp lzo -b 4096
build stored -noI -noD -noF -noX -b 4096
build nofrag -comp gzip -b 4096 -no-fragments
build big-blocks -comp gzip -b 131072
build inodes -b 4096 -noI -noD -noF -noId \
    -p 'chr c 600 1 2 1 3' -p 'chr x security.a=1' -p 'fifo i 600 3 4 f' \
    -p 'blk b 600 5 6 8 1' -p 'sock i 600 7 8 s'
build xattrs -b 4096 -pf "$work/xattrs"
build xattrs-stored -b 4096 -noX -noI -pf "$work/xattrs"
build xattrs-small -b 4096 -noX -pf "$work/xattrs-small"
build no-exports -b 4096 -no-exports
