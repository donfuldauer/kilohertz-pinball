#!/bin/sh
# Rebuilds rules.wasm from parity_guest/ (needs `rustup target add
# wasm32-unknown-unknown`); tests/wasm_parity.rs runs this script and
# compares the bytes when the target is installed. The bytes must not depend
# on where the repository is checked out or on the cargo target dir (#578).
# Remapping paths alone is not enough: the rules crate is its own workspace
# root and the guest SDK (crates/pin_script/guest-sdk) lies outside it, so
# cargo hashes the SDK's
# absolute path into `-C metadata`, which changes symbol hashes and so the
# module layout. The build therefore runs on a staged copy, made fresh for
# each run under the target dir (mktemp, removed on exit, so a target dir can
# be shared between builds):
#   <stage>/            the crate's src/ and Cargo.lock, and its Cargo.toml
#                       with pin_guest_sdk rewritten to path = "guest-sdk"
#   <stage>/guest-sdk/  the SDK's Cargo.toml and src/
# The SDK then lies inside the workspace root, so cargo hashes its relative
# path, and both stage paths are remapped out of the module. CI
# (.github/workflows/rules-wasm.yml) builds from two checkouts at paths of
# different lengths and cmp's both builds with the committed rules.wasm:
#   rebuild.sh             writes rules.wasm (next to this script)
#   rebuild.sh <out.wasm>  writes <out.wasm> instead
set -eu
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
crate="$here/parity_guest"
sdk=$(CDPATH='' cd -- "$here/../../../guest-sdk" && pwd)
out="${1:-$here/rules.wasm}"
target="${CARGO_TARGET_DIR:-$here/parity_guest/target}"
mkdir -p -- "$target"
target=$(CDPATH='' cd -- "$target" && pwd)
stage=$(mktemp -d "$target/stage.XXXXXX")
trap 'rm -rf -- "$stage"' EXIT
trap 'exit 1' HUP INT TERM
mkdir -- "$stage/guest-sdk"
cp -R -- "$crate/src" "$crate/Cargo.lock" "$stage/"
cp -R -- "$sdk/src" "$sdk/Cargo.toml" "$stage/guest-sdk/"
sed 's#^pin_guest_sdk = { path = "[^"]*" }$#pin_guest_sdk = { path = "guest-sdk" }#' \
  "$crate/Cargo.toml" > "$stage/Cargo.toml"
if ! grep -qx 'pin_guest_sdk = { path = "guest-sdk" }' "$stage/Cargo.toml" \
  || grep -q 'path = "\.\./' "$stage/Cargo.toml"; then
  echo "rebuild.sh: could not point pin_guest_sdk at the staged SDK in $crate/Cargo.toml" >&2
  exit 1
fi
# Flags separated by 0x1f, so checkout paths with spaces stay one argument.
# The SDK remap comes last: when several prefixes match, the last one wins.
unset RUSTFLAGS
CARGO_ENCODED_RUSTFLAGS=$(printf '%s\037%s' \
  "--remap-path-prefix=$stage=/parity_guest" \
  "--remap-path-prefix=$stage/guest-sdk=/pin_guest_sdk") \
  cargo build --release --offline --locked --target wasm32-unknown-unknown \
  --manifest-path "$stage/Cargo.toml" --target-dir "$target"
cp "$target/wasm32-unknown-unknown/release/parity_rules.wasm" "$out"
