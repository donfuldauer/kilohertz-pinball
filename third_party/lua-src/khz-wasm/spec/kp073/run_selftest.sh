#!/usr/bin/env bash
# KP-073 (#167), REQ-WEB-005, SPEC D10 KHZ 30: builds lkhznum_selftest.c against
# the vendored lua-5.4.9/lkhznum.c with gcc (-std=gnu99 -Wall -Wextra), once
# plain (-O2) and once with -fsanitize=address,undefined, and runs each over
# N random cases (default 2 000 000). Then checks every reported parse
# mismatch independently with Python (python3 -I, float.fromhex): each one
# must be subnormal, khz must equal Python and glibc must differ. The set of
# mismatches must equal glibc_wrong_subnormal_vectors.txt (4 numerals).
#
# usage: run_selftest.sh [N]
# env: KHZ_SPEC_SCRATCH (default ${CARGO_TARGET_DIR:-<repo>/target}/khz073_spec),
#      CC (default gcc), PYTHON (default python3).
# Last line: KP073_SELFTEST: PASS | KP073_SELFTEST: FAIL <reasons>
set -uo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
REPO=$(cd "$HERE/../../../../.." && pwd)
LUA=$REPO/third_party/lua-src/lua-5.4.9
VEC=$REPO/crates/pin_script/tests/spec_fixtures/kp073/glibc_wrong_subnormal_vectors.txt
SCRATCH=${KHZ_SPEC_SCRATCH:-${CARGO_TARGET_DIR:-$REPO/target}/khz073_spec}/selftest
CC=${CC:-gcc}
PYTHON=${PYTHON:-python3}
N=${1:-2000000}
mkdir -p "$SCRATCH"
bad=""

[ -f "$LUA/lkhznum.c" ] || { echo "KP073_SELFTEST: FAIL lkhznum.c not found in $LUA"; exit 1; }
WARN=(-std=gnu99 -Wall -Wextra)

# link <out> <extra flags...>: the smallest link that resolves: lkhznum.c
# alone, then with lctype.c, then with every Lua core file (no libraries, no
# lmathlib.c, which needs the Rust libm ABI).
link() {
  local out=$1; shift
  local sets=("lkhznum.c" "lkhznum.c lctype.c"
    "lkhznum.c lapi.c lcode.c lctype.c ldebug.c ldo.c ldump.c lfunc.c lgc.c llex.c lmem.c lobject.c lopcodes.c lparser.c lstate.c lstring.c ltable.c ltm.c lundump.c lvm.c lzio.c lauxlib.c")
  local set srcs f
  for set in "${sets[@]}"; do
    srcs=()
    for f in $set; do srcs+=("$LUA/$f"); done
    if "$CC" "${WARN[@]}" "$@" -I "$LUA" -o "$out" "$HERE/lkhznum_selftest.c" "${srcs[@]}" -lm \
        >"$out.build.log" 2>&1; then
      echo "   linked with: $set"
      if grep -q 'warning:' "$out.build.log"; then
        echo "   compiler warnings:"; grep 'warning:' "$out.build.log" | sed 's/^/     /'
      fi
      return 0
    fi
  done
  cat "$out.build.log"
  return 1
}

check_run() { # check_run <label> <log>
  local label=$1 log=$2 rc=$3
  echo "   $(tail -1 "$log")"
  [ "$rc" -eq 0 ] || bad="$bad $label(exit $rc)"
  grep -q '^SELFTEST .* ok$' "$log" || bad="$bad $label(not ok)"
  if grep -q 'runtime error\|AddressSanitizer\|LeakSanitizer' "$log"; then
    bad="$bad $label(sanitizer report)"; grep -m5 'runtime error\|Sanitizer' "$log" | sed 's/^/     /'
  fi
  grep '^PARSE_MISMATCH\|^FORMAT_MISMATCH\|^ENDPTR_MISMATCH\|^EDGE\|^VECTOR\|^NOTE\|NOT a known' "$log" \
    | head -20 | sed 's/^/     /'
}

echo "== gcc build (-O2) and run, N=$N"
if link "$SCRATCH/selftest" -O2; then
  "$SCRATCH/selftest" "$N" "$VEC" >"$SCRATCH/selftest.log" 2>&1; rc=$?
  check_run plain "$SCRATCH/selftest.log" $rc
else bad="$bad build(plain)"; fi

echo "== gcc build (-O1 -fsanitize=address,undefined) and run, N=$N"
if link "$SCRATCH/selftest_san" -O1 -g -fsanitize=address,undefined -fno-sanitize-recover=undefined \
    -fno-omit-frame-pointer; then
  ASAN_OPTIONS=detect_leaks=1 UBSAN_OPTIONS=print_stacktrace=1 \
    "$SCRATCH/selftest_san" "$N" "$VEC" >"$SCRATCH/selftest_san.log" 2>&1; rc=$?
  check_run sanitized "$SCRATCH/selftest_san.log" $rc
else bad="$bad build(sanitized)"; fi

echo "== Python check of the parse mismatches (float.fromhex is the oracle)"
if [ -f "$SCRATCH/selftest.log" ]; then
  grep '^PARSE_MISMATCH' "$SCRATCH/selftest.log" > "$SCRATCH/mismatches.txt"
  "$PYTHON" -I - "$SCRATCH/mismatches.txt" "$VEC" "$N" <<'PY' || bad="$bad python-check"
import struct, sys
mis, vec, n = sys.argv[1], sys.argv[2], int(sys.argv[3])
def bits(x): return struct.unpack(">Q", struct.pack(">d", x))[0]
want = {}
for line in open(vec):
    if line.startswith("#") or not line.strip(): continue
    s, b = line.split()[:2]; want[s] = int(b, 16)
seen, ok = set(), True
for line in open(mis):
    _, s, g, k = line.split()
    g, k = int(g.split("=")[1], 16), int(k.split("=")[1], 16)
    try: p = bits(float.fromhex(s))
    except OverflowError: p = bits(float("-inf") if s.startswith("-") else float("inf"))
    sub = (k >> 52) & 0x7ff == 0 and k & 0xfffffffffffff != 0
    good = p == k and g != k and sub and want.get(s) == k
    print("   %s python=%016x khz=%016x glibc=%016x subnormal=%s %s" % (s, p, k, g, sub, "ok" if good else "WRONG"))
    ok &= good; seen.add(s)
if n >= 2000000:
    if len(seen) != 4: print("   expected exactly 4 mismatches, got %d" % len(seen)); ok = False
    if seen != set(want): print("   mismatches differ from the vectors file"); ok = False
sys.exit(0 if ok else 1)
PY
fi

if [ -n "$bad" ]; then echo "KP073_SELFTEST: FAIL$bad"; exit 1; fi
echo "KP073_SELFTEST: PASS"
