"""Lay out a tree, the pseudo definitions that give it extended attributes, and
the manifest the image has to match: One line per attribute, or `-` for a path
with none. Attributes come from pseudo definitions, so trusted and security
names need no root."""

import base64
import hashlib
import os
import sys

tree, pseudo, manifest = sys.argv[1:]
definitions = []
expected = {}


def put(path, name, value):
    # Base64, because mksquashfs aborts on a long value given in hex.
    definitions.append(f"{path} x {name}=0s{base64.b64encode(value).decode()}")
    expected.setdefault(path, {})[name] = value


def file(path, content=b""):
    with open(os.path.join(tree, path), "wb") as f:
        f.write(content)
    expected.setdefault(path, {})


os.makedirs(os.path.join(tree, "dir"))
os.makedirs(os.path.join(tree, "sets"))
expected["dir"] = {}
expected["sets"] = {}

file("plain", b"no attributes\n")
file("one")
put("one", "user.a", b"hello")
file("binary")
put("binary", "user.bin", bytes(range(256)))
put("binary", "user.nul", b"\0\0\0")
put("binary", "security.capability", bytes.fromhex("0100000200040000000000000000000000000000"))
file("longname")
put("longname", "user." + "n" * 250, b"at the limit")
file("many")
for i in range(300):
    put("many", f"user.k{i:03}", f"value {i}".encode() * (i % 5 + 1))
# Over 8 KiB, so it spans metadata blocks (mksquashfs takes pseudo lines of
# 16 KiB at most), and repeated, so it's stored once.
big = b"".join(hashlib.sha256(bytes([i % 256, i // 256])).digest() for i in range(375))
for name in ("big", "big-again"):
    file(name)
    put(name, "user.big", big)
shared = b"the same value in every one of these " * 12
for i in range(5):
    file(f"shared{i}")
    put(f"shared{i}", "user.own", f"file {i}".encode())
    put(f"shared{i}", "trusted.shared", shared)
put("dir", "trusted.overlay.opaque", b"y")
put("dir", "user.dir", shared)
# More than the 512 ids of one id block.
for i in range(700):
    file(f"sets/{i:03}")
    put(f"sets/{i:03}", "user.n", str(i).encode())

with open(pseudo, "w") as out:
    for line in (
        "chr c 600 0 0 1 3",
        "blk b 600 0 0 7 1",
        "fifo i 600 0 0 f",
        "sock i 600 0 0 s",
        "link s 777 0 0 plain",
        "bare-link s 777 0 0 plain",
    ):
        out.write(line + "\n")
        expected[line.split()[0]] = {}
    for i, path in enumerate(("chr", "blk", "fifo", "sock", "link")):
        put(path, "security.kind", path.encode())
        put(path, "trusted.index", bytes([i]))
    out.write("\n".join(definitions) + "\n")

with open(manifest, "w") as out:
    for path in sorted(expected):
        if not expected[path]:
            out.write(f"{path}\t-\n")
        for name, value in sorted(expected[path].items()):
            out.write(f"{path}\t{name}\t{len(value)}\t{hashlib.sha256(value).hexdigest()}\n")
