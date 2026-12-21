#!/usr/bin/env bash
# Regenerate fixtures/udf201-bs512.img for tests/udf_kernel.rs.
#
# A UDF 2.01 volume with 512-byte blocks, mkudffs's default on an image file,
# populated by the kernel's UDF driver through a loop mount.
#
#   /readme.txt       "udf 512 root file\n"
#   /sub/inner.txt    "udf 512 nested file\n"
#   /links/rel        -> ../readme.txt
#   /links/abs        -> /sub/inner.txt
#   /links/dir        -> ../sub
#   /modes/...        files and directories with 0444, 4755, 2775 and 1777
#                     (the last three carry setuid, setgid and sticky)
#   /frag/a, /frag/b  60 blocks each, appended in turn so that both fragment
#                     past what a File Entry holds; byte i = (i / 512 + i) & 0xff
#                     in a, and its complement in b
#
# Requires: mkudffs (udftools), the udf kernel module, sudo, python3.
# Usage: ./regenerate-udf201-bs512.sh
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
WORK="$(mktemp -d /var/tmp/lamfold-udf.XXXXXX)"
MNT="$WORK/mnt"
mkdir "$MNT"
cleanup() {
  if findmnt --mountpoint "$MNT" >/dev/null; then sudo umount "$MNT"; fi
  rm -rf "$WORK"
}
trap cleanup EXIT

truncate -s 1M "$WORK/img"
/usr/sbin/mkudffs --media-type=hd --udfrev=0x0201 --blocksize=512 \
  --label=lamfold512 --uuid=0123456789abcdef "$WORK/img" >/dev/null
sudo mount -o loop,rw,bs=512 -t udf "$WORK/img" "$MNT"
findmnt --mountpoint "$MNT" -o FSTYPE -n | grep -qx udf
sudo python3 -I - "$MNT" <<'PY'
import os, sys

os.chdir(sys.argv[1])
for d in ("sub", "links", "frag", "modes"):
    os.mkdir(d)
open("readme.txt", "w").write("udf 512 root file\n")
os.chmod("readme.txt", 0o640)
os.chmod("sub", 0o750)
for name, mode in (("plain", 0o444), ("setuid", 0o4755)):
    open("modes/" + name, "w").write("x")
    os.chmod("modes/" + name, mode)
for name, mode in (("setgid", 0o2775), ("sticky", 0o1777)):
    os.mkdir("modes/" + name)
    os.chmod("modes/" + name, mode)
open("sub/inner.txt", "w").write("udf 512 nested file\n")
os.chmod("sub/inner.txt", 0o600)
os.symlink("../readme.txt", "links/rel")
os.symlink("/sub/inner.txt", "links/abs")
os.symlink("../sub", "links/dir")
for block in range(60):
    for name, flip in (("frag/a", 0), ("frag/b", 0xFF)):
        with open(name, "ab") as f:
            f.write(bytes(((block + i) & 0xFF) ^ flip for i in range(block * 512, block * 512 + 512)))
            f.flush()
            os.fsync(f.fileno())
PY
sync
sudo umount "$MNT"
cp "$WORK/img" "$HERE/udf201-bs512.img"
ls -l "$HERE/udf201-bs512.img"
