#!/bin/sh
# #178 KP-084 AC6 (REQ-WEB-011, REQ-WEB-012): check_module.sh fails (nonzero, with a message
# naming the check) on modules generated here with the pinned wasm-tools from the committed .wat
# sources in fixtures/: (a) env and wasi_snapshot_preview1 imports and an import from another
# module; (b) mixed legacy try + try_table, and try_table alone; (c) relaxed SIMD
# (i32x4.relaxed_trunc_f32x4_s, f32x4.relaxed_madd); (d) oversize: incompressible data above the
# WebGPU 2.5 MiB / WebGL2 3.0 MiB brotli budgets fails, just under passes, and --max-brotli is
# exact to the byte; (e) invalid modules (a type error, garbage bytes). A valid minimal module
# with only glue imports, legacy try and simd128 passes. The real optimised modules are checked
# by test_build.sh (AC1). Needs: fetch_tools.sh run (wasm-tools), Node 22.
set -u
# shellcheck source=/dev/null  # sibling common.sh, checked as its own file
. "$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)/common.sh"
N=ac6-check-module
CM=$T_WEB/check_module.sh

if ! t_tools; then
  t_prereq "$N" "AC6 check_module.sh fixtures (REQ-WEB-011, REQ-WEB-012)" "no target/web-tools/tools.env with wasm-tools: run scripts/web/fetch_tools.sh"
  t_finish
  exit $?
fi

# expect NAME WANT_RC CHECKNAME MODULE ARGS...: run check_module.sh; WANT_RC 0 = PASS line;
# 1 = "FAIL <CHECKNAME>:" line and the FAIL summary naming it.
expect() {
  e_name=$1
  e_rc=$2
  e_check=$3
  e_mod=$4
  shift 4
  e_out=$(sh "$CM" "$e_mod" "$@" 2>&1)
  e_got=$?
  printf '%s\n' "$e_out" > "$T_WORK/$e_name.out"
  if [ "$e_rc" = 0 ]; then
    if [ "$e_got" = 0 ] && printf '%s\n' "$e_out" | grep -q '^CHECK MODULE: PASS '; then
      t_row "$N" "$e_name: passes" PASS "$(printf '%s\n' "$e_out" | grep '^ok   size' | cut -c6-)"
    else
      t_row "$N" "$e_name: passes" FAIL "rc=$e_got $(printf '%s\n' "$e_out" | grep -E '^(FAIL|error)' | head -n 2)"
    fi
  else
    if [ "$e_got" = 1 ] && printf '%s\n' "$e_out" | grep -q "^FAIL $e_check: " &&
      printf '%s\n' "$e_out" | grep -q "^CHECK MODULE: FAIL .*[( ]${e_check}[) ]"; then
      t_row "$N" "$e_name: fails naming '$e_check'" PASS "$(printf '%s\n' "$e_out" | grep "^FAIL $e_check: " | head -n 1 | cut -c1-150)"
    else
      t_row "$N" "$e_name: fails naming '$e_check'" FAIL "rc=$e_got $(printf '%s\n' "$e_out" | tail -n 2)"
    fi
  fi
}

parse() { # name: fixtures/<name>.wat -> $T_WORK/<name>.wasm
  "$T_WASM_TOOLS" parse "$T_TESTS/fixtures/$1.wat" -o "$T_WORK/$1.wasm"
}
for f in good bad_env_import bad_wasi_import bad_other_module eh_mixed eh_try_table relaxed_trunc relaxed_madd invalid_type; do
  parse "$f" || t_row "$N" "wasm-tools parse fixtures/$f.wat" FAIL "parse failed"
done

expect "valid minimal module (glue imports, legacy try, simd128) --webgpu" 0 - "$T_WORK/good.wasm" --webgpu
expect "valid minimal module --webgl" 0 - "$T_WORK/good.wasm" --webgl
expect "(a) env.saveSetjmp import" 1 imports "$T_WORK/bad_env_import.wasm" --webgpu
expect "(a) wasi_snapshot_preview1.fd_write import" 1 imports "$T_WORK/bad_wasi_import.wasm" --webgpu
expect "(a) import from ./other.js" 1 imports "$T_WORK/bad_other_module.wasm" --webgpu
expect "(a) env import also refused with --glue-module env" 1 imports "$T_WORK/bad_env_import.wasm" --glue-module env
expect "(b) mixed legacy try + try_table" 1 exceptions "$T_WORK/eh_mixed.wasm" --webgpu
expect "(b) try_table only (exnref)" 1 exceptions "$T_WORK/eh_try_table.wasm" --webgpu
expect "(c) i32x4.relaxed_trunc_f32x4_s" 1 relaxed-simd "$T_WORK/relaxed_trunc.wasm" --webgpu
expect "(c) f32x4.relaxed_madd" 1 relaxed-simd "$T_WORK/relaxed_madd.wasm" --webgpu
expect "(e) invalid module (type error)" 1 validate "$T_WORK/invalid_type.wasm" --webgpu
printf '\000asm\001\000\000\000\001\377\377garbage' > "$T_WORK/garbage.wasm"
expect "(e) invalid module (garbage bytes)" 1 validate "$T_WORK/garbage.wasm" --webgpu
: > "$T_WORK/empty.wasm"
expect "(e) empty file" 1 validate "$T_WORK/empty.wasm" --webgpu

# (d) size: data segments of incompressible bytes around the budgets.
brotli_of() {
  node -e 'const z=require("zlib");const b=require("fs").readFileSync(process.argv[1]);console.log(z.brotliCompressSync(b,{params:{[z.constants.BROTLI_PARAM_QUALITY]:11,[z.constants.BROTLI_PARAM_LGWIN]:24,[z.constants.BROTLI_PARAM_SIZE_HINT]:b.length}}).length)' "$1"
}
gen() { # name bytes seed
  node "$T_TESTS/gen_data_wat.cjs" "$2" "$3" > "$T_WORK/$1.wat" && "$T_WASM_TOOLS" parse "$T_WORK/$1.wat" -o "$T_WORK/$1.wasm" && rm -f "$T_WORK/$1.wat"
}
# brotli of random data is its size plus a few hundred bytes of framing: 16 KiB margins.
gen over_webgpu $((2621440 + 16384)) 11
gen under_webgpu $((2621440 - 16384)) 12
gen over_webgl $((3145728 + 16384)) 13
gen under_webgl $((3145728 - 16384)) 14
for m in over_webgpu under_webgpu over_webgl under_webgl; do
  eval "br_$m=\$(brotli_of \"\$T_WORK/$m.wasm\")"
done
# shellcheck disable=SC2154  # br_* are set by the eval above
if [ "$br_over_webgpu" -gt 2621440 ] && [ "$br_under_webgpu" -le 2621440 ] &&
  [ "$br_over_webgl" -gt 3145728 ] && [ "$br_under_webgl" -le 3145728 ] && [ "$br_under_webgl" -gt 2621440 ]; then
  t_row "$N" "(d) generated size fixtures straddle the budgets" PASS "brotli B: webgpu over $br_over_webgpu under $br_under_webgpu; webgl over $br_over_webgl under $br_under_webgl"
else
  t_row "$N" "(d) generated size fixtures straddle the budgets" FAIL "brotli B: $br_over_webgpu $br_under_webgpu $br_over_webgl $br_under_webgl"
fi
expect "(d) oversize for WebGPU (> 2.5 MiB brotli)" 1 size "$T_WORK/over_webgpu.wasm" --webgpu
expect "(d) just under 2.5 MiB brotli --webgpu" 0 - "$T_WORK/under_webgpu.wasm" --webgpu
expect "(d) oversize for WebGL2 (> 3.0 MiB brotli)" 1 size "$T_WORK/over_webgl.wasm" --webgl
expect "(d) just under 3.0 MiB brotli --webgl" 0 - "$T_WORK/under_webgl.wasm" --webgl
expect "(d) under the WebGL2 budget but over WebGPU's" 1 size "$T_WORK/under_webgl.wasm" --webgpu
expect "(d) --max-brotli equal to the brotli size" 0 - "$T_WORK/under_webgpu.wasm" --max-brotli "$br_under_webgpu"
expect "(d) --max-brotli one byte below" 1 size "$T_WORK/under_webgpu.wasm" --max-brotli $((br_under_webgpu - 1))

# Several failures at once are all named.
expect "relaxed SIMD module over a 10-byte budget names both" 1 size "$T_WORK/relaxed_madd.wasm" --max-brotli 10
if grep -q '^FAIL relaxed-simd' "$T_WORK/relaxed SIMD module over a 10-byte budget names both.out"; then
  t_row "$N" "every failing check is reported (relaxed-simd + size)" PASS ""
else
  t_row "$N" "every failing check is reported (relaxed-simd + size)" FAIL "$(cat "$T_WORK/relaxed SIMD module over a 10-byte budget names both.out")"
fi

# Usage errors exit 2.
for args in "" "--webgpu" "$T_WORK/good.wasm --max-brotli x" "$T_WORK/good.wasm --bogus" "$T_WORK/missing.wasm"; do
  # shellcheck disable=SC2086  # word splitting of the argument list is intended
  sh "$CM" $args > /dev/null 2>&1
  rc=$?
  if [ "$rc" = 2 ]; then t_row "$N" "usage error exits 2: '$args'" PASS ""; else t_row "$N" "usage error exits 2: '$args'" FAIL "rc=$rc"; fi
done
t_finish
