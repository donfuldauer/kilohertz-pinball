#!/usr/bin/env bash
# KP-073 (#167), REQ-WEB-005, D9: validates the NATIVE dumps of
# spec_kp073_dumps.rs against independent oracles before their digests are
# trusted as the golden (spec_fixtures/kp073/dump_digests.txt):
#   - format dump: Python '%'-formatting (decimal conversions, tostring) and
#     glibc snprintf via fmt_oracle.c ('%a' family and %q);
#   - parse dump: Python float() / float.fromhex with Lua 5.4's tonumber rules;
#   - libm dump: the Rust libm crate, asserted inside the test itself
#     (req_web_005_libm_dump_equals_libm_crate_and_native_golden panics with
#     "LIBM_MISMATCH" on any difference).
# The test is run with KHZ_KP073_DUMP_DIR so it writes its dumps; the golden
# comparison in the test may fail (for example when regenerating) without
# stopping the validation.
# usage: validate_dumps.sh
# env: KHZ_SPEC_SCRATCH (default ${CARGO_TARGET_DIR:-<repo>/target}/khz073_spec),
#      CARGO_TARGET_DIR, CC (gcc), PYTHON (python3)
# Last line: VALIDATE_DUMPS: PASS | FAIL
set -uo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
REPO=$(cd "$HERE/../../../../.." && pwd)
SCRATCH=${KHZ_SPEC_SCRATCH:-${CARGO_TARGET_DIR:-$REPO/target}/khz073_spec}
D=$SCRATCH/dumps_native
rm -rf "$D"; mkdir -p "$D"
"${CC:-gcc}" -std=gnu99 -Wall -Wextra -Wno-format-nonliteral -O2 -o "$SCRATCH/fmt_oracle" "$HERE/fmt_oracle.c" \
  || { echo "VALIDATE_DUMPS: FAIL (fmt_oracle build)"; exit 1; }
( cd "$REPO" && KHZ_KP073_DUMP_DIR=$D cargo test -q -p pin_script --test spec_kp073_dumps -- --nocapture --test-threads=1 ) \
  > "$SCRATCH/validate_dumps_test.log" 2>&1
grep -oE '(format|parse|libm[a-z0-9_]*) lines=[0-9]+ fnv1a64=[0-9a-f]+' "$SCRATCH/validate_dumps_test.log" | sort -u
if grep -q 'LIBM_MISMATCH' "$SCRATCH/validate_dumps_test.log" \
   || ! grep -q 'libm lines=1300000' "$SCRATCH/validate_dumps_test.log"; then
  grep -A3 'LIBM_MISMATCH' "$SCRATCH/validate_dumps_test.log"
  libm_ok=0; echo "libm dump: DIFFERS from the libm crate"
else
  for f in format.txt parse.txt libm.txt; do
    [ -s "$D/$f" ] || { echo "VALIDATE_DUMPS: FAIL ($f not written; see $SCRATCH/validate_dumps_test.log)"; exit 1; }
  done
  libm_ok=1; echo "libm dump: $(wc -l < "$D/libm.txt") results, all equal to the libm crate (in-test check)"
fi
for f in '%a' '%.3a' '%.0a' '%A'; do
  sed "s/^/$f\t/" "$D/format_inputs.txt"
done | "$SCRATCH/fmt_oracle" > "$D/hex_oracle.txt"
"${PYTHON:-python3}" -I "$HERE/validate_dumps.py" "$D" "$D/hex_oracle.txt"
rc=$?
if [ $rc -eq 0 ] && [ $libm_ok = 1 ]; then echo "VALIDATE_DUMPS: PASS"; exit 0; fi
echo "VALIDATE_DUMPS: FAIL"; exit 1
