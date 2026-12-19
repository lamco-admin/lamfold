#!/bin/sh
# Copies the frontends' test fixtures into fuzz/corpus so each walk target
# starts from images that already mount. Run from anywhere; safe to rerun.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
crates="$here/../crates"
seed() {
    target=$1
    shift
    mkdir -p "$here/corpus/$target"
    for f in "$@"; do
        [ -f "$f" ] && cp -n "$f" "$here/corpus/$target/" || true
    done
}
seed fuzz_erofs_walk "$crates"/lamfold-erofs/tests/fixtures/*.erofs "$crates"/lamfold-erofs/tests/fixtures/erofs.img
seed fuzz_iso_walk "$crates"/lamfold-iso/tests/fixtures/*.iso
seed fuzz_squash_walk "$crates"/lamfold-squash/tests/fixtures/*.sqfs
seed fuzz_udf_walk "$crates"/lamfold-udf/tests/fixtures/*.img
seed fuzz_cpio_walk "$crates"/lamfold-cpio/tests/fixtures/*.cpio "$crates"/lamfold-cpio/tests/fixtures/*.newc
seed fuzz_romfs_walk "$crates"/lamfold-romfs/tests/fixtures/*.img
seed fuzz_cramfs_walk "$crates"/lamfold-cramfs/tests/fixtures/*.img

# Inputs that once crashed a target. They sit in the corpus so every run replays
# them first, and a fix that regresses fails the smoke job immediately.
for dir in "$here"/regression/*/; do
    [ -d "$dir" ] || continue
    seed "$(basename "$dir")" "$dir"*
done
