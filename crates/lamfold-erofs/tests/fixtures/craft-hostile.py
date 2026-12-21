import struct, subprocess, sys, os
OUT = os.environ.get('CRAFT_OUT', './')  # where the images are written
BS = 4096

def sb(root_nid=0, meta_blkaddr=1, blocks=8, incompat=0, blkszbits=12, extra=None):
    s = bytearray(128)
    struct.pack_into('<I', s, 0, 0xE0F5E1E2)
    s[12] = blkszbits
    struct.pack_into('<H', s, 14, root_nid)
    struct.pack_into('<I', s, 36, blocks)
    struct.pack_into('<I', s, 40, meta_blkaddr)
    struct.pack_into('<I', s, 80, incompat)
    return bytes(1024) + bytes(s)

def compact(fmt_layout, mode, size, u, xattr=0):
    b = bytearray(32)
    struct.pack_into('<H', b, 0, (fmt_layout << 1))
    struct.pack_into('<H', b, 2, xattr)
    struct.pack_into('<H', b, 4, mode)
    struct.pack_into('<H', b, 6, 1)
    struct.pack_into('<I', b, 8, size)
    struct.pack_into('<I', b, 16, u)
    return bytes(b)

def extended(fmt_layout, mode, size, u, xattr=0):
    b = bytearray(64)
    struct.pack_into('<H', b, 0, (fmt_layout << 1) | 1)
    struct.pack_into('<H', b, 2, xattr)
    struct.pack_into('<H', b, 4, mode)
    struct.pack_into('<Q', b, 8, size)
    struct.pack_into('<I', b, 16, u)
    struct.pack_into('<I', b, 44, 1)
    return bytes(b)

def dirblock(names, bs=BS):
    n = len(names)
    ents = bytearray(); nm = bytearray()
    off = n * 12
    for (name, nid, ft) in names:
        ents += struct.pack('<QHBB', nid, off + len(nm), ft, 0)
        nm += name
    d = bytes(ents) + bytes(nm)
    return d

def pad(b, n):
    return b + bytes(n - len(b))

def write(name, blocks_list):
    data = b''.join(blocks_list)
    open(OUT + name, 'wb').write(data)
    return len(data)

def zstd(data):
    return subprocess.run(['zstd', '-q', '-c', '--no-check', '-'], input=data, capture_output=True).stdout

what = sys.argv[1]
if what == 'chunkdir':
    # root dir: chunk-based directory aliasing one dirent block N times.
    N = int(sys.argv[2])
    names = [(b'a', 1, 1)] * 315
    dblk = pad(dirblock(names), BS)
    table_off = 32
    root = compact(4, 0x41ed, N * BS, 0)  # chunk format 0
    meta = pad(root + struct.pack('<%dI' % N, *([2 + 0] * N)), ((32 + 4 * N + BS - 1) // BS) * BS)
    # dir block placed right after meta
    meta_blocks = len(meta) // BS
    dblkaddr = 1 + meta_blocks
    root = compact(4, 0x41ed, N * BS, 0)
    meta = pad(root + struct.pack('<%dI' % N, *([dblkaddr] * N)), meta_blocks * BS)
    n = write('chunkdir-%d.erofs' % N, [pad(sb(blocks=dblkaddr + 1), BS), meta, dblk])
    print('wrote', n)
elif what == 'chunkend':
    # extended chunk-based regular file with size just under 2^64
    size = 0xFFFFFFFFFFFFFFFF
    root_size = 13
    dirb = pad(dirblock([(b'f', 4, 1)]), BS)
    meta = bytearray(BS)
    meta[0:32] = compact(0, 0x41ed, len(dirblock([(b'f', 4, 1)])), 2)
    meta[128:192] = extended(4, 0x81a4, size, 0)
    meta[192:196] = struct.pack('<I', 0xFFFFFFFF)  # a single chunk entry (hole)
    n = write('chunkend.erofs', [pad(sb(blocks=3), BS), bytes(meta), dirb])
    print('wrote', n)
elif what == 'zstdshort':
    frameA = zstd(b'A' * 1000)
    frameB = zstd(b'B' * 2096)
    dirb = pad(dirblock([(b'f', 4, 1)]), BS)
    meta = bytearray(BS)
    meta[0:32] = compact(0, 0x41ed, len(dirblock([(b'f', 4, 1)])), 2)
    meta[128:160] = compact(1, 0x81a4, 8192, 0)
    mh = 160
    meta[mh + 4:mh + 6] = struct.pack('<H', 0)       # h_advise
    meta[mh + 6] = 3                                  # head1 = zstd
    meta[mh + 7] = 0
    idx = mh + 16
    meta[idx:idx + 8] = struct.pack('<HHI', 1, 0, 3)
    meta[idx + 8:idx + 16] = struct.pack('<HHI', 1, 2000, 4)
    n = write('zstdshort.erofs', [pad(sb(blocks=5), BS), bytes(meta), dirb, pad(frameA, BS), pad(frameB, BS)])
    print('wrote', n, len(frameA), len(frameB))
elif what == 'bigcap':
    # compressed (FULL) inode claiming ~500 MiB, one real PLAIN pcluster, rest NONHEAD; index ~1 MiB
    size = int(sys.argv[2])
    nlc = (size + BS - 1) // BS
    dirb = pad(dirblock([(b'f', 4, 1)]), BS)
    idx_bytes = bytearray()
    idx_bytes += struct.pack('<HHI', 0, 0, 0)       # entry0: PLAIN at blkaddr set below
    for i in range(1, nlc):
        idx_bytes += struct.pack('<HHI', 2, 0, 1)    # NONHEAD
    meta = bytearray(BS)
    meta[0:32] = compact(0, 0x41ed, len(dirblock([(b'f', 4, 1)])), 2)
    meta[128:160] = compact(1, 0x81a4, size, 0)
    mh = 160
    meta[mh + 7] = 0
    full = bytes(meta[:mh + 16]) + bytes(idx_bytes)
    meta_blocks = (len(full) + BS - 1) // BS
    full = pad(full, meta_blocks * BS)
    dirblkaddr = 1 + meta_blocks
    dataaddr = dirblkaddr + 1
    full = bytearray(full)
    struct.pack_into('<HHI', full, mh + 16, 0, 0, dataaddr)
    struct.pack_into('<I', full, 16, dirblkaddr)
    n = write('bigcap-%d.erofs' % size, [pad(sb(blocks=dataaddr + 1), BS), bytes(full), dirb, pad(b'plain data', BS)])
    print('wrote', n, 'nlc', nlc)

elif what == 'zstdshort3':
    A = zstd(b'A' * 1000); B = zstd(b'B' * 4096); C = zstd(b'C' * 4096)
    dirb = pad(dirblock([(b'f', 4, 1)]), BS)
    meta = bytearray(BS)
    meta[0:32] = compact(0, 0x41ed, len(dirblock([(b'f', 4, 1)])), 2)
    meta[128:160] = compact(1, 0x81a4, 12288, 0)
    mh = 160
    meta[mh + 6] = 3
    idx = mh + 16
    for i in range(3):
        meta[idx + 8 * i: idx + 8 * i + 8] = struct.pack('<HHI', 1, 0, 3 + i)
    n = write('zstdshort3.erofs', [pad(sb(blocks=6), BS), bytes(meta), dirb, pad(A, BS), pad(B, BS), pad(C, BS)])
    print('wrote', n)

elif what == 'names':
    names = [(b'.', 0, 2), (b'..', 0, 2), (b'a/b', 4, 1), (b'x\x00y', 4, 1), (b'\xff\xfe', 4, 1), (b'x', 4, 1), (b'', 4, 1), (b'dup', 4, 1), (b'dup', 4, 1)]
    db = dirblock(names)
    meta = bytearray(BS)
    meta[0:32] = compact(0, 0x41ed, len(db), 2)
    meta[128:160] = compact(0, 0x81a4, 0, 0)
    n = write('names.erofs', [pad(sb(blocks=3), BS), bytes(meta), pad(db, BS)])
    print('wrote', n)
elif what == 'dirblkbits':
    # plain image with sb dirblkbits=1: dir block 8192 per spec, reader splits at 4096
    names = [(b'f%03d' % i, 4, 1) for i in range(700)]
    db = dirblock(names)
    # split a >4096 dir into two logical 8192-byte blocks is not what we test; just show the field is ignored
    s = bytearray(sb(blocks=4)); s[1024 + 90] = 1
    meta = bytearray(BS)
    small = dirblock([(b'f', 4, 1)])
    meta[0:32] = compact(0, 0x41ed, len(small), 2)
    meta[128:160] = compact(0, 0x81a4, 0, 0)
    write('dirblkbits1.erofs', [pad(bytes(s), BS), bytes(meta), pad(small, BS)])

def names_image(out, names, dirblkbits=0, lz4_distance=None):
    """A root directory of the given (name, file type) entries, each naming a
    empty regular file (nid 4); `dirblkbits` is superblock byte 90."""
    entries = [(b'.', 0, 2), (b'..', 0, 2)] + [(n, 4, t) for (n, t) in names]
    db = dirblock(entries)
    s = bytearray(sb(blocks=3))
    s[1024 + 90] = dirblkbits
    if lz4_distance is not None:
        # An image without COMPR_CFGS: Superblock bytes 84..86 are lz4_max_distance,
        # not a bitmap of algorithms, and what follows the superblock isn't a config.
        struct.pack_into('<H', s, 1024 + 84, lz4_distance)
        cfg = struct.pack('<HHH', 4, 0, 0) + struct.pack('<HIH', 6, 0xFFFFFFFF, 0)
        s = bytes(s) + cfg
    meta = bytearray(BS)
    meta[0:32] = compact(0, 0x41ed, len(db), 2)
    meta[128:160] = compact(0, 0x81a4, 0, 0)
    write(out, [pad(bytes(s), BS), bytes(meta), pad(db, BS)])

if what == 'names-fixtures':
    # a NUL inside a name that isn't the block's last entry; a slash; names that
    # aren't UTF-8; the zero padding after the last name; dirblkbits set.
    names_image('names_nul.erofs', [(b'x\x00y', 1), (b'z', 1)])
    names_image('names_slash.erofs', [(b'a/b', 1), (b'z', 1)])
    names_image('names_bytes.erofs', [(b'ok', 1), (b'\xff\xfe', 1), (b'last', 1)])
    names_image('dirblkbits_set.erofs', [(b'a', 1), (b'b', 1)], dirblkbits=1)
    names_image('lz4_distance.erofs', [(b'a', 1)], lz4_distance=0xFFFF)
