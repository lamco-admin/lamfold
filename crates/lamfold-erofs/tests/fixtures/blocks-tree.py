#!/usr/bin/env python3
"""Write the tree behind the blk*.erofs fixtures (block sizes of 8, 16, 32 and
64 KiB), and its manifest.

usage: blocks-tree.py TREE_DIR MANIFEST [large]
Each manifest line is "sha256 size /path". Sizes sit on either side of the block
sizes so each image has a tail of 1 byte, a tail just under a block and an exact
multiple. With `large` the tree is smaller, since an image of 64 KiB blocks
spends a block on every pcluster.
"""
import hashlib, os, random, sys

rnd = random.Random(23)
root, manifest = sys.argv[1], sys.argv[2]
large = len(sys.argv) > 3


def text(n, tag):
    out, k = [], 0
    while sum(map(len, out)) < n:
        out.append(f"lamfold-erofs blocks {tag} line {k} {rnd.randrange(10**4)}\n".encode())
        k += 1
    return b"".join(out)[:n]


files = {"empty": b"", "tiny": b"x"}
if large:
    sizes = (5000, 65535, 65537, 131072)
else:
    sizes = (100, 8191, 8192, 8193, 16383, 16385, 24577, 32769, 70000)
for n in sizes:
    files[f"t/t{n}"] = text(n, f"t{n}")
files["r/rand"] = rnd.randbytes(9000 if not large else 70000)
files["z/mixed"] = text(6000, "m") + bytes(30000) + text(3000, "n")

lines = []
for name, data in sorted(files.items()):
    path = os.path.join(root, name)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "wb") as f:
        f.write(data)
    lines.append(f"{hashlib.sha256(data).hexdigest()} {len(data)} /{name}")
with open(manifest, "w") as f:
    f.write("\n".join(lines) + "\n")
