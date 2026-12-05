#!/usr/bin/env bash
# #177 KP-083 stop-gap build helper (W20 replaces it with scripts/web/):
# builds the pin_web engine module for wasm32-unknown-unknown and runs
# wasm-bindgen --target web, so the Node checks (parity_node.mjs,
# probes_node.mjs) can load it with initSync.
#
# usage: crates/pin_web/node/build_for_node.sh <pkg_out_dir>
# env:   WASI_SDK          wasi-sdk 32.0 install (required unless
#                          KHZ_WASI_SYSROOT and CC_/AR_wasm32_unknown_unknown
#                          are set): the vendored Lua (KHZ 29) is compiled
#                          with its clang against its wasi-libc sysroot
#                          (third_party/lua-src/KHZ_PATCHES.md row 29).
#        CARGO_TARGET_DIR  as usual (default <repo>/target).
# needs: rustup target wasm32-unknown-unknown, wasm-bindgen-cli 0.2.130
#        (the exact version of the wasm-bindgen crate pin).
# Writes <pkg_out_dir>/pin_web.js and <pkg_out_dir>/pin_web_bg.wasm.
set -euo pipefail
[ $# -eq 1 ] || { echo "usage: $0 <pkg_out_dir>" >&2; exit 2; }
OUT=$1
HERE=$(CDPATH='' cd -- "$(dirname "$0")" && pwd)
REPO=$(CDPATH='' cd -- "$HERE/../../.." && pwd)
if [ -z "${KHZ_WASI_SYSROOT:-}" ] || [ -z "${CC_wasm32_unknown_unknown:-}" ]; then
  : "${WASI_SDK:?set WASI_SDK to the wasi-sdk 32.0 install (or KHZ_WASI_SYSROOT and CC_/AR_wasm32_unknown_unknown)}"
  export KHZ_WASI_SYSROOT=${KHZ_WASI_SYSROOT:-$WASI_SDK/share/wasi-sysroot}
  export CC_wasm32_unknown_unknown=${CC_wasm32_unknown_unknown:-$WASI_SDK/bin/clang}
  export AR_wasm32_unknown_unknown=${AR_wasm32_unknown_unknown:-$WASI_SDK/bin/llvm-ar}
fi
want=0.2.130
have=$(wasm-bindgen --version | awk '{print $2}')
[ "$have" = "$want" ] || { echo "wasm-bindgen $have found, $want needed (cargo install wasm-bindgen-cli --version =$want --locked)" >&2; exit 1; }
# simd128 and a 4 MiB shadow stack (the Lua VM's C stack lives there), as
# CARGO_ENCODED_RUSTFLAGS (0x1f-separated), applied to the wasm32 target
# only (build scripts are host builds under --target).
CARGO_ENCODED_RUSTFLAGS=$(printf '%s\037%s' '-Ctarget-feature=+simd128' '-Clink-arg=-zstack-size=4194304')
export CARGO_ENCODED_RUSTFLAGS
cd "$REPO"
cargo build -p pin_web --release --target wasm32-unknown-unknown --features lua,wasmi
TGT=${CARGO_TARGET_DIR:-$REPO/target}
mkdir -p "$OUT"
wasm-bindgen --target web --out-dir "$OUT" "$TGT/wasm32-unknown-unknown/release/pin_web.wasm"
echo "pin_web module: $OUT/pin_web.js $OUT/pin_web_bg.wasm"
