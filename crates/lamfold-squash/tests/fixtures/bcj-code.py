# Code for each architecture xz has a branch filter for: Thousands of calls to a
# few targets with other instructions between them, so the relative offsets the
# filter rewrites are what keeps the raw bytes from repeating. llvm-mc encodes
# the instructions. ARM's calls are written as numeric offsets because it would
# leave a relocation for a label, and IA-64, which LLVM doesn't have, is encoded
# here from the bundle and branch formats.
import random
import subprocess
import sys

out = sys.argv[1]
CALLS = 1200
ARCH = {
    "x86": ("x86_64", "callq {t}", ["addl ${n},%eax", "movl %eax,%ecx", "xorl ${n},%edx"], "retq"),
    "arm": ("armv7", "bl {t}", ["add r0, r0, #{n}", "mov r1, r0", "eor r2, r2, #{n}"], "bx lr"),
    "armthumb": ("thumbv7", "bl {t}", ["adds r0, #{n}", "mov r1, r0", "movs r2, #{n}"], "bx lr"),
    "arm64": ("aarch64", "bl {t}", ["add w0, w0, #{n}", "mov w1, w0", "sub w2, w2, #{n}"], "ret"),
    "powerpc": ("powerpc", "bl {t}", ["addi 3, 3, {n}", "mr 4, 3", "xori 5, 5, {n}"], "blr"),
    "sparc": ("sparc", "call {t}\n nop", ["add %o0, {n}, %o0", "mov %o0, %o1", "xor %o2, {n}, %o2"], "retl\n nop"),
    "riscv": ("riscv64", "jal ra, {t}", ["addi a0, a0, {n}", "mv a1, a0", "xori a2, a2, {n}"], "ret"),
}

for name, (triple, call, fill, ret) in ARCH.items():
    r = random.Random(7)
    lines = [".text"]
    for i in range(16):
        lines += [".Lleaf%d:" % i, " " + fill[0].format(n=i + 1), " " + ret]
    pc = 16 * 8
    for _ in range(CALLS):
        target = r.randrange(16)
        if name == "arm":
            lines.append(" bl #%d" % (target * 8 - (pc + 8)))
        else:
            lines.append(" " + call.format(t=".Lleaf%d" % target))
        lines.append(" " + r.choice(fill).format(n=r.randrange(1, 9)))
        pc += 8
    obj = "%s/%s.o" % (out, name)
    mc = ["llvm-mc", "-triple=" + triple, "-filetype=obj", "-o", obj]
    if name == "riscv":
        mc.append("-mattr=-relax")
    subprocess.run(mc, input="\n".join(lines) + "\n", text=True, check=True)
    subprocess.run(["llvm-objcopy", "--dump-section", ".text=%s/%s.bin" % (out, name), obj], check=True)

r = random.Random(1)
bundles = bytearray()
for n in range(CALLS):
    pos = n * 16
    value = 0x16  # Template BBB: Three branch slots.
    for slot in range(3):
        rel = ((r.randrange(8) * 0x400 - pos) >> 4) & 0x1FFFFF
        br_call = (5 << 37) | ((rel & 0xFFFFF) << 13) | ((rel >> 20) << 36)
        value |= br_call << (5 + 41 * slot)
    bundles += value.to_bytes(16, "little")
with open(out + "/ia64.bin", "wb") as f:
    f.write(bundles)
