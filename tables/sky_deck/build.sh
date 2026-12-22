#!/bin/sh
# Builds the Sky Deck table bundle (Subphase 6.2, variant B) into <out_dir>:
#   tables/sky_deck/build.sh <out_dir>
# Run from anywhere inside the repository. Steps: pin_tablegen generates
# playfield.glb (including falcon.obj via models.toml) and the merged
# table.toml, the rules, backglass, layout
# (pin_sim reads its wall_height), glass.toml (the glass underside height),
# cabinet.toml and display scenes are copied unchanged, pin_assetgen writes the
# placeholder kit (sounds, fonts, backglass art), and pin_tablegen validate
# checks the clearances.
set -eu
if [ "$#" -ne 1 ]; then
  echo "usage: $0 <out_dir>" >&2
  exit 2
fi
src=$(CDPATH='' cd -- "$(dirname "$0")" && pwd)
mkdir -p "$1"
out=$(CDPATH='' cd -- "$1" && pwd)
cargo run -q -p pin_tablegen -- "$src/layout.toml" --table "$src/table.toml" --out "$out" --playfield-art
mkdir -p "$out/display"
cp "$src/rules.lua" "$src/backglass.toml" "$src/layout.toml" "$src/glass.toml" "$src/cabinet.toml" "$src/action.toml" "$out/"
cp "$src"/display/*.toml "$out/display/"
# The Wasm port of the rules (Subphase 6.3) rides along unconditionally when
# it is committed; table.toml still selects rules.lua. The bundle stays
# file-for-file equal to the in-process helper bundle, which also copies it.
if [ -f "$src/rules.wasm" ]; then
  cp "$src/rules.wasm" "$out/"
else
  rm -f "$out/rules.wasm"
fi
cargo run -q -p pin_assetgen -- --title "Sky Deck" --palette "#091532,#203973,#58e7ff,#ae8cff,#ffcc66" --out "$out" --layout "$src/layout.toml" --table "$src/table.toml" --print-density high
cargo run -q -p pin_tablegen -- validate "$out"
echo "sky_deck bundle: $out"
