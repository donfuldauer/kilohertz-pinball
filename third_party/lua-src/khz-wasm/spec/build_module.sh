#!/usr/bin/env bash
# KP-072 (#166): builds the audit module, a scratch wasm32-unknown-unknown
# cdylib that links pin_script (--no-default-features --features lua, so the
# vendored Lua VM) and runs one tick of a trivial script. Shared by
# audit_module.sh and order_independence.sh. Prints the module path on the last
# line of stdout (build output goes to stderr).
#
# usage: build_module.sh <lua-src dir> <crate dir> <target dir> [<remap root>]
#   <lua-src dir>  the lua-src tree the scratch crate patches in (normally
#                  <repo>/third_party/lua-src)
#   <crate dir>    where the scratch crate is generated (outside the repo)
#   <target dir>   CARGO_TARGET_DIR of the build
#   <remap root>   optional: a prefix remapped to /khz in rustc
#                  (--remap-path-prefix through the rustc_remap.sh wrapper) and
#                  in clang (-ffile-prefix-map via CFLAGS_wasm32_unknown_unknown)
# env: WASI_SDK (required), KHZ_WASI_SYSROOT (default $WASI_SDK/share/wasi-sysroot),
#      KHZ_WASM_LEGACY_EH (passed through; unset = the build script's default),
#      CARGO_BUILD_JOBS (optional).
set -euo pipefail

[ $# -ge 3 ] || { echo "usage: $0 <lua-src> <crate dir> <target dir> [<remap root>]" >&2; exit 2; }
LUA_SRC=$(cd "$1" && pwd)
CRATE=$2
TGT=$3
REMAP=${4:-}
HERE=$(cd "$(dirname "$0")" && pwd)
REPO=$(cd "$HERE/../../../.." && pwd)
: "${WASI_SDK:?set WASI_SDK to the wasi-sdk 32 install}"
export KHZ_WASI_SYSROOT=${KHZ_WASI_SYSROOT:-$WASI_SDK/share/wasi-sysroot}
export CC_wasm32_unknown_unknown=$WASI_SDK/bin/clang
export AR_wasm32_unknown_unknown=$WASI_SDK/bin/llvm-ar

mkdir -p "$CRATE/src"
CRATE=$(cd "$CRATE" && pwd)
EXCLUDE=""
case "$REPO/" in "$CRATE/"*) EXCLUDE="\"${REPO#"$CRATE/"}\"" ;; esac
# The scratch crate mirrors the root Cargo.toml's [patch.crates-io] (lua-src
# replaced by the tree under test) and its pins (the repo's Cargo.lock).
cat > "$CRATE/Cargo.toml" <<TOML
[package]
name = "khz_audit_module"
version = "0.0.0"
edition = "2024"
publish = false

[lib]
crate-type = ["cdylib"]
path = "src/lib.rs"

[dependencies]
pin_core = { path = "$REPO/crates/pin_core" }
pin_script = { path = "$REPO/crates/pin_script", default-features = false, features = ["lua"] }

# Not a member of any enclosing workspace; a repository below the crate
# (order_independence.sh) keeps its own workspace.
[workspace]
exclude = [$EXCLUDE]

[patch.crates-io]
lua-src = { path = "$LUA_SRC" }
lewton = { path = "$REPO/third_party/lewton" }
sdl3-sys = { path = "$REPO/third_party/sdl3-sys" }
TOML
cp "$REPO/Cargo.lock" "$CRATE/Cargo.lock"
cat > "$CRATE/src/lib.rs" <<'RS'
//! Scratch audit module (KP-072): links the Lua VM and runs one tick.
use pin_core::{HostCommandQueue, HostCtx, HostView, Pcg32, SeedableRng, TableScriptBackend};
use pin_script::NameTables;
use pin_script::lua::{LuaConfig, LuaScriptBackend};

const SRC: &[u8] = b"local n = 0
function on_tick()
  n = n + 1
  local ok = pcall(error, string.format('tick %d', n))
  if not ok then pinball.show_scene(7) end
end";

/// Runs one tick; returns the number of scenes shown (1), or -1 when the
/// script does not load and -2 when it faulted.
#[unsafe(no_mangle)]
pub extern "C" fn khz_audit_tick() -> i32 {
    let Ok(mut b) = LuaScriptBackend::new(SRC, &NameTables::default(), LuaConfig::engine()) else {
        return -1;
    };
    let view = HostView::default();
    let mut rng = Pcg32::seed_from_u64(1);
    let mut cmd = HostCommandQueue::default();
    b.on_tick(&mut HostCtx { view: &view, rng: &mut rng, cmd: &mut cmd });
    if b.is_faulted() {
        return -2;
    }
    cmd.display_scenes.len() as i32
}
RS

RF="-C target-feature=+simd128 -C link-arg=-zstack-size=4194304"
if [ -n "$REMAP" ]; then
  # rustc: through a wrapper (rustc_remap.sh), so the remap flag stays out of
  # cargo's -C metadata hash; set KHZ_RUSTC_WRAPPER to a wrapper path that is
  # the same for every build being compared.
  export RUSTC_WRAPPER=${KHZ_RUSTC_WRAPPER:-$HERE/rustc_remap.sh}
  export KHZ_REMAP_ROOT=$REMAP
  export CFLAGS_wasm32_unknown_unknown="-ffile-prefix-map=$REMAP=/khz"
fi
(
  cd "$CRATE"
  CARGO_TARGET_DIR="$TGT" RUSTFLAGS="$RF" env -u CARGO_ENCODED_RUSTFLAGS \
    cargo build --release --target wasm32-unknown-unknown >&2
)
W="$TGT/wasm32-unknown-unknown/release/khz_audit_module.wasm"
[ -f "$W" ] || { echo "module not built: $W" >&2; exit 1; }
echo "$W"
