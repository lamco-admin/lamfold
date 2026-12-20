#!/usr/bin/env python3
"""Regenerate fsverity-oracle.txt from the real `fsverity digest` tool.

Usage: gen-fsverity-oracle.py WORKDIR > fsverity-oracle.txt

The data patterns here must match `pattern()` in tests/fsverity_oracle.rs.
Each line is `ALGORITHM BLOCK_SIZE KIND SALT_HEX DIGEST_HEX`.
"""
import subprocess, sys, os

work = sys.argv[1]
os.makedirs(work, exist_ok=True)
fsverity = os.environ.get("FSVERITY", "fsverity")

def pattern(kind, bs):
    if kind == "empty":
        return b""
    if kind == "one":
        return b"\x5a"
    if kind == "block":
        return bytes((i * 7 + 3) & 0xFF for i in range(bs))
    if kind == "blockplus1":
        return bytes((i * 7 + 3) & 0xFF for i in range(bs + 1))
    if kind == "three":
        return bytes((i * 7 + 3) & 0xFF for i in range(3 * bs + 17))
    if kind == "large":
        x, out = 12345, bytearray()
        for _ in range(300001):
            x = (x * 1103515245 + 12345) & 0xFFFFFFFF
            out.append((x >> 16) & 0xFF)
        return bytes(out)
    if kind == "sparse":
        out = bytearray(262145)
        for pos in (0, 1023, 1024, 4095, 4096, 65535, 65536, 262144):
            out[pos] = 0xA5
        return bytes(out)
    raise SystemExit("unknown kind " + kind)

kinds = ["empty", "one", "block", "blockplus1", "three", "large", "sparse"]
salts = {"none": b"", "s13": bytes(range(1, 14)), "s32": bytes(range(100, 132))}
for alg in ("sha256", "sha512"):
    for bs in (1024, 2048, 4096, 8192, 16384, 32768, 65536):
        for kind in kinds:
            path = os.path.join(work, "f.bin")
            open(path, "wb").write(pattern(kind, bs))
            for sname, salt in salts.items():
                cmd = [fsverity, "digest", path, f"--hash-alg={alg}", f"--block-size={bs}", "--compact"]
                if salt:
                    cmd.append("--salt=" + salt.hex())
                out = subprocess.check_output(cmd, text=True).strip()
                print(alg, bs, kind, salt.hex() or "-", out)
