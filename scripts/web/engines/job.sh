#!/bin/sh
# One unit of the web-engines check (#184 KP-090; REQ-WEB-024, D43 parity promise): one command of
# scripts/web/engines/run_shell.mjs on one engine and tier, with its verdict. Started by
# scripts/web/run_engines.sh (`run`), several in parallel (PAR); ported from spike S10's
# harness/job.sh and eng.sh (history only).
#
# usage: sh scripts/web/engines/job.sh <engine> <tier> <id> <cmd> <args...>
#   engine  v8 (Node, the control) | jsc | sm160 | sm153
#   tier    default, or a forced tier: jsc ipint | nojit | bbq | omg; sm* baseline | ion
#           (jsc ipint: the in-place Wasm interpreter only; jsc nojit: no JIT at all, the model of
#           a JIT-less WebKit; #365 KP-157)
#   id      the unit's name in the summary (no spaces)
#   cmd     a run_shell.mjs command (case, adv, probe, zip, selftest, micro) and its arguments
# env (set by run_engines.sh): KHZ_ENGINES_DIR  the extracted shells (<tools>/engines)
#                              KHZ_ENGINES_OUT  output root: res/<engine>_<tier>__<id>.res (one
#                                               line "PASS|FAIL <engine>:<tier> <id> <detail>"),
#                                               log/<engine>_<tier>__<id>.log
#                              KHZ_JOB_TIMEOUT  seconds per unit (default 1200; `timeout` when present)
# Exit status 0 always (the verdict is the .res line; run_engines.sh counts them).
set -u
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
[ $# -ge 4 ] || { echo "usage: sh scripts/web/engines/job.sh <engine> <tier> <id> <cmd> <args...>" >&2; exit 2; }
e=$1
t=$2
id=$3
shift 3
out=${KHZ_ENGINES_OUT:?KHZ_ENGINES_OUT is not set}
eng=${KHZ_ENGINES_DIR:-}
mkdir -p "$out/res" "$out/log" "$out/tmp"
key=${e}_${t}__$id
res=$out/res/$key.res
log=$out/log/$key.log
empty=$out/tmp/empty.js
[ -f "$empty" ] || : > "$empty"

# Tier flags (S10 versions.md: discovered with `jsc --options` and the SpiderMonkey shell's --help).
case "$e:$t" in
  v8:default | jsc:default | sm160:default | sm153:default) flags="" ;;
  jsc:ipint) flags="--useBBQJIT=0 --useOMGJIT=0" ;;
  jsc:nojit) flags="--useJIT=0" ;;
  jsc:bbq) flags="--useWasmIPInt=0 --useOMGJIT=0" ;;
  jsc:omg) flags="--useWasmIPInt=0 --thresholdForOMGOptimizeAfterWarmUp=0 --thresholdForOMGOptimizeSoon=0" ;;
  sm160:baseline | sm153:baseline) flags="--wasm-compiler=baseline" ;;
  sm160:ion | sm153:ion) flags="--wasm-compiler=optimizing" ;;
  *)
    echo "FAIL $e:$t $id unknown engine/tier" > "$res"
    exit 0
    ;;
esac

tmo=""
if command -v timeout > /dev/null 2>&1; then tmo="timeout ${KHZ_JOB_TIMEOUT:-1200}"; fi
t0=$(date +%s)
# Run from a neutral directory (never from a download or tool directory).
cd "$out/tmp" || exit 0
# $flags and $tmo are word lists on purpose (empty or several options).
# shellcheck disable=SC2086
case "$e" in
  v8) $tmo node "$here/run_shell.mjs" "$@" > "$log" 2>&1 ;;
  jsc) $tmo "$eng/jsc/jsc" $flags -m "$here/run_shell.mjs" -- "$@" > "$log" 2>&1 ;;
  sm160 | sm153) $tmo "$eng/$e/js" $flags -m "$here/run_shell.mjs" "$empty" "$@" > "$log" 2>&1 ;;
esac
rc=$?
wall=$(($(date +%s) - t0))
line=$(grep '^RESULT ' "$log" | tail -n 1)
case $line in
  'RESULT PASS '*) st=PASS ;;
  *) st=FAIL ;;
esac
detail=${line#RESULT PASS }
detail=${detail#RESULT FAIL }
[ -n "$line" ] || detail="no RESULT line (exit $rc): $(tail -n 3 "$log" | tr '\n' ' ' | cut -c1-300)"

# The micro-test's verdict is the comparison with the native reference (compare_micro.py).
if [ "$st" = PASS ] && [ "$1" = micro ]; then
  cmp_out=$out/log/$key.compare.txt
  python3 -I "$here/micro/compare_micro.py" "$2" "$e:$t=$3" "$e:$t:first-pass=$3.first.bin" > "$cmp_out" 2>&1
  crc=$?
  if [ "$crc" = 0 ] && grep -q '^== micro: 0 ' "$cmp_out"; then
    detail="$detail; exact/NaN-bits-only/MISMATCH/SPEC records: $(grep "^| $e:$t |" "$cmp_out" | cut -d'|' -f4-7 | tr -s ' ')"
  else
    st=FAIL
    detail="compare_micro.py exit $crc: $(grep -E '^(BAD|== micro)' "$cmp_out" | head -n 3 | tr '\n' ' ' | cut -c1-300)"
  fi
fi
[ "$rc" = 0 ] || [ "$st" = FAIL ] || detail="$detail (shell exit $rc)"
echo "$st $e:$t $id ${wall}s $detail" > "$res"
exit 0
