#!/usr/bin/env python3
"""Regenerate zstd-corpus.bin with the system `zstd` tool.

Usage: gen-zstd-corpus.py OUTFILE

Each record: name_len u8, name, kind u8, plain_len u32 LE, frame_len u32 LE,
frame. The plaintext is never stored: tests/zstd_differential.rs makes it again
from (kind, plain_len) with `plain()`, which must stay in step with the
function here. Kinds: 0 text, 1 pseudo-random, 2 zeros, 3 mixed.
"""
import os, struct, subprocess, sys, tempfile

WORDS = [b"lamfold", b"boot", b"kernel", b"initrd", b"squashfs", b"erofs", b"verity", b"zstd"]

def lcg(x):
    return (x * 1103515245 + 12345) & 0xFFFFFFFF

def plain(kind, n):
    out = bytearray()
    x = 4242
    if kind == 0:
        while len(out) < n:
            x = lcg(x)
            out += WORDS[(x >> 16) % len(WORDS)] + b" "
        return bytes(out[:n])
    if kind == 1:
        for _ in range(n):
            x = lcg(x)
            out.append((x >> 16) & 0xFF)
        return bytes(out)
    if kind == 2:
        return bytes(n)
    if kind == 3:
        i = 0
        while len(out) < n:
            part = plain(i % 3, 1000)
            out += part
            i += 1
        return bytes(out[:n])
    raise SystemExit("kind")

def zstd(data, *args, via_file=False):
    if via_file:
        with tempfile.TemporaryDirectory() as scratch:
            path = os.path.join(scratch, "input.bin")
            with open(path, "wb") as f:
                f.write(data)
            return subprocess.check_output(["zstd", "-q", "-c", *args, path])
    return subprocess.run(["zstd", "-q", "-c", *args], input=data, stdout=subprocess.PIPE, check=True).stdout

records = []
def add(name, kind, n, frame):
    records.append((name, kind, n, frame))

sizes = [0, 1, 100, 4096, 131072, 131073, 400000]
for kind in range(4):
    for n in sizes:
        if kind in (1, 3) and n > 131073:
            continue  # keeps the corpus small: these don't compress
        data = plain(kind, n)
        small = n <= 4096
        if kind == 1 and not small:
            # incompressible: one frame each is enough
            add(f"k{kind}-n{n}-3-check-file", kind, n, zstd(data, "-3", "--check", via_file=True))
            continue
        for level in ("-1", "-3", "-9", "-19") if small else (("-3",) if kind == 3 else ("-3", "-19")):
            for check in ("--check", "--no-check"):
                # a file input records the content size, a pipe doesn't
                add(f"k{kind}-n{n}{level}{check}-file", kind, n, zstd(data, level, check, via_file=True))
                if level == "-3":
                    add(f"k{kind}-n{n}{level}{check}-pipe", kind, n, zstd(data, level, check, via_file=False))
        if kind == 3 and not small:
            continue
        add(f"k{kind}-n{n}-fast5", kind, n, zstd(data, "--fast=5", "--check", via_file=True))
        add(f"k{kind}-n{n}-ultra22", kind, n, zstd(data, "--ultra", "-22", "--check", via_file=True))
        add(f"k{kind}-n{n}-long27", kind, n, zstd(data, "--long=27", "--check", via_file=True))
        add(f"k{kind}-n{n}-blocks16k", kind, n, zstd(data, "-3", "-B16384", via_file=True))

with open(sys.argv[1], "wb") as f:
    for name, kind, n, frame in records:
        nb = name.encode()
        f.write(struct.pack("<B", len(nb)) + nb + struct.pack("<BII", kind, n, len(frame)) + frame)
print(len(records), "frames", file=sys.stderr)
