#!/bin/sh
# Rebuilds tables/generations/deep_current/rules.wasm from this crate (needs `rustup target add
# wasm32-unknown-unknown`). The bytes do not depend on the host OS or on where
# the repository is checked out (the model is
# crates/pin_script/tests/fixtures/wasm/rebuild.sh). CI
# (.github/workflows/rules-wasm.yml) builds into a scratch file and cmp's it
# with the committed rules.wasm:
#   rebuild.sh             writes ../rules.wasm
#   rebuild.sh <out.wasm>  writes <out.wasm> instead
#
# Why it builds from a staged copy: cargo hashes the absolute path of a path
# dependency that lies outside the crate's workspace into the crate metadata,
# and that hash feeds the symbol names, which in turn change the code layout.
# Building a copy of the crate with the guest SDK at `vendor` inside it makes
# the hash a function of the relative path only, so every checkout directory
# and every OS produces the same bytes.
set -eu
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && { pwd -W 2>/dev/null || pwd; })
sdk=$(CDPATH='' cd -- "$here/../../../../crates/pin_script/guest-sdk" && pwd)
out="${1:-$here/../rules.wasm}"
target="${CARGO_TARGET_DIR:-$here/target}"
stage="$target/rules-stage"
rm -rf "$stage"
mkdir -p "$stage/vendor"
cp "$here/Cargo.toml" "$here/Cargo.lock" "$stage/"
cp -R "$here/src" "$stage/src"
cp -R "$sdk/Cargo.toml" "$sdk/src" "$stage/vendor/"
sed 's|path = "[^"]*guest-sdk"|path = "vendor"|' "$here/Cargo.toml" > "$stage/Cargo.toml"
# The remaps keep the embedded panic-location paths identical on every host:
# cargo passes the crate sources as the relative paths src/lib.rs and
# vendor/src/lib.rs. Flags are separated by 0x1f, so paths with spaces stay one
# argument. The two vendor file-level remaps keep one separator style (Windows
# rustc would otherwise write vendor\src\lib.rs). MSYS path conversion is switched off so Git Bash leaves the "/name"
# remap targets alone.
unset RUSTFLAGS
CARGO_ENCODED_RUSTFLAGS=$(printf '%s\037%s\037%s\037%s\037%s\037%s' \
  "--remap-path-prefix=vendor=/pin_guest_sdk" \
  "--remap-path-prefix=src/lib.rs=src/lib.rs" \
  "--remap-path-prefix=$stage/vendor=/pin_guest_sdk" \
  "--remap-path-prefix=$stage=/deep_current_rules" \
  "--remap-path-prefix=vendor/src/lib.rs=/pin_guest_sdk/src/lib.rs" \
  '--remap-path-prefix=vendor\src\lib.rs=/pin_guest_sdk/src/lib.rs') \
  MSYS_NO_PATHCONV=1 MSYS2_ENV_CONV_EXCL=CARGO_ENCODED_RUSTFLAGS cargo build --release --offline --locked --target wasm32-unknown-unknown \
  --manifest-path "$stage/Cargo.toml" --target-dir "$target"
cp "$target/wasm32-unknown-unknown/release/deep_current_rules.wasm" "$out"
