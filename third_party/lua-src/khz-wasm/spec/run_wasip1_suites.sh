#!/usr/bin/env bash
# KP-072 (#166), REQ-WEB-005: the repo's Lua suites (pin_script, lua feature
# only) built for wasm32-wasip1 (the same vendored Lua C through lua-src's wasi
# arm and wasi-sdk) and run under Node's node:wasi, one binary at a time,
# --test-threads=1. Then the budget-edge lines of spec_kp072_budget_edge are
# compared with a native run: they must be identical.
#
# The repository is copied (without target/ and .git) to
# $KHZ_SPEC_SCRATCH/repo_wasip1 and ONLY the copy is edited:
#   - crates/pin_script/Cargo.toml: required-features of the Lua-only suites
#     relaxed from ["lua", "wasmtime"] to ["lua"];
#   - Cargo.toml: proptest without its default fork/timeout features
#     (wait-timeout and rusty-fork do not build for wasip1).
# Skipped by exact name (need a thread or a child process, unsupported on wasip1), each
# printed with its reason; libtest's "filtered out" count must equal the
# number of skips of the suite, so a skip cannot hide a renamed test.
#
# usage: run_wasip1_suites.sh
# env: WASI_SDK (required), KHZ_WASI_SYSROOT (default $WASI_SDK/share/wasi-sysroot),
#      KHZ_SPEC_SCRATCH (default ${CARGO_TARGET_DIR:-<repo>/target}/khz072_spec),
#      CARGO_TARGET_DIR (native budget-edge run; default cargo's),
#      NODE (default node; Node 22),
#      KHZ_WASIP1_EH = auto (default) | default | flag | legacy:
#        default: build with the wasi arm's default EH, run plain node;
#        flag:    same build, node --experimental-wasm-exnref;
#        legacy:  build with KHZ_WASM_LEGACY_EH=true, plain node;
#        auto:    the first of default, flag, legacy whose unit-test binary
#                 instantiates and lists its tests.
#      KHZ_WASIP1_MIN_PASSED (default 204: minimum passed in the S2 §12 suites).
set -uo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
REPO=$(cd "$HERE/../../../.." && pwd)
SCRATCH=${KHZ_SPEC_SCRATCH:-${CARGO_TARGET_DIR:-$REPO/target}/khz072_spec}
NODE=${NODE:-node}
MODE=${KHZ_WASIP1_EH:-auto}
MIN_PASSED=${KHZ_WASIP1_MIN_PASSED:-204}
: "${WASI_SDK:?set WASI_SDK to the wasi-sdk 32 install}"
export KHZ_WASI_SYSROOT=${KHZ_WASI_SYSROOT:-$WASI_SDK/share/wasi-sysroot}
COPY=$SCRATCH/repo_wasip1
WTGT=$SCRATCH/wasip1_target
LOGS=$SCRATCH/wasip1_logs
mkdir -p "$SCRATCH"

die() { echo "RUN_WASIP1_SUITES: FAIL: $*"; exit 1; }

# Suites that must build (S2 §12) and their minimum pass counts.
REQUIRED="cr_lua_budget cr_weak_tables lua_alloc spec_api spec_crossproc spec_determinism spec_faults spec_stall"
declare -A MIN=([lib]=16 [cr_lua_budget]=11 [cr_weak_tables]=1 [lua_alloc]=2 [spec_api]=33
  [spec_crossproc]=4 [spec_determinism]=14 [spec_faults]=48 [spec_stall]=75
  [spec_kp072_budget_edge]=2 [spec_kp072_buffer_charge]=2)
# This unit's spec tests (no [[test]] entry, cfg(feature = "lua")).
OWN="spec_kp072_budget_edge spec_kp072_buffer_charge"
# Newer Lua-only suites: run when they build for wasip1.
OPTIONAL="lua_addr_free spec_lua_addr_free"
declare -A SKIP=(
  [cr_lua_budget]="looping_xpcall_message_handler_faults ordinary_xpcall_still_works"
  [spec_crossproc]="pairs_order_and_random_draws_are_identical_across_processes table_sort_with_ties_is_identical_across_processes"
  [lua_addr_free]="d9_pairs_order_over_object_keys_is_identical_across_processes d9_string_cache_units_and_heap_are_identical_across_processes"
  [spec_lua_addr_free]="d9_pairs_order_identical_across_processes d9_string_cache_units_and_heap_identical_across_processes d9_command_streams_identical_across_processes"
)
declare -A SKIP_WHY=(
  [cr_lua_budget]="its harness runs the script on a watchdog thread (no threads on wasip1)"
  [spec_crossproc]="it spawns child processes (no process spawning on wasip1)"
  [lua_addr_free]="it spawns child processes (no process spawning on wasip1)"
  [spec_lua_addr_free]="it spawns child processes (no process spawning on wasip1)"
)

echo "== copying the repository to $COPY (without target/ and .git)"
rm -rf "$COPY"; mkdir -p "$COPY"
tar -C "$REPO" --exclude=./target --exclude=./.git -cf - . | tar -C "$COPY" -xf - || die "copy failed"

echo "== editing the copy only"
PS=$COPY/crates/pin_script/Cargo.toml
for t in $REQUIRED $OPTIONAL; do
  sed -i "/^name = \"$t\"\$/{n;s/^required-features = .*/required-features = [\"lua\"]/}" "$PS"
  grep -A1 "^name = \"$t\"\$" "$PS" | grep -q '^required-features = \["lua"\]$' \
    || die "could not relax required-features of $t in the copy"
done
sed -i 's/^proptest = "\(=[0-9.]*\)"/proptest = { version = "\1", default-features = false, features = ["std", "bit-set"] }/' "$COPY/Cargo.toml"
grep -q '^proptest = { version = "=[0-9.]*", default-features = false' "$COPY/Cargo.toml" \
  || die "could not turn off proptest's default features in the copy"
diff -u "$REPO/crates/pin_script/Cargo.toml" "$PS" | grep '^[-+]required' | sed 's/^/  /'
diff -u "$REPO/Cargo.toml" "$COPY/Cargo.toml" | grep '^[-+]proptest' | sed 's/^/  /'

export CC_wasm32_wasip1=$WASI_SDK/bin/clang AR_wasm32_wasip1=$WASI_SDK/bin/llvm-ar
WRF="-L native=$KHZ_WASI_SYSROOT/lib/wasm32-wasip1"

# build <eh-env> <tests...>: prints "name<TAB>path" for every built test binary.
build() {
  local leh=$1; shift
  local args=() t
  for t in "$@"; do args+=(--test "$t"); done
  ( cd "$COPY" && env $leh RUSTFLAGS="$WRF" CARGO_TARGET_DIR="$WTGT" \
      cargo test --target wasm32-wasip1 -p pin_script --no-default-features --features lua \
      --lib "${args[@]}" --no-run --message-format=json-render-diagnostics ) \
    | "$NODE" -e '
      let s = "";
      process.stdin.on("data", d => s += d).on("end", () => {
        for (const l of s.split("\n")) {
          if (!l.startsWith("{")) continue;
          const m = JSON.parse(l);
          if (m.reason === "compiler-artifact" && m.executable && m.profile.test) {
            const n = m.target.kind.includes("lib") ? "lib" : m.target.name;
            console.log(n + "\t" + m.executable);
          }
        }
      });'
}

probe() { # probe <node flags> <wasm>: the binary instantiates and lists tests
  "$NODE" --no-warnings $1 "$HERE/run_wasi_test.mjs" "$2" --list >/dev/null 2>&1
}

declare -A BIN=()
NFLAGS=""; LEH_ENV=""
build_all() {
  local out; BIN=()
  out=$(build "$LEH_ENV" $REQUIRED $OWN) || return 1
  while IFS=$'\t' read -r n p; do [ -n "$n" ] && BIN[$n]=$p; done <<<"$out"
  [ -n "${BIN[lib]:-}" ] || return 1
}

try_mode() {
  case $1 in
    default) LEH_ENV="-u KHZ_WASM_LEGACY_EH"; NFLAGS="" ;;
    flag)    LEH_ENV="-u KHZ_WASM_LEGACY_EH"; NFLAGS="--experimental-wasm-exnref" ;;
    legacy)  LEH_ENV="KHZ_WASM_LEGACY_EH=true"; NFLAGS="" ;;
    *) die "unknown KHZ_WASIP1_EH=$1" ;;
  esac
  echo "== build for wasm32-wasip1 (EH mode: $1)"
  build_all || die "wasip1 build failed (mode $1)"
  probe "$NFLAGS" "${BIN[lib]}"
}

if [ "$MODE" = auto ]; then
  ok=""
  for m in default flag legacy; do
    if try_mode $m; then ok=$m; break; fi
    echo "   mode $m: the unit-test binary does not instantiate under $("$NODE" --version)"
  done
  [ -n "$ok" ] || die "no EH mode instantiates under node"
  MODE=$ok
else
  try_mode "$MODE" || die "mode $MODE: the unit-test binary does not instantiate"
fi
echo "== EH mode used: $MODE (node $("$NODE" --version) ${NFLAGS:-without extra flags})"

for t in $OPTIONAL; do
  out=$(build "$LEH_ENV" "$t" 2>/dev/null)
  p=$(printf '%s\n' "$out" | awk -F'\t' -v n="$t" '$1==n{print $2}')
  if [ -n "$p" ]; then BIN[$t]=$p; echo "   optional suite $t: built"
  else echo "   optional suite $t: does not build for wasip1, not run"; fi
done

mkdir -p "$LOGS"
passed=0; failed=0; skipped=0; bad=""
declare -A GP=([s2]=0 [own]=0 [newer]=0) GF=([s2]=0 [own]=0 [newer]=0)
group() { case " $OWN " in *" $1 "*) echo own; return ;; esac
          case " $OPTIONAL " in *" $1 "*) echo newer; return ;; esac; echo s2; }
for t in lib $REQUIRED $OWN $OPTIONAL; do
  w=${BIN[$t]:-}
  if [ -z "$w" ]; then
    case " $OPTIONAL " in *" $t "*) continue ;; esac
    bad="$bad $t(not built)"; echo "$t: NOT BUILT"; continue
  fi
  sk=(); nsk=0
  for s in ${SKIP[$t]:-}; do
    sk+=(--skip "$s"); nsk=$((nsk + 1))
    echo "   skip $t::$s: ${SKIP_WHY[$t]}"
  done
  extra=(); [ "$t" = spec_kp072_budget_edge ] && extra=(--nocapture)
  "$NODE" --no-warnings $NFLAGS "$HERE/run_wasi_test.mjs" "$w" --test-threads=1 --exact "${extra[@]}" "${sk[@]}" \
    >"$LOGS/$t.log" 2>&1
  rc=$?
  r=$(grep '^test result' "$LOGS/$t.log" | tail -1)
  echo "$t: ${r:-no test result (see $LOGS/$t.log)} [exit $rc]"
  if [ -z "$r" ] || [ $rc -ne 0 ]; then bad="$bad $t(exit $rc)"; fi
  if [ -z "$r" ]; then
    # A panic aborts a wasip1 test binary (panic=abort), so the tests after
    # the failing one never ran: run every test of the suite on its own (one
    # process each) to name every failure and count every pass.
    echo "   $t aborted; running each of its tests in its own process:"
    p=0; f=0
    while read -r name; do
      case " ${SKIP[$t]:-} " in *" $name "*) continue ;; esac
      "$NODE" --no-warnings $NFLAGS "$HERE/run_wasi_test.mjs" "$w" --test-threads=1 --exact "$name" \
        --nocapture >"$LOGS/$t.$name.log" 2>&1
      if grep -q '^test result: ok. 1 passed' "$LOGS/$t.$name.log"; then p=$((p + 1))
      else
        f=$((f + 1)); bad="$bad $t::$name"
        echo "   FAILED $t::$name: $(grep -m1 -A3 'panicked at' "$LOGS/$t.$name.log" | tr '\n' ' ')"
      fi
    done < <("$NODE" --no-warnings $NFLAGS "$HERE/run_wasi_test.mjs" "$w" --list --format terse 2>/dev/null \
               | sed -n 's/: test$//p')
    fo=$nsk; i=0
    r="test result: FAILED (per test). $p passed; $f failed"
    echo "   $t: $r"
  fi
  if [ $rc -eq 0 ] || grep -q '^test result' "$LOGS/$t.log"; then
    p=$(sed -n 's/.* \([0-9]*\) passed.*/\1/p' <<<"$r"); p=${p:-0}
    f=$(sed -n 's/.* \([0-9]*\) failed.*/\1/p' <<<"$r"); f=${f:-0}
    i=$(sed -n 's/.* \([0-9]*\) ignored.*/\1/p' <<<"$r"); i=${i:-0}
    fo=$(sed -n 's/.* \([0-9]*\) filtered out.*/\1/p' <<<"$r"); fo=${fo:-0}
  fi
  passed=$((passed + p)); failed=$((failed + f)); skipped=$((skipped + nsk))
  g=$(group "$t"); GP[$g]=$((GP[$g] + p))
  if [ "$f" != 0 ] || [ $rc -ne 0 ]; then GF[$g]=$((GF[$g] + 1)); fi
  [ "$f" = 0 ] || bad="$bad $t($f failed)"
  [ "$i" = 0 ] || bad="$bad $t($i ignored)"
  [ "$fo" = "$nsk" ] || bad="$bad $t(filtered out $fo, expected $nsk skips)"
  if [ -n "${MIN[$t]:-}" ] && [ "$p" -lt "${MIN[$t]}" ]; then bad="$bad $t($p passed < ${MIN[$t]})"; fi
done
echo "S2 §12 suites (unit + $REQUIRED): passed=${GP[s2]} failing suites=${GF[s2]}"
echo "this unit's spec tests ($OWN): passed=${GP[own]} failing suites=${GF[own]}"
echo "newer Lua suites ($OPTIONAL): passed=${GP[newer]} failing suites=${GF[newer]}"
echo "TOTAL wasm32-wasip1: passed=$passed failed=$failed skipped=$skipped"
[ "${GP[s2]}" -ge "$MIN_PASSED" ] || bad="$bad S2-suites(${GP[s2]} passed < $MIN_PASSED)"

echo "== budget edge: native vs wasm32-wasip1 (REQ-WEB-005)"
grep -oE '(^|\.\.\. )[a-z0-9_]+ n_max=[0-9]+' "$LOGS/spec_kp072_budget_edge.log" | sed 's/^\.\.\. //' > "$SCRATCH/budget_edge_wasip1.txt"
( cd "$REPO" && cargo test -q -p pin_script --test spec_kp072_budget_edge -- --nocapture --test-threads=1 ) \
  > "$LOGS/native_budget_edge.log" 2>&1 || bad="$bad native-budget-edge"
grep -oE '(^|\.\.\. )[a-z0-9_]+ n_max=[0-9]+' "$LOGS/native_budget_edge.log" | sed 's/^\.\.\. //' > "$SCRATCH/budget_edge_native.txt"
paste -d' ' "$SCRATCH/budget_edge_native.txt" "$SCRATCH/budget_edge_wasip1.txt" \
  | awk '{printf "  native %-24s wasip1 %s\n", $1" "$2, $3" "$4}'
nw=$(wc -l < "$SCRATCH/budget_edge_wasip1.txt")
[ "$nw" -eq 8 ] || bad="$bad budget-edge($nw wasip1 lines, expected 8)"
n=$(wc -l < "$SCRATCH/budget_edge_native.txt")
if [ "$n" -ne 8 ]; then bad="$bad budget-edge($n native lines, expected 8)"
elif ! diff -u "$SCRATCH/budget_edge_native.txt" "$SCRATCH/budget_edge_wasip1.txt"; then
  bad="$bad budget-edge(native and wasip1 differ)"
else echo "  identical (8 lines)"; fi

if [ -n "$bad" ]; then echo "RUN_WASIP1_SUITES: FAIL:$bad"; exit 1; fi
echo "RUN_WASIP1_SUITES: PASS"
