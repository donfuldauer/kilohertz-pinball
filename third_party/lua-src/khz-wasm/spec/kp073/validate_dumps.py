#!/usr/bin/env python3
"""KP-073 (#167), REQ-WEB-005, D9, KHZ 30/36: validates the NATIVE format and
parse dumps of spec_kp073_dumps.rs against independent oracles, line by line.

usage: python3 -I validate_dumps.py <dump dir> <fmt_oracle output>

<dump dir> holds format_inputs.txt, format.txt, parse_inputs.txt, parse.txt
(written by the test with KHZ_KP073_DUMP_DIR set). <fmt_oracle output> is
fmt_oracle (glibc snprintf) run over "<fmt>\\t<bits>" for the '%a', '%.3a',
'%.0a' and '%A' conversions of every input float.

Oracles:
  - tostring: Python '%.14g' plus Lua's rule (append '.0' when the text has
    only '-' and digits);
  - the 19 decimal conversions (%e %f %g with flags, width, precision):
    Python's '%' operator (correctly rounded, independent of the C library);
  - %a %.3a %.0a %A and %q (= '%a' for finite floats; 1e9999 / -1e9999 for
    the infinities): glibc snprintf through fmt_oracle (KHZ 30 contract: the
    glibc form on every target, '0x0.<hex>p-1022' for subnormals);
  - tonumber (the two round trips and the parse dump): an emulation of Lua
    5.4's lua_stringtonumber (l_str2int, then l_str2d: reject 'n'/'N', hex
    numerals through float.fromhex, decimals through float()).
Prints a summary per conversion and exits non-zero on any difference.
"""

import struct
import sys

FORMATS = ['%.14g', '%.17g', '%a', '%.3a', '%.0a', '%A', '%e', '%.3e', '%.0e', '%f', '%.3f',
           '%.0f', '%g', '%.3g', '%.0g', '%#g', '%10.4f', '%-24.10e', '%+.5g', '% .2e', '%.20g',
           '%.40e', '%.60f']
HEX_FORMATS = {'%a', '%.3a', '%.0a', '%A'}
SPACE = ' \t\n\v\f\r'
MAXINT = (1 << 63) - 1


def bits(x):
    return struct.unpack('>Q', struct.pack('>d', x))[0]


def of_bits(b):
    return struct.unpack('>d', struct.pack('>Q', b))[0]


def str2int(s):
    """Lua 5.4 l_str2int; None when not an integer numeral."""
    i, n = 0, len(s)
    while i < n and s[i] in SPACE:
        i += 1
    neg = False
    if i < n and s[i] in '-+':
        neg = s[i] == '-'
        i += 1
    a, empty = 0, True
    if s[i:i + 2] in ('0x', '0X'):
        i += 2
        while i < n and s[i] in '0123456789abcdefABCDEF':
            a = (a * 16 + int(s[i], 16)) & ((1 << 64) - 1)
            empty = False
            i += 1
    else:
        while i < n and s[i].isdigit():
            a = a * 10 + int(s[i])
            if a > MAXINT + (1 if neg else 0):
                return None
            empty = False
            i += 1
    while i < n and s[i] in SPACE:
        i += 1
    if empty or i != n:
        return None
    v = (-a) & ((1 << 64) - 1) if neg else a
    return v - (1 << 64) if v >= 1 << 63 else v


def str2d(s):
    """Lua 5.4 l_str2d with the oracles above; None when not a float numeral."""
    mode = None
    for c in s:
        if c in '.xXnN':
            mode = c.lower()
            break
    if mode == 'n':
        return None
    t = s.strip(SPACE)
    if mode == 'x':
        u = t.lstrip('+-')
        if not (u.startswith('0x') or u.startswith('0X')):
            return None
        try:
            return float.fromhex(t)
        except OverflowError:
            return float('-inf') if t.startswith('-') else float('inf')
        except ValueError:
            return None
    if not t or '_' in t or any(c not in '0123456789+-.eE' for c in t):
        return None
    try:
        return float(t)
    except ValueError:
        return None


def tonumber(s):
    """('int', n) | ('float', x) | None, like Lua's tonumber on a string."""
    i = str2int(s)
    if i is not None:
        return ('int', i)
    d = str2d(s)
    return None if d is None else ('float', d)


def parse_text(s):
    r = tonumber(s)
    if r is None:
        return 'nil'
    if r[0] == 'int':
        return 'i%d' % r[1]
    return 'nan' if r[1] != r[1] else '%016x' % bits(r[1])


def float_bits_text(s):
    """The round-trip field: a float's bits (an integer converted to float)."""
    r = tonumber(s)
    if r is None:
        return 'nil'
    return '%016x' % bits(float(r[1]))


def lua_tostring(x):
    s = '%.14g' % x
    if all(c in '-0123456789' for c in s):
        s += '.0'
    return s


def main():
    d, oracle = sys.argv[1], sys.argv[2]
    hexf = {}
    for line in open(oracle, encoding='ascii'):
        f, b, out = line.rstrip('\n').split('\t')
        hexf[(f, int(b, 16))] = out
    xs = [int(l, 16) for l in open(d + '/format_inputs.txt')]
    lines = open(d + '/format.txt', encoding='ascii').read().split('\n')[:-1]
    assert len(xs) == len(lines) == 10000, (len(xs), len(lines))
    bad = 0
    per = {}
    for b, got in zip(xs, lines):
        x = of_bits(b)
        parts = [lua_tostring(x)]
        for f in FORMATS:
            parts.append(hexf[(f, b)] if f in HEX_FORMATS else f % x)
        if x == float('inf'):
            parts.append('1e9999')
        elif x == float('-inf'):
            parts.append('-1e9999')
        else:
            parts.append(hexf[('%a', b)])
        parts.append(float_bits_text(lua_tostring(x)))
        parts.append(float_bits_text('%.17g' % x))
        want = ' '.join(parts)
        if want != got:
            bad += 1
            # Find the first differing conversion for the report.
            names = ['tostring'] + FORMATS + ['%q', 'rt_tostring', 'rt_%.17g']
            pos = next(i for i in range(min(len(want), len(got))) if want[i] != got[i]) \
                if want[:len(got)] != got[:len(want)] else min(len(want), len(got))
            acc, which = 0, names[-1]
            for nm, p in zip(names, parts):
                if pos < acc + len(p) + 1:
                    which = nm
                    break
                acc += len(p) + 1
            per[which] = per.get(which, 0) + 1
            if bad <= 5:
                print('FORMAT line of %016x differs at column %d (%s):\n  want %r\n  got  %r'
                      % (b, pos, which, want, got))
    print('format dump: %d lines, %d differ from the oracles %s' % (len(lines), bad, per or ''))
    ss = open(d + '/parse_inputs.txt', encoding='ascii').read().split('\n')[:-1]
    ps = open(d + '/parse.txt', encoding='ascii').read().split('\n')[:-1]
    assert len(ss) == len(ps) == 10000, (len(ss), len(ps))
    pbad = 0
    kinds = {'nil': 0, 'int': 0, 'float': 0}
    for s, got in zip(ss, ps):
        want = parse_text(s)
        kinds['nil' if want == 'nil' else 'int' if want.startswith('i') else 'float'] += 1
        if want != got:
            pbad += 1
            if pbad <= 5:
                print('PARSE %r: want %s got %s' % (s, want, got))
    print('parse dump: %d lines (%s), %d differ from the oracles' % (len(ps), kinds, pbad))
    ok = bad == 0 and pbad == 0
    print('oracle check: %s' % ('PASS' if ok else 'FAIL'))
    return 0 if ok else 1


if __name__ == '__main__':
    sys.exit(main())
