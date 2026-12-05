#!/bin/sh
# shellcheck shell=sh
# Shared helpers of the scripts/web tests (#178 KP-084; REQ-WEB-010, REQ-WEB-011, REQ-WEB-012,
# REQ-WEB-026). Sourced by every tests/test_*.sh. Defines:
#   T_TESTS T_WEB T_REPO  the tests directory, scripts/web and the repository root (physical)
#   T_WORK                a fresh work directory for the calling test (under target/web-tests)
#   t_row TEST CHECK RESULT EVIDENCE   one row of run_all.sh's PASS/FAIL table
#   t_check TEST CHECK EVIDENCE CMD... PASS when CMD succeeds, else FAIL
#   t_prereq TEST CHECK REASON         a missing prerequisite (host or tool unreachable or
#                                      absent): SKIPPED, or FAIL when KHZ_WEB_REQUIRE_NETWORK=1
#   t_tools                            source the fetch_tools.sh environment (or report it missing)
#   t_finish                           print this test's rows when run alone; exit 1 on a FAIL
# Rows go to $KHZ_WEB_TEST_ROWS (run_all.sh sets it) or to a file in T_WORK.

T_TESTS=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
T_WEB=$(CDPATH='' cd -- "$T_TESTS/.." && pwd -P)
T_REPO=$(CDPATH='' cd -- "$T_WEB/../.." && pwd -P)
T_NAME=$(basename -- "$0" .sh)
T_WORK=${KHZ_WEB_TEST_WORK:-$T_REPO/target/web-tests}/$T_NAME
rm -rf "$T_WORK"
mkdir -p "$T_WORK"
if [ -n "${KHZ_WEB_TEST_ROWS:-}" ]; then
  T_ROWS=$KHZ_WEB_TEST_ROWS
  T_ALONE=0
else
  T_ROWS=$T_WORK/rows.txt
  : > "$T_ROWS"
  T_ALONE=1
fi
T_FAILS=0

# One table row; '|' and newlines in the evidence are flattened.
t_row() {
  t_ev=$(printf '%s' "$4" | tr '\n|' '  ' | cut -c1-220)
  printf '| %s | %s | %s | %s |\n' "$1" "$2" "$3" "$t_ev" >> "$T_ROWS"
  [ "$3" != FAIL ] || T_FAILS=$((T_FAILS + 1))
  printf '%-7s %s: %s\n' "$3" "$1" "$2" >&2
}

t_check() {
  t_c1=$1
  t_c2=$2
  t_c3=$3
  shift 3
  if "$@"; then t_row "$t_c1" "$t_c2" PASS "$t_c3"; else t_row "$t_c1" "$t_c2" FAIL "$t_c3"; fi
}

t_prereq() {
  if [ "${KHZ_WEB_REQUIRE_NETWORK:-0}" = 1 ]; then
    t_row "$1" "$2" FAIL "missing prerequisite (KHZ_WEB_REQUIRE_NETWORK=1): $3"
  else
    echo "SKIPPED $1: $3"
    t_row "$1" "$2" SKIPPED "$3"
  fi
}

# Sources <repo>/target/web-tools/tools.env (or $KHZ_WEB_TOOLS); returns 1 when absent.
t_tools() {
  t_td=${KHZ_WEB_TOOLS:-$T_REPO/target/web-tools}
  [ -f "$t_td/tools.env" ] || return 1
  # shellcheck source=/dev/null
  . "$t_td/tools.env"
  T_WASM_TOOLS=$KHZ_CARGO_TOOLS/bin/wasm-tools
  [ -x "$T_WASM_TOOLS" ]
}

t_finish() {
  if [ "$T_ALONE" = 1 ]; then
    echo "| test | check | result | evidence |"
    echo "|---|---|---|---|"
    cat "$T_ROWS"
  fi
  [ "$T_FAILS" -eq 0 ]
}

# t_sha256 FILE: the reference hash for the tests (the scripts' own lib.sh is under test).
t_sha256() {
  node -e 'const h=require("crypto").createHash("sha256");h.update(require("fs").readFileSync(process.argv[1]));console.log(h.digest("hex"))' "$1"
}

# t_checkout DEST: a clean checkout of the current tree at DEST: every tracked and untracked,
# not ignored file of the repository's working tree (so uncommitted work is included), copied
# with tar; no target/, no .git. Fails when the repository is not a git working tree.
t_checkout() {
  command -v git > /dev/null 2>&1 || return 1
  git -C "$T_REPO" rev-parse --is-inside-work-tree > /dev/null 2>&1 || return 1
  rm -rf "$1"
  mkdir -p "$1"
  (cd "$T_REPO" && git ls-files --cached --others --exclude-standard) | while IFS= read -r f; do
    [ -e "$T_REPO/$f" ] && printf '%s\n' "$f"
  done > "$T_WORK/checkout-files.txt"
  (cd "$T_REPO" && tar -cf - -T "$T_WORK/checkout-files.txt") | (cd "$1" && tar -xf -)
}

# t_tools_copy DEST: a copy of the fetched tools (hard links where possible) at DEST, with its
# tools.env rewritten by fetch_tools.sh itself (verified stamps and cargo tools are reused, so
# nothing is downloaded).
t_tools_copy() {
  t_src=${KHZ_WEB_TOOLS:-$T_REPO/target/web-tools}
  rm -rf "$1"
  mkdir -p "$1"
  for t_d in linux-x86_64 darwin-arm64 darwin-x86_64 cargo; do
    [ -d "$t_src/$t_d" ] || continue
    cp -al "$t_src/$t_d" "$1/" 2> /dev/null || cp -R "$t_src/$t_d" "$1/"
  done
  sh "$T_WEB/fetch_tools.sh" --tools "$1" > "$1.log" 2>&1
}
