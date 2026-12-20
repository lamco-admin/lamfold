#!/usr/bin/env python3
"""Regenerate the dm-verity fixtures with the real `veritysetup format`.

Usage: gen-dmverity-oracle.py VERITYSETUP WORKDIR OUTDIR

veritysetup (cryptsetup 2.7.5) builds each hash tree in a file with no
privileges. The data image is never stored: tests/dmverity_oracle.rs makes it
again from `data_image()`, which must stay in step with the function here. Per
fixture this writes OUTDIR/NAME.hash.zst (the hash image veritysetup produced,
compressed with `zstd -19`) and one line in OUTDIR/index.txt:

  NAME ALG VERSION SUPERBLOCK_OFFSET|- HASH_START DATA_BS HASH_BS BLOCKS SALT_HEX|- ROOT_HEX
"""
import os, re, subprocess, sys

verity, work, out = sys.argv[1:4]
os.makedirs(work, exist_ok=True)
os.makedirs(out, exist_ok=True)

def data_image(blocks, bs):
    img = bytearray()
    for i in range(blocks):
        if i % 5 == 3:
            img += bytes(bs)
            continue
        x = (i * 2654435761 + 1) & 0xFFFFFFFF
        blk = bytearray()
        for _ in range(bs):
            x = (x * 1103515245 + 12345) & 0xFFFFFFFF
            blk.append((x >> 16) & 0xFF)
        img += blk
    return bytes(img)

DLEN = {"sha256": 32, "sha512": 64}
GEOMETRY = [(512, 512), (1024, 1024), (4096, 4096), (4096, 512), (4096, 1024),
            (512, 4096), (65536, 512), (512, 65536), (65536, 65536)]
SALTS = ["-", "00112233445566778899aabbccddeeff", "ab" * 32, "5a" * 256]
MAX_DATA = 1_200_000
index = []
n = 0
for alg in ("sha256", "sha512"):
    for dbs, hbs in GEOMETRY:
        f = hbs // DLEN[alg]
        counts = sorted({1, 2, 3, f, f + 1, 2 * f, f * f, f * f + 1, f ** 3, f ** 3 + 1})
        counts = [c for c in counts if c * dbs <= MAX_DATA and c >= 1]
        for blocks in counts:
            salt = SALTS[n % len(SALTS)]
            version = 0 if n % 7 == 3 else 1
            superblock = n % 3 != 1
            sb_offset = [0, 0, 1024, 512][n % 4] if superblock else None
            hash_offset = 0
            if not superblock:
                hash_offset = [0, hbs, 2 * hbs][n % 3]
            name = f"{alg}-d{dbs}-h{hbs}-n{blocks}-v{version}-{'sb' if superblock else 'nosb'}-{n:03d}"
            data = os.path.join(work, "data.img")
            hashp = os.path.join(work, "hash.img")
            open(data, "wb").write(data_image(blocks, dbs))
            if os.path.exists(hashp):
                os.remove(hashp)
            def run(sb_off):
                cmd = [verity, "format", data, hashp, f"--hash={alg}", f"--data-block-size={dbs}",
                       f"--hash-block-size={hbs}", f"--data-blocks={blocks}", f"--salt={salt}",
                       f"--format={version}"]
                if superblock:
                    cmd.append(f"--hash-offset={sb_off}")
                else:
                    cmd += ["--no-superblock", f"--hash-offset={hash_offset}"]
                if os.path.exists(hashp):
                    os.remove(hashp)
                return subprocess.check_output(cmd, text=True, stderr=subprocess.STDOUT)
            try:
                text = run(sb_offset)
            except subprocess.CalledProcessError:
                # veritysetup can't write a superblock at an offset into a hash
                # file that has no hash blocks (one data block); use offset 0.
                if not (superblock and sb_offset):
                    raise
                sb_offset = 0
                text = run(sb_offset)
            root = re.search(r"Root hash:\s+([0-9a-f]+)", text).group(1)
            if superblock:
                start = -(-(sb_offset + 512) // hbs)
            else:
                start = hash_offset // hbs
            subprocess.check_call(["zstd", "-q", "-19", "-f", hashp, "-o", os.path.join(out, name + ".hash.zst")])
            index.append(f"{name} {alg} {version} {sb_offset if superblock else '-'} {start} {dbs} {hbs} {blocks} {salt} {root}")
            n += 1
open(os.path.join(out, "index.txt"), "w").write("\n".join(index) + "\n")
print(n, "fixtures", file=sys.stderr)
