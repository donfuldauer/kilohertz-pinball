#!/bin/sh
# Rebuilds tables/generations/deep_current/rules.wasm from this crate (needs `rustup target add
# wasm32-unknown-unknown`). Paths are remapped so the bytes do not depend on
# where the repository is checked out (the model is
# crates/pin_script/tests/fixtures/wasm/rebuild.sh). CI
# (.github/workflows/rules-wasm.yml) builds into a scratch file and cmp's it
# with the committed rules.wasm:
#   rebuild.sh             writes ../rules.wasm
#   rebuild.sh <out.wasm>  writes <out.wasm> instead
set -eu
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && { pwd -W 2>/dev/null || pwd; })
sdk=$(CDPATH='' cd -- "$here/../../../../crates/pin_script/guest-sdk" && { pwd -W 2>/dev/null || pwd; })
out="${1:-$here/../rules.wasm}"
target="${CARGO_TARGET_DIR:-$here/target}"
# `pwd -W` gives the D:/... form under Git Bash (plain `pwd` elsewhere), so the
# remaps match; the file-level remaps keep the embedded panic-location paths
# on forward slashes on every host.
# Flags separated by 0x1f, so checkout paths with spaces stay one argument.
unset RUSTFLAGS
CARGO_ENCODED_RUSTFLAGS=$(printf '%s\037%s\037%s\037%s' \
  "--remap-path-prefix=$sdk=/pin_guest_sdk" \
  "--remap-path-prefix=$here=/deep_current_rules" \
  "--remap-path-prefix=$sdk/src/lib.rs=/pin_guest_sdk/src/lib.rs" \
  "--remap-path-prefix=src/lib.rs=src/lib.rs") \
  cargo build --release --offline --locked --target wasm32-unknown-unknown \
  --manifest-path "$here/Cargo.toml" --target-dir "$target"
cp "$target/wasm32-unknown-unknown/release/deep_current_rules.wasm" "$out"
