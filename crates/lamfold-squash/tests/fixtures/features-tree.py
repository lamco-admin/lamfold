# The tree the features-*.sqfs images are made from, and its manifest: One line
# per path with its type, size and the SHA-256 of a file or a link's target.
import hashlib
import os
import sys

root, manifest = sys.argv[1], sys.argv[2]
os.makedirs(root)


def text(n, seed):
    out = bytearray()
    i = 0
    while len(out) < n:
        out += b"%d line %d of the file\n" % (seed, i * i % 9973)
        i += 1
    return bytes(out[:n])


def put(path, data, holes=()):
    full = os.path.join(root, path)
    os.makedirs(os.path.dirname(full), exist_ok=True)
    with open(full, "wb") as f:
        at = 0
        for offset, length in holes:
            f.write(data[at:offset])
            f.seek(length, os.SEEK_CUR)
            at = offset
        f.write(data[at:])
        f.truncate()


put("empty", b"")
put("small", text(100, 1))
put("small2", text(3000, 2))
put("exact", text(32768, 3))
put("multi", text(100000, 4))
put("dir/nested/deep", text(20000, 5))
# Data, a hole of 16 blocks, data, and a tail inside a hole.
put("sparse", text(20000, 6), holes=[(16384, 262144)])
with open(os.path.join(root, "sparse"), "ab") as f:
    f.truncate(f.tell() + 50000)
with open(os.path.join(root, "hole"), "wb") as f:
    f.truncate(300000)
os.makedirs(os.path.join(root, "emptydir"))
os.link(os.path.join(root, "multi"), os.path.join(root, "hardlink"))
os.symlink("dir/nested/deep", os.path.join(root, "link"))

lines = []
for path, dirs, files in os.walk(root):
    for name in dirs + files:
        full = os.path.join(path, name)
        rel = os.path.relpath(full, root)
        if os.path.islink(full):
            lines.append("l %d %s %s" % (len(os.readlink(full)), os.readlink(full), rel))
        elif os.path.isdir(full):
            lines.append("d 0 - %s" % rel)
        else:
            with open(full, "rb") as f:
                data = f.read()
            lines.append("- %d %s %s" % (len(data), hashlib.sha256(data).hexdigest(), rel))
# The pseudo definitions of regenerate-features.sh.
for prefix in ("", "x"):
    for kind, name in (("c", "chr"), ("b", "blk"), ("p", "fifo"), ("s", "sock")):
        lines.append("%s 0 - %s%s" % (kind, prefix, name))
lines.append("l 5 small xlink")
with open(manifest, "w") as f:
    f.write("".join(line + "\n" for line in sorted(lines, key=lambda s: s.split(" ", 3)[3])))
