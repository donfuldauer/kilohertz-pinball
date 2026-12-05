#!/bin/sh
# #178 KP-084 AC4 (REQ-WEB-011, REQ-WEB-026): wasm_env.sh with Homebrew-style host values.
# Every host setting of the removal list (CFLAGS, TARGET_CFLAGS, CPATH, C_INCLUDE_PATH,
# CCC_OVERRIDE_OPTIONS, RUSTFLAGS, ... set to -I/opt/homebrew/include / -L/opt/homebrew/lib junk)
# is gone after sourcing, the hyphenated CC_/CFLAGS_/AR_wasm32-unknown-unknown are removed by the
# `env -u` list, and the exact ordered CARGO_ENCODED_RUSTFLAGS (0x1f-separated),
# CC_SHELL_ESCAPED_FLAGS=1, CFLAGS_wasm32_unknown_unknown, CARGO_PROFILE_RELEASE_* and KHZ_*
# values are set, with paths containing spaces and a symlinked CARGO_HOME (physical spelling
# added). --no-remap (KHZ_WEB_REMAP=0) gives exactly the two -C flags and no C prefix maps.
# Needs: rustc (for the sysroot and commit hash).
set -u
# shellcheck source=/dev/null  # sibling common.sh, checked as its own file
. "$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)/common.sh"
N=ac4-wasm-env

REMOVED="CFLAGS CXXFLAGS CPPFLAGS TARGET_CFLAGS TARGET_CXXFLAGS ARFLAGS CPATH C_INCLUDE_PATH CPLUS_INCLUDE_PATH OBJC_INCLUDE_PATH CCC_OVERRIDE_OPTIONS COMPILER_PATH CRATE_CC_NO_DEFAULTS RUSTFLAGS CARGO_BUILD_RUSTFLAGS CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS"
HYPHENATED="CC_wasm32-unknown-unknown AR_wasm32-unknown-unknown CFLAGS_wasm32-unknown-unknown"
repo="$T_WORK/repo with space"
sdk="$T_WORK/wasi sdk"
ch_real="$T_WORK/real cargo home"
ch="$T_WORK/cargo home link"
td="$T_WORK/target dir"
mkdir -p "$repo" "$sdk" "$ch_real" "$td"
ln -s "$ch_real" "$ch"
sysroot=$(rustc --print sysroot)
commit=$(rustc -vV | sed -n 's/^commit-hash: //p')

# probe REMAP OUTFILE: source lib.sh + wasm_env.sh under Homebrew-style junk, then print the
# environment, the rustflags one per line, and the cc-rs view of the C flags.
probe() {
  # shellcheck disable=SC2016  # the single-quoted code is for the child sh -c, expanded there
  env "CFLAGS=-I/opt/homebrew/include" "CXXFLAGS=-I/opt/homebrew/include" "CPPFLAGS=-I/opt/homebrew/include" \
    "TARGET_CFLAGS=-I/opt/homebrew/include -O0" "TARGET_CXXFLAGS=-I/opt/homebrew/include" "ARFLAGS=crs" \
    "CPATH=/opt/homebrew/include" "C_INCLUDE_PATH=/opt/homebrew/include" "CPLUS_INCLUDE_PATH=/opt/homebrew/include" \
    "OBJC_INCLUDE_PATH=/opt/homebrew/include" "CCC_OVERRIDE_OPTIONS=+-I/opt/homebrew/include" \
    "COMPILER_PATH=/opt/homebrew/bin" "CRATE_CC_NO_DEFAULTS=1" "RUSTFLAGS=-L/opt/homebrew/lib" \
    "CARGO_BUILD_RUSTFLAGS=-L/opt/homebrew/lib" "CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS=-L/opt/homebrew/lib" \
    "CARGO_ENCODED_RUSTFLAGS=-L/opt/homebrew/lib" "CC_SHELL_ESCAPED_FLAGS=0" \
    "CFLAGS_wasm32_unknown_unknown=-I/opt/homebrew/include" "CC_wasm32-unknown-unknown=/opt/homebrew/bin/clang" \
    "AR_wasm32-unknown-unknown=/opt/homebrew/bin/ar" "CFLAGS_wasm32-unknown-unknown=-I/opt/homebrew/include" \
    "CARGO_HOME=$ch" "CARGO_TARGET_DIR=$td" "KHZ_WASI_SDK=$sdk" "KHZ_WEB_REPO=$repo" "KHZ_WEB_REMAP=$1" \
    "KHZ_WEB_LIB=$T_WEB/lib.sh" "KHZ_WEB_ENV=$T_WEB/wasm_env.sh" \
    sh -c '
      . "$KHZ_WEB_LIB"; . "$KHZ_WEB_ENV"
      u=""; for v in $KHZ_ENV_UNSET; do u="$u -u $v"; done
      echo "== env"; env $u | LC_ALL=C sort
      echo "== rustflags"; printf "%s" "$CARGO_ENCODED_RUSTFLAGS" | tr "\037" "\n"; echo
      echo "== cflags words"; eval "set -- ${CFLAGS_wasm32_unknown_unknown:-}"; for w in "$@"; do printf "<%s>\n" "$w"; done
      echo "== unset list"; echo "$KHZ_ENV_UNSET"
    ' > "$2" 2>&1
}

probe 1 "$T_WORK/remap.txt" || t_row "$N" "source lib.sh + wasm_env.sh (remap)" FAIL "$(tail -n 2 "$T_WORK/remap.txt")"
probe 0 "$T_WORK/plain.txt" || t_row "$N" "source lib.sh + wasm_env.sh (--no-remap)" FAIL "$(tail -n 2 "$T_WORK/plain.txt")"
envpart() { sed -n '/^== env$/,/^== rustflags$/p' "$1"; }

for mode in remap plain; do
  left=""
  for v in $REMOVED $HYPHENATED; do
    if envpart "$T_WORK/$mode.txt" | grep -q "^$v="; then left="$left $v"; fi
  done
  junk=$(envpart "$T_WORK/$mode.txt" | grep -c 'homebrew' || true)
  if [ -z "$left" ] && [ "$junk" = 0 ]; then
    t_row "$N" "$mode: Homebrew-style CFLAGS, TARGET_CFLAGS, CPATH, C_INCLUDE_PATH, CCC_OVERRIDE_OPTIONS, RUSTFLAGS (+ the rest of the removal list, hyphenated names via env -u) removed" PASS "$(echo "$REMOVED $HYPHENATED" | wc -w | tr -d ' ') names checked; no /opt/homebrew value left"
  else
    t_row "$N" "$mode: host settings removed" FAIL "left:$left; homebrew lines: $junk"
  fi
done

# Exact rustflags, in order.
{
  printf '%s\n' -C target-feature=+simd128 -C link-arg=-zstack-size=4194304
  srcdir=$sysroot/lib/rustlib/src/rust
  printf '%s\n' "--remap-path-prefix=$srcdir=/rustc/$commit"
  if [ -d "$srcdir" ]; then
    p=$(CDPATH='' cd -- "$srcdir" && pwd -P)
    [ "$p" = "$srcdir" ] || printf '%s\n' "--remap-path-prefix=$p=/rustc/$commit"
  fi
  printf '%s\n' "--remap-path-prefix=$repo=/khz" "--remap-path-prefix=$td=/khz/target" \
    "--remap-path-prefix=$ch=/cargo" "--remap-path-prefix=$ch_real=/cargo"
} > "$T_WORK/want_remap.txt"
sed -n '/^== rustflags$/,/^== cflags words$/p' "$T_WORK/remap.txt" | sed '1d;$d' | sed '/^$/d' > "$T_WORK/got_remap.txt"
if cmp -s "$T_WORK/want_remap.txt" "$T_WORK/got_remap.txt"; then
  t_row "$N" "remap: exact ordered CARGO_ENCODED_RUSTFLAGS (0x1f-separated; spaces and the symlinked CARGO_HOME's physical spelling kept)" PASS "$(wc -l < "$T_WORK/got_remap.txt" | tr -d ' ') arguments"
else
  t_row "$N" "remap: exact ordered CARGO_ENCODED_RUSTFLAGS" FAIL "$(diff "$T_WORK/want_remap.txt" "$T_WORK/got_remap.txt" | head -n 6)"
fi
printf '%s\n' -C target-feature=+simd128 -C link-arg=-zstack-size=4194304 > "$T_WORK/want_plain.txt"
sed -n '/^== rustflags$/,/^== cflags words$/p' "$T_WORK/plain.txt" | sed '1d;$d' | sed '/^$/d' > "$T_WORK/got_plain.txt"
if cmp -s "$T_WORK/want_plain.txt" "$T_WORK/got_plain.txt"; then
  t_row "$N" "AC5(i) --no-remap = S9's flags: CARGO_ENCODED_RUSTFLAGS is exactly -C target-feature=+simd128 -C link-arg=-zstack-size=4194304" PASS ""
else
  t_row "$N" "--no-remap: CARGO_ENCODED_RUSTFLAGS" FAIL "$(diff "$T_WORK/want_plain.txt" "$T_WORK/got_plain.txt" | head -n 6)"
fi

# C flags: shell-escaped (cc-rs CC_SHELL_ESCAPED_FLAGS=1), words with spaces intact.
printf '<%s>\n' "-ffile-prefix-map=$repo=/khz" "-ffile-prefix-map=$td=/khz/target" \
  "-ffile-prefix-map=$ch=/cargo" "-ffile-prefix-map=$ch_real=/cargo" > "$T_WORK/want_cflags.txt"
sed -n '/^== cflags words$/,/^== unset list$/p' "$T_WORK/remap.txt" | sed '1d;$d' > "$T_WORK/got_cflags.txt"
if cmp -s "$T_WORK/want_cflags.txt" "$T_WORK/got_cflags.txt" && envpart "$T_WORK/remap.txt" | grep -qx 'CC_SHELL_ESCAPED_FLAGS=1'; then
  t_row "$N" "remap: CC_SHELL_ESCAPED_FLAGS=1 and CFLAGS_wasm32_unknown_unknown = the quoted -ffile-prefix-map flags (paths with spaces)" PASS "4 words"
else
  t_row "$N" "remap: CC_SHELL_ESCAPED_FLAGS / CFLAGS_wasm32_unknown_unknown" FAIL "$(diff "$T_WORK/want_cflags.txt" "$T_WORK/got_cflags.txt" | head -n 4)"
fi
if ! envpart "$T_WORK/plain.txt" | grep -qE '^(CC_SHELL_ESCAPED_FLAGS|CFLAGS_wasm32_unknown_unknown)='; then
  t_row "$N" "--no-remap: no CC_SHELL_ESCAPED_FLAGS, no CFLAGS_wasm32_unknown_unknown" PASS ""
else
  t_row "$N" "--no-remap: no C prefix maps" FAIL "$(envpart "$T_WORK/plain.txt" | grep -E '^(CC_SHELL|CFLAGS_wasm32)')"
fi

# Fixed values (both modes).
for mode in remap plain; do
  miss=""
  for kv in "CARGO_PROFILE_RELEASE_OPT_LEVEL=3" "CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1" "CARGO_PROFILE_RELEASE_LTO=false" \
    "CARGO_PROFILE_RELEASE_PANIC=abort" "CARGO_PROFILE_RELEASE_DEBUG=false" "CARGO_PROFILE_RELEASE_STRIP=false" \
    "KHZ_WASI_SYSROOT=$sdk/share/wasi-sysroot" "KHZ_WASM_LEGACY_EH=true" "KHZ_LUA_MATH=1" \
    "CC_wasm32_unknown_unknown=$sdk/bin/clang" "AR_wasm32_unknown_unknown=$sdk/bin/llvm-ar"; do
    envpart "$T_WORK/$mode.txt" | grep -qxF "$kv" || miss="$miss $kv"
  done
  if [ -z "$miss" ]; then
    t_row "$N" "$mode: CARGO_PROFILE_RELEASE_{OPT_LEVEL=3,CODEGEN_UNITS=1,LTO=false,PANIC=abort,DEBUG=false}, KHZ_WASI_SYSROOT, KHZ_WASM_LEGACY_EH=true, KHZ_LUA_MATH=1, CC_/AR_wasm32_unknown_unknown" PASS "11 values"
  else
    t_row "$N" "$mode: profile, KHZ_* and CC/AR values" FAIL "missing:$miss"
  fi
done
if grep -qx 'CC_wasm32-unknown-unknown AR_wasm32-unknown-unknown CFLAGS_wasm32-unknown-unknown CXXFLAGS_wasm32-unknown-unknown ARFLAGS_wasm32-unknown-unknown' "$T_WORK/remap.txt"; then
  t_row "$N" "KHZ_ENV_UNSET lists the hyphenated CC_/AR_/CFLAGS_wasm32-unknown-unknown for env -u" PASS ""
else
  t_row "$N" "KHZ_ENV_UNSET" FAIL "$(sed -n '/^== unset list$/,$p' "$T_WORK/remap.txt" | tail -n 1)"
fi

# Missing inputs stop with a message.
out=$(env -u KHZ_WASI_SDK "KHZ_WEB_REPO=$repo" sh -c ". '$T_WEB/lib.sh'; . '$T_WEB/wasm_env.sh'; echo reached" 2>&1)
case $out in
  *"KHZ_WASI_SDK not set"*) t_row "$N" "KHZ_WASI_SDK unset: stops with a message" PASS "$out" ;;
  *) t_row "$N" "KHZ_WASI_SDK unset: stops with a message" FAIL "$out" ;;
esac
t_finish
