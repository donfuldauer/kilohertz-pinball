#!/bin/sh
# The one runner of the scripts/web tests (#178 KP-084; D43, REQ-WEB-010, REQ-WEB-011,
# REQ-WEB-012, REQ-WEB-026). Runs every test and prints one PASS/FAIL table (columns: test,
# check, result, evidence); exits 1 when any row FAILs.
#
# usage: sh scripts/web/tests/run_all.sh [quick]
#   quick  skip the cold builds (AC1 clean-checkout build with the AC9 Node checks, AC5
#          reproducibility builds); the real-archive downloads of AC3 and AC8 still run. The full
#          run, without `quick`, is the acceptance run
# env: KHZ_WEB_REQUIRE_NETWORK=1  a missing prerequisite (download site unreachable, a tool
#          absent) is a FAIL instead of SKIPPED (the convention of PIN_REQUIRE_GPU /
#          PIN_REQUIRE_BROWSER); the Orchestrator, the verifier and CI set it
#      KHZ_WEB_TEST_WORK  work directory (default <repo>/target/web-tests)
#
# Tests (each names its acceptance criterion and REQ IDs in its header):
#   test_wasm_env.sh      AC4   wasm_env.sh removal list and exact flags     REQ-WEB-011, -026
#   test_tools_lock.sh    AC8   tools.lock pins vs publishers                REQ-WEB-026
#   test_fetch.sh         AC3   fetch_tools.sh verify/extract/cache/quarantine REQ-WEB-026
#   test_check_module.sh  AC6   check_module.sh on generated modules         REQ-WEB-011, -012
#   test_portability.sh   AC2   dash / bash --posix / busybox sh, ShellCheck; AC1 exit 3
#   serve.test.cjs        AC7   serve.cjs over real sockets (node --test)    REQ-WEB-010
#   test_build.sh         AC1   clean-checkout build, SHA256SUMS, checks; AC9 Node checks
#   repro_paths.sh        AC5   remap reproducibility, same-host --no-remap   REQ-WEB-026
#   test_s9_repro.sh      AC5   opt-in S9-byte comparison (KHZ_WEB_S9_TREE); else one INFO line
set -u
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
repo=$(CDPATH='' cd -- "$here/../../.." && pwd -P)
quick=0
case ${1:-} in
  quick) quick=1 ;;
  '') ;;
  *) echo "usage: sh scripts/web/tests/run_all.sh [quick]" >&2; exit 2 ;;
esac
work=${KHZ_WEB_TEST_WORK:-$repo/target/web-tests}
mkdir -p "$work"
rows=$work/run_all.rows
: > "$rows"
export KHZ_WEB_TEST_ROWS="$rows" KHZ_WEB_TEST_WORK="$work" KHZ_WEB_TESTS_QUICK="$quick"

row() { printf '| %s | %s | %s | %s |\n' "$1" "$2" "$3" "$4" >> "$rows"; }
run() { # label command...: a test that exits nonzero without a FAIL row gets one
  r_label=$1
  shift
  r_before=$(grep -c '| FAIL |' "$rows")
  r_t0=$(date +%s)
  echo "== $r_label" >&2
  "$@" > "$work/$r_label.out" 2>&1
  r_rc=$?
  r_after=$(grep -c '| FAIL |' "$rows")
  if [ "$r_rc" != 0 ] && [ "$r_after" = "$r_before" ]; then
    row "$r_label" "test script exit status" FAIL "exit $r_rc without a FAIL row: $(tail -n 2 "$work/$r_label.out" | tr '\n|' '  ')"
  fi
  echo "   ($(($(date +%s) - r_t0)) s)" >&2
}
skip_quick() { row "$1" "$2" SKIPPED "quick run (run without 'quick' for the acceptance run)"; }

run test_wasm_env sh "$here/test_wasm_env.sh"
run test_tools_lock sh "$here/test_tools_lock.sh"
run test_fetch sh "$here/test_fetch.sh"
run test_check_module sh "$here/test_check_module.sh"
if command -v bash > /dev/null 2>&1; then
  run test_portability bash "$here/test_portability.sh"
elif [ "${KHZ_WEB_REQUIRE_NETWORK:-0}" = 1 ]; then
  row ac2-portability "AC2 portability test (bash harness)" FAIL "missing prerequisite: bash not found"
else
  row ac2-portability "AC2 portability test (bash harness)" SKIPPED "bash not found"
fi

# AC7: node --test, one row per test.
echo "== serve.test.cjs" >&2
node --test --test-reporter=tap "$here/" > "$work/serve.tap" 2>&1
n_rc=$?
awk '
  /^ok [0-9]+ - / { sub(/^ok [0-9]+ - /, ""); res = ($0 ~ /# SKIP/) ? "SKIPPED" : "PASS"; printf "| ac7-serve | %s | %s | node --test |\n", $0, res }
  /^not ok [0-9]+ - / { sub(/^not ok [0-9]+ - /, ""); printf "| ac7-serve | %s | FAIL | node --test (see target/web-tests/serve.tap) |\n", $0 }
' "$work/serve.tap" >> "$rows"
if [ "$n_rc" != 0 ] && ! grep -q '| ac7-serve | .* | FAIL |' "$rows"; then
  row ac7-serve "node --test scripts/web/tests/" FAIL "exit $n_rc: $(tail -n 3 "$work/serve.tap" | tr '\n|' '  ')"
fi
if ! grep -q '| ac7-serve |' "$rows"; then row ac7-serve "node --test scripts/web/tests/" FAIL "no test ran"; fi

if [ "$quick" = 1 ]; then
  skip_quick ac1-build "AC1 clean-checkout build of both artifacts, SHA256SUMS, check_module.sh, AC9 Node checks"
  skip_quick ac5-repro "AC5 remap reproducibility (two checkouts) and same-host --no-remap"
else
  run test_build sh "$here/test_build.sh"
  run repro_paths sh "$here/repro_paths.sh"
fi
run test_s9_repro sh "$here/test_s9_repro.sh"

n_pass=$(grep -c '| PASS |' "$rows")
n_fail=$(grep -c '| FAIL |' "$rows")
n_skip=$(grep -c '| SKIPPED |' "$rows")
echo "| test | check | result | evidence |"
echo "|---|---|---|---|"
cat "$rows"
echo
grep -h '^INFO ' "$work"/*.out 2> /dev/null || true
echo "== scripts/web tests: $n_pass PASS, $n_fail FAIL, $n_skip SKIPPED (KHZ_WEB_REQUIRE_NETWORK=${KHZ_WEB_REQUIRE_NETWORK:-0}$([ "$quick" = 1 ] && echo ', quick'))"
[ "$n_fail" -eq 0 ]
