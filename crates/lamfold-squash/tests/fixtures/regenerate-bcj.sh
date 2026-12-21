#!/bin/sh
# One xz image per branch filter, each holding code for that architecture.
# mksquashfs stores a block filtered only when that's smaller than without, so
# a filter ID in a data block shows the filter rewrote its bytes; the test
# looks for it. MKSQUASHFS has to be 4.7 or later, for arm64 and riscv. Needs
# llvm-mc and llvm-objcopy.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
: "${MKSQUASHFS:=mksquashfs}"
work=$(mktemp -d /var/tmp/lamfold-bcj.XXXXXX)
trap 'rm -rf "$work"' EXIT
umask 022
python3 -I "$here/bcj-code.py" "$work"
for arch in x86 arm armthumb arm64 powerpc ia64 sparc riscv; do
    mkdir "$work/$arch"
    cp "$work/$arch.bin" "$work/$arch/code"
    "$MKSQUASHFS" "$work/$arch" "$work/$arch.sqfs" -noappend -quiet -no-progress \
        -comp xz -Xbcj "$arch" -b 64K -no-fragments -all-root -all-time 0 \
        -mkfs-time 0 -no-exports
    zstd -19 -q -f "$work/$arch.sqfs" -o "$here/bcj-$arch.sqfs.zst"
    (cd "$work" && sha256sum "$arch.bin")
done >"$here/bcj.sha256"
