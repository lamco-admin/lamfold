#!/usr/bin/env python3
"""Write the tree behind chunk_indexes.erofs, and its manifest.

usage: chunk-indexes-tree.py TREE_DIR MANIFEST
Each manifest line is "sha256 size /path". The sparse file has holes at its
start, middle and end, so chunk entries at the null address are exercised.
"""
import hashlib, os, sys

root, manifest = sys.argv[1], sys.argv[2]
os.makedirs(root, exist_ok=True)


def text(n, tag):
    out, k = [], 0
    while sum(map(len, out)) < n:
        out.append(f"lamfold-erofs chunk index {tag} line {k}\n".encode())
        k += 1
    return b"".join(out)[:n]


files = {
    "a.txt": text(20000, "a"),
    "sparse.bin": bytes(30000) + text(5000, "b") + bytes(20000) + text(100, "c") + bytes(9000),
    "small.txt": b"tiny\n",
}
lines = []
for name, data in sorted(files.items()):
    with open(os.path.join(root, name), "wb") as f:
        f.write(data)
    lines.append(f"{hashlib.sha256(data).hexdigest()} {len(data)} /{name}")
with open(manifest, "w") as f:
    f.write("\n".join(lines) + "\n")
