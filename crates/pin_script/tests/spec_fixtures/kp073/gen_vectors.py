#!/usr/bin/env python3
"""KP-073 (#167), REQ-WEB-005, D10 KHZ 30: find the hexadecimal numerals of the
lkhznum.c self-test where glibc's strtod differs from Python's float.fromhex.

Replays the self-test's random sequence exactly (xorshift64, seed
0x853c49e6748fea9b, the draw order of
third_party/lua-src/khz-wasm/spec/kp073/lkhznum_selftest.c, which keeps the
draw order of the spike's numtest.c), parses every numeral with Python
(float.fromhex, the oracle) and with glibc's strtod (through ctypes), and
prints one line per mismatch:

    <numeral> <python bits, 16 hex digits> <glibc bits, 16 hex digits>

Run with `python3 -I gen_vectors.py [N]` (N defaults to 2 000 000). Its output,
with a header, is glibc_wrong_subnormal_vectors.txt. Only the first two columns
are the expected values; the third documents glibc's (wrong) answer on the
machine that generated the file (glibc 2.39, x86_64).
"""

import ctypes
import struct
import sys

MASK = (1 << 64) - 1


def main() -> int:
    n = int(sys.argv[1]) if len(sys.argv) > 1 else 2_000_000
    libc = ctypes.CDLL("libc.so.6")
    libc.strtod.restype = ctypes.c_double
    libc.strtod.argtypes = [ctypes.c_char_p, ctypes.POINTER(ctypes.c_char_p)]
    st = 0x853C49E6748FEA9B

    def rnd() -> int:
        nonlocal st
        st ^= (st << 13) & MASK
        st ^= st >> 7
        st ^= (st << 17) & MASK
        return st

    hexd = "0123456789abcdef"
    found = 0
    for i in range(n):
        nd = 1 + rnd() % 40
        dotpos = rnd() % (nd + 2)
        s = []
        if rnd() % 4 == 0:
            s.append("-")
        s.append("0")
        s.append("x" if rnd() & 1 else "X")
        if rnd() % 8 == 0:
            s.append("0" * (rnd() % 30))
        for d in range(nd):
            if d == dotpos:
                s.append(".")
            if rnd() % 5 == 0:
                v = 0 if rnd() % 2 else 15
            else:
                v = rnd() % 16
            s.append(hexd[v])
        if rnd() % 6:
            s.append("p%d" % (rnd() % 2300 - 1150))
        num = "".join(s)
        try:
            py = float.fromhex(num)
        except OverflowError:
            py = float("-inf") if num.startswith("-") else float("inf")
        c = libc.strtod(num.encode(), None)
        pb = struct.unpack(">Q", struct.pack(">d", py))[0]
        cb = struct.unpack(">Q", struct.pack(">d", c))[0]
        if pb != cb:
            print("%s %016x %016x" % (num, pb, cb))
            found += 1
        # The format half of the self-test draws (kept in step).
        bits = rnd()
        if i % 3:
            bits &= 0x800FFFFFFFFFFFFF
            if bits & 0x000FFFFFFFFFFFFF == 0:
                bits |= 1
        if (bits >> 52) & 0x7FF == 0x7FF and bits & 0x000FFFFFFFFFFFFF:
            continue  # NaN: the self-test skips the format half
        for _ in range(5):
            rnd()  # the '-', '+', ' ', '#' and '0' flag draws
        if rnd() % 2:
            rnd()
        if rnd() % 2:
            rnd()
        rnd()  # 'a' or 'A'
    print("# cases=%d mismatches=%d" % (n, found), file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
