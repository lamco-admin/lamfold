#!/usr/bin/env python3
"""Write the tree behind the fragment, ztailpacking and dedupe fixtures, and its
manifest.

usage: fragments-tree.py TREE_DIR MANIFEST [partial]
Each manifest line is "sha256 size /path". The tree has tails of every size
class against 4 KiB blocks and 16 KiB pclusters, small files that
`-E all-fragments` packs whole, incompressible files (plain pclusters, stored
rotated with `-E fragments`), and files that share most of their bytes (what
`-E dedupe` and `fragdedupe=inode` deduplicate).
"""
import hashlib, os, random, sys

rnd = random.Random(11)
root, manifest = sys.argv[1], sys.argv[2]


def text(n, tag):
    out, k = [], 0
    while sum(map(len, out)) < n:
        out.append(f"lamfold-erofs fragments {tag} line {k} {rnd.randrange(10**4)}\n".encode())
        k += 1
    return b"".join(out)[:n]


# Sixty distinct lines in random order: Compresses well, so the shared part is
# long in pcluster terms and a deduplicated pcluster outlasts a file's use of it.
lines = [f"entry {i:03d} value {rnd.randrange(1000)}\n".encode() for i in range(60)]
shared = b"".join(rnd.choice(lines) for _ in range(60000 // 18))[:60000]
files = {"empty": b"", "one": b"x"}
for n in (100, 4095, 4096, 4097, 8191, 8193, 16383, 16384, 16385, 20000, 33000):
    files[f"sizes/t{n}"] = text(n, f"t{n}")
for n in (4097, 20000):
    files[f"rand/r{n}"] = rnd.randbytes(n)
files["mixed/m30001"] = text(10000, "m") + rnd.randbytes(10000) + bytes(10001)
for name in ("a", "b", "c"):
    files[f"dup/{name}"] = shared
files["dup/head"] = b"prefix line\n" + shared
files["dup/tail"] = shared + b"suffix line\n"
for i in range(30):
    files[f"small/s{i:02d}"] = text(1 + (i * 61) % 2000, f"s{i}")
# Runs of zeros: mkfs shares the pcluster that holds a run, and the pcluster
# before it overshoots where the file's extent ends (a partial reference).
files["zeros/z1"] = text(5000, "z1") + rnd.randbytes(3000) + bytes(100000)
files["zeros/z2"] = text(12288, "z2") + bytes(65536) + rnd.randbytes(2000) + bytes(70000)
files["zeros/z3"] = bytes(40000) + text(9000, "z3") + bytes(30000)

if len(sys.argv) > 3:
    # Only what makes a deduplicated lzma pcluster longer than its file's use of
    # it: three copies of one text, and the same text behind a short prefix.
    rnd = random.Random(7)
    words = [b"kernel", b"initrd", b"module", b"driver", b"config", b"systemd", b"udev"]
    body = b"".join(rnd.choice(words) + b" %d\n" % rnd.randrange(10**5) for _ in range(30000))[:150000]
    files = {f"copy{i}": body for i in range(3)}
    files["prefixed"] = b"head bytes\n" + body

lines = []
for name, data in sorted(files.items()):
    path = os.path.join(root, name)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "wb") as f:
        f.write(data)
    lines.append(f"{hashlib.sha256(data).hexdigest()} {len(data)} /{name}")
with open(manifest, "w") as f:
    f.write("\n".join(lines) + "\n")
