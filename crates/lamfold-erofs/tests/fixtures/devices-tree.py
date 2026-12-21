#!/usr/bin/env python3
"""Write the tree the chunk and device images are built from.

usage: devices-tree.py TREE_DIR [MANIFEST [small]]
With MANIFEST, also write "sha256 size /path" lines for the regular files; with
`small` the tree is a few tens of KiB (the committed fixtures) instead of 2 MiB.
Files of every shape a chunk table has to handle at chunk sizes of 4 KiB and up:
empty, tiny, exactly one chunk and one byte either side, many chunks, a sparse
file with holes at the start, the middle and the end, identical files (mkfs
shares their chunks), and a large incompressible one. Content is deterministic.
"""
import hashlib, os, random, sys

root = sys.argv[1]
manifest = sys.argv[2] if len(sys.argv) > 2 else None
small = len(sys.argv) > 3 and sys.argv[3] == "small"
os.makedirs(root, exist_ok=True)


def noise(n, seed):
    r = random.Random(seed)
    return bytes(r.getrandbits(8) for _ in range(n))


def text(n, tag):
    out, k = [], 0
    while sum(map(len, out)) < n:
        out.append(f"lamfold-erofs devices {tag} line {k}\n".encode())
        k += 1
    return b"".join(out)[:n]


files = {
    "empty": b"",
    "tiny": b"x",
    "hundred": text(100, "hundred"),
    "chunk-minus-1": noise(4095, 1),
    "chunk-4096": noise(4096, 2),
    "chunk-plus-1": noise(4097, 3),
    "chunk-8192": noise(8192, 4),
    "chunk-65536": noise(65536, 5),
    "many-4k": noise(4096 * 300 + 17, 6),
    "text-100k": text(100_000, "t"),
    "sparse.bin": bytes(30000) + noise(5000, 7) + bytes(70000) + noise(100, 8) + bytes(9000),
    "all-zero": bytes(50000),
    "same-a": noise(20000, 9),
    "same-b": noise(20000, 9),
    "big-1m": noise(1 << 20, 10),
    "dir/nested-small": text(300, "nested"),
    "dir/nested-chunk": noise(65536, 11),
    "dir/deeper/leaf": noise(12345, 12),
}
if small:
    for name in ("chunk-65536", "many-4k", "text-100k", "big-1m", "dir/nested-chunk"):
        del files[name]
    files["many-4k"] = noise(4096 * 7 + 17, 6)
    files["text-20k"] = text(20_000, "t")
    files["sparse.bin"] = bytes(9000) + noise(5000, 7) + bytes(8200) + noise(100, 8) + bytes(3000)
    files["dir/nested-chunk"] = noise(8192, 11)
lines = []
for name, data in sorted(files.items()):
    p = os.path.join(root, name)
    os.makedirs(os.path.dirname(p), exist_ok=True)
    with open(p, "wb") as f:
        f.write(data)
    lines.append(f"{hashlib.sha256(data).hexdigest()} {len(data)} /{name}")
if manifest:
    with open(manifest, "w") as f:
        f.write("\n".join(lines) + "\n")
os.symlink("dir/nested-small", os.path.join(root, "link"))
