#!/usr/bin/env python3
"""Write the tree behind composefs_small.erofs.

usage: composefs-tree.py TREE_DIR
Then: mkcomposefs --digest-store=OBJECT_DIR TREE_DIR composefs_small.erofs
(composefs 1.0.8). big.txt and sub/mid.bin go to the object store and come back
as overlay.redirect names; tiny.txt, the symlink and the empty file stay in the
image. `composefs-info ls composefs_small.erofs` prints the object paths:
  /big.txt  @ 8b/37c424083cb604042cad479789c538a8d352f2fd1fd5d2898d269b3b6a4335
  /sub/mid.bin  @ 4c/e2701b587280fb76424e5148911744c812bb6ac38190f98f2c9e75be2cfcfd
"""
import os, random, sys

random.seed(3)
root = sys.argv[1]
os.makedirs(os.path.join(root, "sub"), exist_ok=True)


def text(n, tag):
    out, k = [], 0
    while sum(map(len, out)) < n:
        out.append(f"lamfold-erofs composefs {tag} line {k}\n".encode())
        k += 1
    return b"".join(out)[:n]


open(os.path.join(root, "big.txt"), "wb").write(text(10000, "big"))
open(os.path.join(root, "sub/mid.bin"), "wb").write(bytes(random.getrandbits(8) for _ in range(5000)))
open(os.path.join(root, "empty"), "wb").close()
open(os.path.join(root, "tiny.txt"), "wb").write(b"tiny\n")
os.symlink("big.txt", os.path.join(root, "link"))
