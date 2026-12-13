#!/bin/sh
# Shared source builder. A game may supply its own rules and trim.
set -eu
if [ "$#" -ne 4 ]; then
    echo "usage: $0 source out title palette" >&2
    exit 2
fi
src=$(cd "$1" && pwd)
kit=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$2"
out=$(cd "$2" && pwd)
title=$3
palette=$4
cd "$kit/../.."
generate() {
    if [ -n "${PIN_TABLEGEN:-}" ]; then "$PIN_TABLEGEN" "$@"
    else cargo run --locked --offline -q -p pin_tablegen -- "$@"
    fi
}
assets() {
    if [ -n "${PIN_ASSETGEN:-}" ]; then "$PIN_ASSETGEN" "$@"
    else cargo run --locked --offline -q -p pin_assetgen -- "$@"
    fi
}
table="$src/table.toml"
if [ -f "$src/geometry.toml" ]; then
    table="$out/.source.toml"
    trap 'rm -f "$out/.source.toml"' EXIT
    cat "$src/table.toml" "$src/geometry.toml" > "$table"
fi
generate "$src/layout.toml" --table "$table" --out "$out" --playfield-art
mkdir -p "$out/display"
cp "$src"/display/*.toml "$out/display/"
if [ -f "$src/motors.toml" ]; then cp "$src/motors.toml" "$out/"; fi
for name in cabinet.toml glass.toml backglass.toml layout.toml; do
    file="$src/$name"
    if [ ! -f "$file" ]; then file="$kit/common/$name"; fi
    cp "$file" "$out/"
done
if [ -f "$src/rules.lua" ]; then
    cp "$src/rules.lua" "$src/rules.wasm" "$out/"
else
    cat "$src/game.lua" "$kit/common/rules.lua" > "$out/rules.lua"
    target=${CARGO_TARGET_DIR:-"$kit/rules-wasm/target"}
    cargo build --locked --offline --release --target wasm32-unknown-unknown \
        --manifest-path "$kit/rules-wasm/Cargo.toml" --target-dir "$target"
    cp "$target/wasm32-unknown-unknown/release/generation_rules.wasm" "$out/rules.wasm"
fi
assets --title "$title" --palette "$palette" --out "$out" --layout "$src/layout.toml" --table "$table"
generate validate "$out"
