#!/usr/bin/env bash
# KP-072 (#166) module audit, REQ-WEB-011: builds the scratch audit module
# (build_module.sh: pin_script --no-default-features --features lua for
# wasm32-unknown-unknown, release, +simd128, 4 MiB stack), then checks it with
# audit_wasm.rs (wasmparser 0.261.0): every import listed, 0 from `env`, 0 from
# `wasi*`, any other import a violation unless justified; at least one legacy
# `try`, no `try_table`/`throw_ref`, no relaxed-SIMD operator, validates with
# the pinned feature list. Then instantiates it under Node with an empty import
# object and runs one tick. Prints sha256 and size. Exit 0 only if all pass.
#
# usage: audit_module.sh [--wasm <module.wasm>]
#   --wasm   audit an existing module instead of building one (no Node tick)
# env: WASI_SDK (required to build), KHZ_WASI_SYSROOT (default
#      $WASI_SDK/share/wasi-sysroot), KHZ_SPEC_SCRATCH (scratch dir, default
#      ${CARGO_TARGET_DIR:-<repo>/target}/khz072_spec), NODE (default node),
#      KHZ_WASM_LEGACY_EH (passed through to the Lua build).
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
REPO=$(cd "$HERE/../../../.." && pwd)
SCRATCH=${KHZ_SPEC_SCRATCH:-${CARGO_TARGET_DIR:-$REPO/target}/khz072_spec}
NODE=${NODE:-node}
mkdir -p "$SCRATCH"

W=""
if [ "${1:-}" = "--wasm" ]; then
  [ -n "${2:-}" ] || { echo "usage: $0 [--wasm <module.wasm>]" >&2; exit 2; }
  W=$2
elif [ $# -ne 0 ]; then
  echo "usage: $0 [--wasm <module.wasm>]" >&2; exit 2
fi

# The checker: a scratch native binary on the workspace's wasmparser pin.
TOOL=$SCRATCH/audit_tool
mkdir -p "$TOOL"
cat > "$TOOL/Cargo.toml" <<TOML
[package]
name = "khz_audit_wasm"
version = "0.0.0"
edition = "2024"
publish = false

[[bin]]
name = "audit_wasm"
path = "$HERE/audit_wasm.rs"

[dependencies]
wasmparser = "=0.261.0"

[workspace]
TOML
cp "$REPO/Cargo.lock" "$TOOL/Cargo.lock"
echo "== building the checker (wasmparser 0.261.0)"
(cd "$TOOL" && env -u RUSTFLAGS -u CARGO_ENCODED_RUSTFLAGS CARGO_TARGET_DIR="$TOOL/target" \
  cargo build --release -q)
CHECK=$TOOL/target/release/audit_wasm

RUN_TICK=0
if [ -z "$W" ]; then
  echo "== building the audit module (KHZ_WASM_LEGACY_EH=${KHZ_WASM_LEGACY_EH-<unset: build default>})"
  if ! W=$("$HERE/build_module.sh" "$REPO/third_party/lua-src" "$SCRATCH/audit_crate" "$SCRATCH/audit_target" | tail -1); then
    echo "AUDIT_MODULE: FAIL (the module does not build)"; exit 1
  fi
  RUN_TICK=1
fi

echo "== module: $W"
echo "sha256: $(sha256sum "$W" | cut -d' ' -f1)"
echo "size: $(stat -c %s "$W") bytes"
echo "== audit (REQ-WEB-011)"
# The scratch crate uses no wasm-bindgen and no extern block, so it adds no
# import of its own: no --allow-import is passed and every import is a
# violation.
status=0
"$CHECK" "$W" || status=1

if [ "$RUN_TICK" = 1 ]; then
  echo "== one tick under Node with an empty import object"
  if "$NODE" --no-warnings -e '
    const fs = require("node:fs");
    const m = new WebAssembly.Module(fs.readFileSync(process.argv[1]));
    const i = new WebAssembly.Instance(m, {});
    const r = i.exports.khz_audit_tick();
    console.log("khz_audit_tick() = " + r);
    process.exit(r === 1 ? 0 : 1);' "$W"; then
    echo "tick: ok"
  else
    echo "tick: FAILED (expected khz_audit_tick() = 1)"; status=1
  fi
fi

if [ "$status" = 0 ]; then echo "AUDIT_MODULE: PASS"; else echo "AUDIT_MODULE: FAIL"; fi
exit "$status"
