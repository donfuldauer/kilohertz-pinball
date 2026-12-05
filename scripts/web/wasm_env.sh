#!/bin/sh
# shellcheck shell=sh
# The exact build environment of the browser engine module (#178 KP-084; D43, REQ-WEB-011,
# REQ-WEB-026, design W20; build recipe step 3). Sourced by build_web.sh after lib.sh and
# <tools>/tools.env; never executed. The flags live here, not in a .cargo/config.toml, so native
# builds and the byte-compared tables/*/rules-wasm rebuilds are unaffected.
#
# Inputs:  KHZ_WASI_SDK   wasi-sdk 32.0 root (tools.env)
#          KHZ_WEB_REPO   physical path of the workspace root
#          KHZ_WEB_REMAP  1 (default): map host paths to fixed spellings; 0: no remap prefixes
#                         (`build_web.sh --no-remap`)
#          CARGO_HOME, CARGO_TARGET_DIR (defaults $HOME/.cargo, $KHZ_WEB_REPO/target)
# Outputs: the exported variables below, and KHZ_ENV_UNSET: the hyphenated names build_web.sh
#          removes with `env -u` (a POSIX shell cannot unset them).

[ -n "${KHZ_WASI_SDK:-}" ] || khz_die "KHZ_WASI_SDK not set (run fetch_tools.sh, then source tools.env)"
[ -n "${KHZ_WEB_REPO:-}" ] || khz_die "KHZ_WEB_REPO not set"

# 1. Host settings that would reach the wasm32 clang or rustc. cc-rs appends CFLAGS, TARGET_CFLAGS
#    and the target-specific CFLAGS together; clang reads CPATH, C_INCLUDE_PATH, ... and
#    CCC_OVERRIDE_OPTIONS; RUSTFLAGS and friends would replace CARGO_ENCODED_RUSTFLAGS' effect.
#    A Homebrew-style CFLAGS=-I/opt/homebrew/include would otherwise change the Lua objects.
for khz_v in CFLAGS CXXFLAGS CPPFLAGS TARGET_CFLAGS TARGET_CXXFLAGS TARGET_CPPFLAGS ARFLAGS \
  TARGET_ARFLAGS CFLAGS_wasm32_unknown_unknown CXXFLAGS_wasm32_unknown_unknown \
  ARFLAGS_wasm32_unknown_unknown CC_wasm32_unknown_unknown AR_wasm32_unknown_unknown TARGET_CC \
  TARGET_AR CPATH C_INCLUDE_PATH CPLUS_INCLUDE_PATH OBJC_INCLUDE_PATH OBJCPLUS_INCLUDE_PATH \
  CCC_OVERRIDE_OPTIONS COMPILER_PATH CRATE_CC_NO_DEFAULTS CC_SHELL_ESCAPED_FLAGS \
  CC_FORCE_DISABLE RUSTFLAGS CARGO_BUILD_RUSTFLAGS CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS \
  CARGO_ENCODED_RUSTFLAGS CARGO_BUILD_TARGET CARGO_PROFILE_RELEASE_BUILD_OVERRIDE_DEBUG \
  CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS \
  CARGO_PROFILE_RELEASE_OVERFLOW_CHECKS CARGO_PROFILE_RELEASE_RPATH; do
  unset "$khz_v"
done
# shellcheck disable=SC2034  # read by build_web.sh after sourcing
KHZ_ENV_UNSET="CC_wasm32-unknown-unknown AR_wasm32-unknown-unknown CFLAGS_wasm32-unknown-unknown CXXFLAGS_wasm32-unknown-unknown ARFLAGS_wasm32-unknown-unknown"

# 2. The vendored Lua's C (KHZ 29): wasi-sdk 32 clang and llvm-ar, the wasi-libc sysroot, legacy
#    Wasm exception handling for setjmp/longjmp, Lua math through Rust libm (KHZ 32; until W09
#    makes it unconditional).
export CC_wasm32_unknown_unknown="$KHZ_WASI_SDK/bin/clang"
export AR_wasm32_unknown_unknown="$KHZ_WASI_SDK/bin/llvm-ar"
export KHZ_WASI_SYSROOT="$KHZ_WASI_SDK/share/wasi-sysroot"
export KHZ_WASM_LEGACY_EH=true
export KHZ_LUA_MATH=1

# 3. Profile: opt-level 3, one codegen unit, panic=abort, no debug info. LTO is declared off:
#    cargo ignores it for a [cdylib, rlib] crate, and a real fat-LTO build was larger after -Oz.
#    STRIP=false as in the spikes' builds (wasm-bindgen and wasm-opt --strip-debug strip later).
export CARGO_PROFILE_RELEASE_OPT_LEVEL=3
export CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1
export CARGO_PROFILE_RELEASE_LTO=false
export CARGO_PROFILE_RELEASE_PANIC=abort
export CARGO_PROFILE_RELEASE_DEBUG=false
export CARGO_PROFILE_RELEASE_STRIP=false

# 4. Target rustflags: +simd128 (glam's SSE2-equivalent paths, exact native parity) and a 4 MiB
#    shadow stack (the Lua C stack), as CARGO_ENCODED_RUSTFLAGS (0x1f-separated) so paths with
#    spaces survive. With --target given, cargo applies them to the wasm32 units only.
khz_us=$(printf '\037')
khz_rf="-C${khz_us}target-feature=+simd128${khz_us}-C${khz_us}link-arg=-zstack-size=4194304"

# 5. Host-path remap: the module embeds panic-location paths of registry crates
#    ($CARGO_HOME/registry/src/...), so without it the bytes depend on the user's home directory.
#    rustc lets a later --remap-path-prefix win, so the more specific prefixes come later. Each
#    prefix is added in the given and in the physical (pwd -P) spelling when they differ (macOS
#    /tmp = /private/tmp).
if [ "${KHZ_WEB_REMAP:-1}" = 1 ]; then
  khz_ch=${CARGO_HOME:-$HOME/.cargo}
  khz_td=${CARGO_TARGET_DIR:-$KHZ_WEB_REPO/target}
  khz_sysroot=$(rustc --print sysroot) || khz_die "rustc --print sysroot failed"
  khz_commit=$(rustc -vV | sed -n 's/^commit-hash: //p')
  [ -n "$khz_commit" ] || khz_die "rustc -vV prints no commit-hash"
  khz_cf=""
  # khz_map FROM TO C: add FROM=TO (and its physical spelling) to the rustflags, and when C is 1
  # to the C flags as quoted -ffile-prefix-map flags (CC_SHELL_ESCAPED_FLAGS=1).
  khz_map() {
    khz_from=$1
    khz_p=""
    if [ -d "$khz_from" ]; then
      khz_p=$(khz_abs_dir "$khz_from") || khz_p=""
      [ "$khz_p" != "$khz_from" ] || khz_p=""
    fi
    for khz_f in "$khz_from" ${khz_p:+"$khz_p"}; do
      khz_rf="$khz_rf${khz_us}--remap-path-prefix=$khz_f=$2"
      if [ "$3" = 1 ]; then
        khz_cf="$khz_cf${khz_cf:+ }$(khz_shquote "-ffile-prefix-map=$khz_f=$2")"
      fi
    done
  }
  khz_map "$khz_sysroot/lib/rustlib/src/rust" "/rustc/$khz_commit" 0
  khz_map "$KHZ_WEB_REPO" /khz 1
  khz_map "$khz_td" /khz/target 1
  khz_map "$khz_ch" /cargo 1
  export CC_SHELL_ESCAPED_FLAGS=1
  export CFLAGS_wasm32_unknown_unknown="$khz_cf"
fi
export CARGO_ENCODED_RUSTFLAGS="$khz_rf"
