#!/usr/bin/env python3
"""Print a source tree in the format `examples/walk.rs` prints an image in.

usage: tree-manifest.py TREE_DIR
One sorted line per node: D (directory), F (regular file with size, mode and
SHA-256), L (symlink and its target) or O (anything else).
"""
import hashlib, os, stat, sys

root = sys.argv[1].rstrip("/")
out = []


def walk(d, rel):
    for name in os.listdir(d):
        p, r = os.path.join(d, name), rel + "/" + name
        st = os.lstat(p)
        m = st.st_mode
        if stat.S_ISDIR(m):
            out.append(f"D {r} mode={stat.S_IMODE(m):o}")
            walk(p, r)
        elif stat.S_ISREG(m):
            h = hashlib.sha256(open(p, "rb").read()).hexdigest()
            out.append(f"F {r} size={st.st_size} mode={stat.S_IMODE(m):o} sha256={h}")
        elif stat.S_ISLNK(m):
            out.append(f"L {r} -> {os.readlink(p)}")
        else:
            out.append(f"O {r} mode={stat.S_IMODE(m):o} size={st.st_size}")


walk(root, "")
print("\n".join(sorted(out)))
