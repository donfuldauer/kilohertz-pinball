#!/bin/sh
# #178 KP-084 AC5(i) (REQ-WEB-026): `build_web.sh --no-remap` on Linux must reproduce spike S9's
# module for S9's tree, sha256 88e06b166af4781bacd199d136ea8059077fdd191ddadd023b07b1e1ae16e95b
# (S9 RESULTS.md, S11 RESULTS.md 5.4).
# S9's tree was a scratch tree that is not in the repository (base 995935f, S3's web_probe
# crate, S9's Cargo.lock and its scratch edits were never committed). This literal S9-byte
# comparison is therefore opt-in: with KHZ_WEB_S9_TREE=<dir> (a reconstructed S9 tree) it builds
# that tree with `build_web.sh --no-remap --features default` (S9's default features, as S9 built
# it) and compares the sha256; without it, it prints one INFO line and adds no table row.
# AC5(i) itself is met on the current tree by repro_paths.sh (two --no-remap builds from empty
# target directories give the same sha256) and test_wasm_env.sh (--no-remap = S9's flags);
# DECISIONS "#178 KP-084 — S9's module ...". The same-host reproducibility of --no-remap on the
# current tree is repro_paths.sh's.
set -u
# shellcheck source=/dev/null  # sibling common.sh, checked as its own file
. "$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)/common.sh"
N=ac5-s9-module
S9_SHA=88e06b166af4781bacd199d136ea8059077fdd191ddadd023b07b1e1ae16e95b
CHECK="AC5(i) build_web.sh --no-remap reproduces S9's module (88e06b16...) for S9's tree"

tree=${KHZ_WEB_S9_TREE:-}
if [ -z "$tree" ]; then
  # Opt-in only (DECISIONS "#178 KP-084 — S9's module ..."): S9's scratch tree is not in the
  # repository, so AC5(i) is met on the current tree by repro_paths.sh's no-remap row.
  echo "INFO test_s9_repro: S9 tree not provided; S9-byte comparison not run, see DECISIONS #178 KP-084 — S9's module (set KHZ_WEB_S9_TREE=<dir> to run it)"
  exit 0
fi

# A reconstructed tree was given: build it as S9 did (default features, no remap).
if ! t_tools; then
  t_prereq "$N" "$CHECK" "no target/web-tools/tools.env: run scripts/web/fetch_tools.sh"
  t_finish
  exit $?
fi
# S9's module is 2.79 MiB brotli (both renderers + its test harness): within the WebGL2 budget
# only, so it is built as the webgl artifact; --features default = S9's own feature set.
env CARGO_TARGET_DIR="$T_WORK/target" sh "$T_WEB/build_web.sh" --repo "$tree" --no-remap --artifact webgl \
  --skip-tables --features default --out "$T_WORK/out" > "$T_WORK/s9.log" 2>&1
rc=$?
got=""
[ "$rc" = 0 ] && got=$(t_sha256 "$T_WORK/out/webgl/pin_web_bg.wasm")
if [ "$got" = "$S9_SHA" ]; then
  t_row "$N" "$CHECK" PASS "$got"
else
  t_row "$N" "$CHECK" FAIL "rc=$rc got ${got:-none}; $(tail -n 2 "$T_WORK/s9.log")"
fi
t_finish
