#!/usr/bin/env bash
# KP-073 (#167), REQ-WEB-005, D9, D10 KHZ 30/32/36: native vs wasm32 parity of
# the vendored Lua's number text, numeral parsing and transcendental math.
#
# Builds this unit's spec tests (spec_kp073_dumps, spec_kp073_numbers,
# spec_kp073_libm, spec_kp073_sandbox) for wasm32-wasip1 (the vendored Lua C
# through lua-src's wasi arm and wasi-sdk), runs each binary under Node's
# node:wasi with --test-threads=1, and requires:
#   - every test passes (none ignored, none filtered out: nothing is skipped);
#   - the printed `<name> lines=<n> fnv1a64=<hex>` lines of spec_kp073_dumps
#     are IDENTICAL on wasm32-wasip1, natively, and in the committed golden
#     (crates/pin_script/tests/spec_fixtures/kp073/dump_digests.txt).
# Model: ../run_wasip1_suites.sh (KP-072). The repository is copied (without
# target/ and .git) to $KHZ_SPEC_SCRATCH/repo_wasip1_kp073; ONLY the copy is
# edited: proptest without its default fork/timeout features (wait-timeout and
# rusty-fork do not build for wasip1).
#
# usage: run_parity.sh
# env: WASI_SDK (required: wasi-sdk 32), KHZ_WASI_SYSROOT (default $WASI_SDK/share/wasi-sysroot),
#      KHZ_SPEC_SCRATCH (default ${CARGO_TARGET_DIR:-<repo>/target}/khz073_spec),
#      CARGO_TARGET_DIR (native run; default cargo's), NODE (default node; Node 22),
#      KHZ_WASIP1_EH = default (the wasi arm's default EH, plain node; KP-072 outcome on
#        Node 22) | legacy (build with KHZ_WASM_LEGACY_EH=true).
# Last line: KP073_PARITY: PASS | KP073_PARITY: FAIL <reasons>
set -uo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
REPO=$(cd "$HERE/../../../../.." && pwd)
RUNNER=$HERE/../run_wasi_test.mjs
GOLDEN=$REPO/crates/pin_script/tests/spec_fixtures/kp073/dump_digests.txt
SCRATCH=${KHZ_SPEC_SCRATCH:-${CARGO_TARGET_DIR:-$REPO/target}/khz073_spec}
NODE=${NODE:-node}
MODE=${KHZ_WASIP1_EH:-default}
: "${WASI_SDK:?set WASI_SDK to the wasi-sdk 32 install}"
export KHZ_WASI_SYSROOT=${KHZ_WASI_SYSROOT:-$WASI_SDK/share/wasi-sysroot}
COPY=$SCRATCH/repo_wasip1_kp073
WTGT=$SCRATCH/wasip1_target_kp073
LOGS=$SCRATCH/parity_logs
SUITES="spec_kp073_dumps spec_kp073_numbers spec_kp073_libm spec_kp073_sandbox"
# Minimum passing tests per suite (the test counts of this unit's files;
# the sandbox reload test needs the wasmtime feature and is not built here).
declare -A MIN=([spec_kp073_dumps]=4 [spec_kp073_numbers]=16 [spec_kp073_libm]=4 [spec_kp073_sandbox]=5)
mkdir -p "$SCRATCH" "$LOGS"
DIGEST_RE='^(format|parse|libm[a-z0-9_]*) lines=[0-9]+ fnv1a64=[0-9a-f]{16}$'

die() { echo "KP073_PARITY: FAIL: $*"; exit 1; }

echo "== copying the repository to $COPY (without target/ and .git)"
rm -rf "$COPY"; mkdir -p "$COPY"
tar -C "$REPO" --exclude=./target --exclude=./.git -cf - . | tar -C "$COPY" -xf - || die "copy failed"
sed -i 's/^proptest = "\(=[0-9.]*\)"/proptest = { version = "\1", default-features = false, features = ["std", "bit-set"] }/' "$COPY/Cargo.toml"
grep -q '^proptest = { version = "=[0-9.]*", default-features = false' "$COPY/Cargo.toml" \
  || die "could not turn off proptest's default features in the copy"
diff -u "$REPO/Cargo.toml" "$COPY/Cargo.toml" | grep '^[-+]proptest' | sed 's/^/  /'

case $MODE in
  default) LEH_ENV="-u KHZ_WASM_LEGACY_EH" ;;
  legacy)  LEH_ENV="KHZ_WASM_LEGACY_EH=true" ;;
  *) die "unknown KHZ_WASIP1_EH=$MODE" ;;
esac
export CC_wasm32_wasip1=$WASI_SDK/bin/clang AR_wasm32_wasip1=$WASI_SDK/bin/llvm-ar
WRF="-L native=$KHZ_WASI_SYSROOT/lib/wasm32-wasip1"
args=(); for t in $SUITES; do args+=(--test "$t"); done
echo "== build for wasm32-wasip1 (EH mode: $MODE)"
( cd "$COPY" && env $LEH_ENV RUSTFLAGS="$WRF" CARGO_TARGET_DIR="$WTGT" \
    cargo test --target wasm32-wasip1 -p pin_script --no-default-features --features lua \
    "${args[@]}" --no-run --message-format=json-render-diagnostics ) > "$LOGS/build.json" 2> "$LOGS/build.log" \
  || { tail -30 "$LOGS/build.log"; die "wasip1 build failed (see $LOGS/build.log)"; }
declare -A BIN=()
while IFS=$'\t' read -r n p; do [ -n "$n" ] && BIN[$n]=$p; done < <("$NODE" -e '
  const s = require("fs").readFileSync(process.argv[1], "utf8");
  for (const l of s.split("\n")) {
    if (!l.startsWith("{")) continue;
    const m = JSON.parse(l);
    if (m.reason === "compiler-artifact" && m.executable && m.profile.test)
      console.log(m.target.name + "\t" + m.executable);
  }' "$LOGS/build.json")

bad=""
for t in $SUITES; do
  w=${BIN[$t]:-}
  if [ -z "$w" ]; then bad="$bad $t(not built)"; echo "$t: NOT BUILT"; continue; fi
  "$NODE" --no-warnings "$RUNNER" "$w" --test-threads=1 --nocapture > "$LOGS/$t.wasip1.log" 2>&1
  rc=$?
  r=$(grep '^test result' "$LOGS/$t.wasip1.log" | tail -1)
  echo "$t (wasm32-wasip1): ${r:-no test result (see $LOGS/$t.wasip1.log)} [exit $rc]"
  if [ -z "$r" ] || [ $rc -ne 0 ]; then
    bad="$bad $t(exit $rc)"
    grep -m3 -A6 'panicked at' "$LOGS/$t.wasip1.log" | sed 's/^/   /'
    continue
  fi
  p=$(sed -n 's/.* \([0-9]*\) passed.*/\1/p' <<<"$r"); f=$(sed -n 's/.* \([0-9]*\) failed.*/\1/p' <<<"$r")
  i=$(sed -n 's/.* \([0-9]*\) ignored.*/\1/p' <<<"$r"); fo=$(sed -n 's/.* \([0-9]*\) filtered out.*/\1/p' <<<"$r")
  [ "${f:-0}" = 0 ] || bad="$bad $t($f failed)"
  [ "${i:-0}" = 0 ] || bad="$bad $t($i ignored)"
  [ "${fo:-0}" = 0 ] || bad="$bad $t($fo filtered out)"
  [ "${p:-0}" -ge "${MIN[$t]}" ] || bad="$bad $t(${p:-0} passed < ${MIN[$t]})"
done

echo "== digests: wasm32-wasip1 vs native vs golden"
grep -ohE '(format|parse|libm[a-z0-9_]*) lines=[0-9]+ fnv1a64=[0-9a-f]{16}' "$LOGS/spec_kp073_dumps.wasip1.log" \
  | sort -u > "$SCRATCH/digests_wasip1.txt"
( cd "$REPO" && cargo test -q -p pin_script --test spec_kp073_dumps -- --nocapture --test-threads=1 ) \
  > "$LOGS/spec_kp073_dumps.native.log" 2>&1 || bad="$bad native-dumps(test failed)"
grep -ohE '(format|parse|libm[a-z0-9_]*) lines=[0-9]+ fnv1a64=[0-9a-f]{16}' "$LOGS/spec_kp073_dumps.native.log" \
  | sort -u > "$SCRATCH/digests_native.txt"
grep -E "$DIGEST_RE" "$GOLDEN" | sort -u > "$SCRATCH/digests_golden.txt"
ng=$(wc -l < "$SCRATCH/digests_golden.txt")
[ "$ng" -eq 16 ] || bad="$bad golden($ng digest lines, expected 16)"
for side in native wasip1; do
  n=$(wc -l < "$SCRATCH/digests_$side.txt")
  if [ "$n" -ne "$ng" ]; then bad="$bad $side($n digest lines, golden $ng)"; fi
  if diff -u "$SCRATCH/digests_golden.txt" "$SCRATCH/digests_$side.txt" > "$LOGS/diff_$side.txt"; then
    echo "  $side: identical to the golden ($n lines)"
  else
    echo "  $side: DIFFERS from the golden:"; sed 's/^/    /' "$LOGS/diff_$side.txt"
    bad="$bad $side-digests"
  fi
done
paste -d' ' "$SCRATCH/digests_native.txt" "$SCRATCH/digests_wasip1.txt" \
  | awk '{printf "  native %-14s %-13s %-25s wasip1 %s %s\n", $1, $2, $3, $5, $6}'

if [ -n "$bad" ]; then echo "KP073_PARITY: FAIL:$bad"; exit 1; fi
echo "KP073_PARITY: PASS"
