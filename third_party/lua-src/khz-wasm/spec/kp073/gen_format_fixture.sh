#!/usr/bin/env bash
# KP-073 (#167), REQ-WEB-005, D10 KHZ 30: regenerates
# crates/pin_script/tests/spec_fixtures/kp073/format_a_expected.txt, the
# expected '%a'-family strings of spec_kp073_numbers.rs (brief req 3b), from
# glibc's snprintf (fmt_oracle.c built natively with gcc on x86_64-linux).
# Each line: <format>\t<bits of the double>\t<expected text>.
# usage: gen_format_fixture.sh   (writes the fixture; review the diff)
# env: KHZ_SPEC_SCRATCH (default ${CARGO_TARGET_DIR:-<repo>/target}/khz073_spec), CC (gcc)
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
REPO=$(cd "$HERE/../../../../.." && pwd)
SCRATCH=${KHZ_SPEC_SCRATCH:-${CARGO_TARGET_DIR:-$REPO/target}/khz073_spec}
OUT=$REPO/crates/pin_script/tests/spec_fixtures/kp073/format_a_expected.txt
mkdir -p "$SCRATCH"
"${CC:-gcc}" -std=gnu99 -Wall -Wextra -Wno-format-nonliteral -O2 -o "$SCRATCH/fmt_oracle" "$HERE/fmt_oracle.c"
FORMATS=('%a' '%A' '%.0a' '%.1a' '%.3a' '%.13a' '%20a' '%-20a|' '%+a' '% a' '%#a' '%020a')
# 0, -0, 1, 0.5, 1.5, 255.75, 5e-324, largest subnormal, smallest normal,
# largest finite, inf, -inf
VALUES=(0000000000000000 8000000000000000 3ff0000000000000 3fe0000000000000 3ff8000000000000
  406ff80000000000 0000000000000001 000fffffffffffff 0010000000000000 7fefffffffffffff
  7ff0000000000000 fff0000000000000)
{
  echo "# KP-073 (#167) REQ-WEB-005, D10 KHZ 30: expected string.format text, from glibc snprintf"
  echo "# (x86_64-linux, $(ldd --version | head -1 | sed 's/.*) //')) via fmt_oracle.c; regenerate with"
  echo "# third_party/lua-src/khz-wasm/spec/kp073/gen_format_fixture.sh. Columns (tab-separated):"
  echo "# format, the double's bits, expected text."
  for f in "${FORMATS[@]}"; do
    for v in "${VALUES[@]}"; do printf '%s\t%s\n' "$f" "$v"; done
  done | "$SCRATCH/fmt_oracle"
} > "$OUT"
echo "wrote $OUT ($(grep -vc '^#' "$OUT") cases)"
