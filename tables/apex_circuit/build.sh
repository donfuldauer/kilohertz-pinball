#!/bin/sh
# Builds the "Apex Circuit" table bundle (v2, #118 KP-037) into
# <out_dir>:
#   tables/apex_circuit/build.sh <out_dir>
# Run from anywhere inside the repository. The same steps as
# tables/greybox/build.sh: pin_tablegen generates playfield.glb and the
# merged table.toml, the rules, backglass, layout (pin_sim reads its
# wall_height), glass.toml (the glass underside height), cabinet.toml (the
# classic_standard cabinet) and display scenes are copied, pin_assetgen
# writes the placeholder kit (sounds, fonts, backglass, playfield and
# cabinet art; title and palette as table.toml [theme], which also gives the
# art its motif), and pin_tablegen validate checks the clearances and that
# every collider is drawn.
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
cp "$src/rules.lua" "$src/backglass.toml" "$src/layout.toml" "$src/glass.toml" "$src/cabinet.toml" "$out/"
cp "$src"/display/*.toml "$out/display/"
# The Wasm port of the rules (Subphase 6.3) rides along when it is
# committed; table.toml still selects rules.lua, so it is used only by a
# bundle whose script_entry names rules.wasm.
if [ -f "$src/rules.wasm" ]; then
  cp "$src/rules.wasm" "$out/"
else
  rm -f "$out/rules.wasm"
fi
cargo run -q -p pin_assetgen -- --title "Apex Circuit" --palette "#0b132b,#1c2541,#ff6b35,#40c0ff,#ffd040" --out "$out" --layout "$src/layout.toml" --table "$src/table.toml" --print-density high
cargo run -q -p pin_tablegen -- validate "$out"
echo "apex_circuit bundle: $out"
