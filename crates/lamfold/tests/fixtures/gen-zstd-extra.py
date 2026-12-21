#!/usr/bin/env python3
"""Regenerate zstd-corpus-extra.bin with the system `zstd` tool.

Usage: gen-zstd-extra.py OUTFILE

Same record format as gen-zstd-corpus.py (the plaintext is made again by `plain`
in tests/fixtures/zstd_corpus_reader.rs). These add what zstd-corpus.bin
lacks: every level from 1 to 19 for small inputs of each kind, with and without
the checksum, with and without the content size, and inputs of 2 and 5 MiB at
levels 3 and 19.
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
            out += plain(i % 3, 1000)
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
for kind in range(4):
    for n in (0, 1, 2, 3, 100, 3000):
        data = plain(kind, n)
        for level in range(1, 20):
            for check in ("--check", "--no-check"):
                for via_file in (True, False):
                    name = f"k{kind}-n{n}-L{level}{check}-{'file' if via_file else 'pipe'}"
                    records.append((name, kind, n, zstd(data, f"-{level}", check, via_file=via_file)))
for kind in (2, 3):
    for n in (2 * 1024 * 1024, 5_000_000):
        data = plain(kind, n)
        for level in (3, 19):
            for check in ("--check", "--no-check"):
                for via_file in (True, False):
                    name = f"k{kind}-n{n}-L{level}{check}-{'file' if via_file else 'pipe'}"
                    records.append((name, kind, n, zstd(data, f"-{level}", check, via_file=via_file)))

with open(sys.argv[1], "wb") as f:
    for name, kind, n, frame in records:
        nb = name.encode()
        f.write(bytes([len(nb)]) + nb + bytes([kind]) + struct.pack("<II", n, len(frame)) + frame)
print(len(records), "frames")
