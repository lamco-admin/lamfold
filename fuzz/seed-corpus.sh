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
# The erofs fixtures are stored as NAME.zst; unpack them into the corpus.
mkdir -p "$here/corpus/fuzz_erofs_walk"
for z in "$crates"/lamfold-erofs/tests/fixtures/*.zst; do
    case $z in *.blob.zst) continue;; esac
    n=$(basename "$z" .zst)
    [ -e "$here/corpus/fuzz_erofs_walk/$n" ] || zstd -dc -q "$z" > "$here/corpus/fuzz_erofs_walk/$n"
done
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

# The zstd corpus the tests use, as one frame per seed (the small ones), for the
# differential target and for decode_into, whose input leads with a 4-byte header
# (codec 4 is zstd, then the buffer length).
python3 - "$crates/lamfold/tests/fixtures/zstd-corpus.bin" "$here/corpus" <<'PY'
import os, struct, sys
src, out = sys.argv[1:3]
data = open(src, "rb").read()
at = 0
os.makedirs(os.path.join(out, "fuzz_zstd_differential"), exist_ok=True)
os.makedirs(os.path.join(out, "fuzz_decode_into"), exist_ok=True)
os.makedirs(os.path.join(out, "fuzz_zstd_frame_checks"), exist_ok=True)
frames = {}
while at < len(data):
    name_len = data[at]
    name = data[at + 1 : at + 1 + name_len].decode()
    at += 1 + name_len
    _kind, plain_len, frame_len = struct.unpack("<BII", data[at : at + 9])
    at += 9
    frame = data[at : at + frame_len]
    at += frame_len
    if frame_len > 8192:
        continue
    open(os.path.join(out, "fuzz_zstd_differential", name), "wb").write(frame)
    open(os.path.join(out, "fuzz_zstd_frame_checks", name), "wb").write(frame)
    frames[name] = frame
    header = bytes([4]) + struct.pack("<H", min(plain_len, 65535)) + bytes([0])
    open(os.path.join(out, "fuzz_decode_into", name), "wb").write(header + frame)
# The damaged frames the frame-check tests use, one file each.
cases = os.path.join(os.path.dirname(src), "zstd-lenient-cases.txt")
for n, line in enumerate(open(cases)):
    cols = line.rstrip("\n").split("\t")
    op = cols[1].split(" ")
    if cols[0] in frames and op[0] == "flip":
        bad = bytearray(frames[cols[0]])
        bad[int(op[1])] ^= int(op[2])
        open(os.path.join(out, "fuzz_zstd_frame_checks", "damaged-%d" % n), "wb").write(bytes(bad))
PY

# dm-verity: the superblock, the root hash and the hash image of each fixture
# with its superblock at offset 0, behind a mode byte of 0 (the raw mode).
python3 - "$crates/lamfold/tests/fixtures/dmverity" "$here/corpus/fuzz_dmverity" <<'PY'
import os, subprocess, sys
src, out = sys.argv[1:3]
os.makedirs(out, exist_ok=True)
for line in open(os.path.join(src, "index.txt")):
    name, alg, ver, sb, start, dbs, hbs, blocks, salt, root = line.split()
    if sb != "0":
        continue
    image = subprocess.run(["zstd", "-dc", os.path.join(src, name + ".hash.zst")], capture_output=True).stdout
    if len(image) > 60000:
        continue
    open(os.path.join(out, name), "wb").write(b"\x00" + image[:512] + bytes.fromhex(root) + image)
PY

# The erofs read targets take an image, then twelve bytes per read. Seed them from
# the small fixtures with reads at the start, the middle, the end and across a
# pcluster boundary, and the policy target with a head that allows everything.
python3 - "$crates/lamfold-erofs/tests/fixtures" "$here/corpus" <<'PY'
import glob, os, struct, subprocess, sys
fx, out = sys.argv[1:3]
for t in ("fuzz_erofs_read", "fuzz_erofs_compressed", "fuzz_erofs_policy", "fuzz_erofs_offset"):
    os.makedirs(os.path.join(out, t), exist_ok=True)


def op(pick, raw, off, ln):
    return struct.pack("<BBHIHH", pick, raw, off & 0xFFFF, off >> 16, ln, 0)[:12]


ops = b"".join([op(0, 0, 0, 4096), op(1, 0, 5000, 9000), op(0, 0, 70000, 3000), op(2, 0, 0, 65535), op(0, 1, 0xFFFFFFFF, 100)])
for path in sorted(glob.glob(fx + "/*.erofs.zst")) + [fx + "/erofs.img.zst"]:
    image = subprocess.run(["zstd", "-dc", "-q", path], check=True, capture_output=True).stdout
    if len(image) > 150000:
        continue
    name = os.path.basename(path)[:-4]
    body = struct.pack("<I", len(image)) + image + ops
    for t in ("fuzz_erofs_read", "fuzz_erofs_compressed"):
        open(os.path.join(out, t, name), "wb").write(body)
    open(os.path.join(out, "fuzz_erofs_policy", name), "wb").write(bytes([0x1F]) + bytes([0, 16, 255, 255, 255, 255]) + body)
    for at in (0, 512, 4097):
        open(os.path.join(out, "fuzz_erofs_offset", "%d-%s" % (at, name)), "wb").write(struct.pack("<H", at) + body)
PY
