#!/usr/bin/env python3
"""Write the tree behind lz4_legacy.erofs and lz4_dedupe.erofs, and its manifest.

usage: lz4-nopadding-tree.py TREE_DIR MANIFEST
Each manifest line is "sha256 size /path". Zero runs and holes make the dedupe
image share pclusters; the 4 KiB-multiple text sizes make the legacy image pad
streams after their end.
"""
import hashlib, os, random, sys

random.seed(7)
root, manifest = sys.argv[1], sys.argv[2]


def text(n, tag):
    out, k = [], 0
    while sum(map(len, out)) < n:
        out.append(f"lamfold-erofs legacy lz4 {tag} line {k}\n".encode())
        k += 1
    return b"".join(out)[:n]


files = {
    "sizes/f12288.txt": text(12288, "a"),
    "sizes/f65536.txt": text(65536, "b"),
    "sizes/f65537.txt": text(65537, "c"),
    "mixed.bin": text(20000, "d") + bytes(random.getrandbits(8) for _ in range(9000)) + text(30000, "e"),
    "zeros.bin": bytes(2 * 1024 * 1024),
    "holes.bin": bytes(300000) + text(5000, "f") + bytes(700000) + text(3000, "g"),
    "small.txt": b"tiny\n",
}
lines = []
for name, data in sorted(files.items()):
    path = os.path.join(root, name)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "wb") as f:
        f.write(data)
    lines.append(f"{hashlib.sha256(data).hexdigest()} {len(data)} /{name}")
with open(manifest, "w") as f:
    f.write("\n".join(lines) + "\n")
