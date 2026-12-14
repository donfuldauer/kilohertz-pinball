#!/bin/sh
# #178 KP-084 AC1 (REQ-WEB-026, D43, REQ-WEB-011, REQ-WEB-012) and AC9's Node checks: build_web.sh
# builds both artifacts (webgpu, webgl) and all nine table bundles from a clean checkout of the
# current tree (no target/, a fresh target directory) and records SHA256SUMS that verifies against
# the files of target/web/dist/ (re-hashed through lib.sh; every file listed exactly once).
# check_module.sh passes on both optimised modules; the raw and brotli sizes are reported against
# the 2.5 / 3.0 MiB budgets (size_report.sh). The optimised WebGPU module then passes the #177
# Node checks (crates/pin_web/node/parity_node.mjs and probes_node.mjs, PIN_REQUIRE_NODE=1).
# The unsupported-host exit 3 of build_web.sh / fetch_tools.sh is test_portability.sh's (AC1).
# Needs: fetch_tools.sh run (tools are copied into the checkout), rustc 1.97.0 + the wasm32 target,
# Node 22, python3, git (to list the tree's files). Slow: a cold wasm32 build and the native
# table and Node-check builds (about 10-20 minutes on 2 jobs).
set -u
# shellcheck source=/dev/null  # sibling common.sh, checked as its own file
. "$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)/common.sh"
N=ac1-build

if ! t_tools; then
  t_prereq "$N" "AC1 build_web.sh from a clean checkout" "no target/web-tools/tools.env: run scripts/web/fetch_tools.sh"
  t_finish
  exit $?
fi
if [ ! -d "$(rustc --print sysroot 2> /dev/null)/lib/rustlib/wasm32-unknown-unknown" ]; then
  t_prereq "$N" "AC1 build_web.sh from a clean checkout" "rustup target wasm32-unknown-unknown is not installed"
  t_finish
  exit $?
fi
CO="$T_WORK/clean checkout"
if ! t_checkout "$CO"; then
  t_prereq "$N" "AC1 clean checkout" "git is not available or $T_REPO is not a git working tree"
  t_finish
  exit $?
fi
t_tools_copy "$CO/target/web-tools" || t_row "$N" "tools copied into the clean checkout" FAIL "$(tail -n 3 "$CO/target/web-tools.log")"
DIST=$CO/target/web/dist
t0=$(date +%s)
# A fresh target directory: the checkout's own target/ (nothing from earlier builds).
env -u CARGO_TARGET_DIR sh "$CO/scripts/web/build_web.sh" > "$T_WORK/build.out" 2>&1
rc=$?
t1=$(date +%s)
if [ "$rc" = 0 ] && [ -f "$DIST/SHA256SUMS" ]; then
  t_row "$N" "build_web.sh from a clean checkout (fresh target/) builds both artifacts + table bundles" PASS "$((t1 - t0)) s; $(grep -c . "$DIST/SHA256SUMS") files in SHA256SUMS"
else
  t_row "$N" "build_web.sh from a clean checkout" FAIL "rc=$rc $(tail -n 3 "$T_WORK/build.out")"
fi

# Layout: both artifacts and the four bundles.
miss=""
for f in webgpu/pin_web.js webgpu/pin_web_bg.wasm webgl/pin_web.js webgl/pin_web_bg.wasm \
  tables/greybox.pinbundle tables/apex_circuit.pinbundle tables/sky_deck.pinbundle tables/feature_lab.pinbundle \
  tables/penny_fair.pinbundle tables/bell_garden.pinbundle tables/solar_relay.pinbundle \
  tables/night_post.pinbundle tables/deep_current.pinbundle; do
  [ -s "$DIST/$f" ] || miss="$miss $f"
done
if [ -z "$miss" ]; then t_row "$N" "dist has webgpu/ and webgl/ (pin_web.js, pin_web_bg.wasm) and the 4 table bundles" PASS ""; else t_row "$N" "dist layout" FAIL "missing:$miss"; fi

# SHA256SUMS verifies: every listed hash re-computed through lib.sh, and the list = the files.
if [ -f "$DIST/SHA256SUMS" ]; then
  bad=$(sh -c '. "$1/lib.sh"; cd "$2" || exit 1; while read -r h f; do [ "$(khz_sha256 "$f")" = "$h" ] || echo "$f"; done < SHA256SUMS' sh "$CO/scripts/web" "$DIST" 2>&1)
  listed=$(awk '{ print $2 }' "$DIST/SHA256SUMS" | LC_ALL=C sort)
  present=$(cd "$DIST" && find . -type f ! -name SHA256SUMS ! -name .khz-web-dist | sed 's|^\./||' | LC_ALL=C sort)
  if [ -z "$bad" ] && [ "$listed" = "$present" ] && [ -n "$listed" ]; then
    t_row "$N" "SHA256SUMS verifies against target/web/dist (re-hashed through lib.sh; list = files)" PASS "$(printf '%s\n' "$listed" | wc -l | tr -d ' ') files"
  else
    t_row "$N" "SHA256SUMS verifies" FAIL "mismatch: $bad; listed vs present differ: $([ "$listed" = "$present" ] && echo no || echo yes)"
  fi
  # A tampered file is detected (negative control).
  cp "$DIST/webgl/pin_web.js" "$T_WORK/glue.bak"
  printf '/* tampered */' >> "$DIST/webgl/pin_web.js"
  bad=$(sh -c '. "$1/lib.sh"; cd "$2" || exit 1; while read -r h f; do [ "$(khz_sha256 "$f")" = "$h" ] || echo "$f"; done < SHA256SUMS' sh "$CO/scripts/web" "$DIST" 2>&1)
  cp "$T_WORK/glue.bak" "$DIST/webgl/pin_web.js"
  if [ "$bad" = webgl/pin_web.js ]; then t_row "$N" "negative control: a tampered dist file fails the SHA256SUMS check" PASS ""; else t_row "$N" "negative control: tampered file" FAIL "$bad"; fi
fi

# check_module.sh on both optimised modules, with their budgets; sizes.
for a in webgpu webgl; do
  if [ -f "$DIST/$a/pin_web_bg.wasm" ]; then
    sh "$CO/scripts/web/check_module.sh" "$DIST/$a/pin_web_bg.wasm" "--$a" --tools "$CO/target/web-tools" > "$T_WORK/check_$a.out" 2>&1
    rc=$?
    if [ "$rc" = 0 ]; then
      t_row "$N" "REQ-WEB-011/012 check_module.sh --$a on the optimised module: PASS" PASS "$(grep -E '^ok   (imports|exceptions|size)' "$T_WORK/check_$a.out" | cut -c6- | tr '\n' ';')"
    else
      t_row "$N" "check_module.sh --$a" FAIL "$(grep -E '^FAIL' "$T_WORK/check_$a.out" | head -n 3)"
    fi
  fi
done
if sh "$CO/scripts/web/size_report.sh" "$DIST" > "$T_WORK/size.out" 2>&1; then
  t_row "$N" "REQ-WEB-012 size_report.sh: both artifacts within budget" PASS "$(grep -E '^\| web' "$T_WORK/size.out" | awk -F'|' '{ printf "%s raw %s B, brotli %s B (%s MiB) %s;", $2, $3, $6, $7, $8 }')"
else
  t_row "$N" "REQ-WEB-012 size_report.sh" FAIL "$(cat "$T_WORK/size.out")"
fi
for a in webgpu webgl; do
  [ -f "$DIST/$a/pin_web_bg.wasm" ] && echo "module sha256 ($a, remap, clean checkout): $(t_sha256 "$DIST/$a/pin_web_bg.wasm")"
done

# AC9: the #177 Node checks on the optimised module.
if [ -f "$DIST/webgpu/pin_web_bg.wasm" ]; then
  for c in parity_node probes_node; do
    PIN_WEB_PKG="$DIST/webgpu" PIN_REQUIRE_NODE=1 node "$T_REPO/crates/pin_web/node/$c.mjs" > "$T_WORK/$c.out" 2>&1
    rc=$?
    if [ "$rc" = 0 ]; then
      t_row "$N" "AC9 crates/pin_web/node/$c.mjs on the optimised webgpu module (PIN_REQUIRE_NODE=1)" PASS "$(grep -iE 'pass|ok|[0-9]+/[0-9]+' "$T_WORK/$c.out" | tail -n 1 | cut -c1-120)"
    else
      t_row "$N" "AC9 $c.mjs on the optimised module" FAIL "rc=$rc $(tail -n 3 "$T_WORK/$c.out")"
    fi
  done
fi
t_finish
