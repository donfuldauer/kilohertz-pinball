#!/bin/sh
# #178 KP-084 AC5 (REQ-WEB-026): module reproducibility (rewritten from spike S11's
# repro_paths.sh, variants a_remap and b_remap; the tmpfs variants c/e need root and W08 and are
# not part of this test).
#   (ii) two clean checkouts of the current tree that differ in every host path the build can
#        see give the same WebGPU module sha256 with the default remap:
#          a: <work>/a/kp, the user's CARGO_HOME, the rustup toolchain, target <work>/a_target
#          b: <work>/b/Users/macuser/src/kilohertz-pinball-web-checkout (a macOS-style path),
#             a NEW CARGO_HOME <work>/b/Users/macuser/.cargo (fresh registry download, --locked),
#             HOME/USER/TMPDIR of a fake "macuser", a copy of the toolchain at
#             <work>/b/Users/macuser/.rustup/toolchains/... (another sysroot path), the tools
#             inside the checkout, target <work>/b_a_much_longer_target_directory_name
#   (i)  same host: two `build_web.sh --no-remap` builds (S9's exact flags) of checkout a, each
#        from an empty target directory, give the same sha256: S9's reproducibility claim on the
#        current tree (DECISIONS "#178 KP-084 — S9's module ..."; the literal S9-byte comparison
#        is the opt-in test_s9_repro.sh).
# Prints the module and glue sha256 of every variant (the current-tree reference hashes, remap
# and no-remap). Only the webgpu artifact is built (the webgl one uses the same features until
# the render units add them), without table bundles. About 4 cold wasm32 builds.
# usage: sh scripts/web/tests/repro_paths.sh      (run_all.sh runs it)
set -u
# shellcheck source=/dev/null  # sibling common.sh, checked as its own file
. "$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)/common.sh"
N=ac5-repro

if ! t_tools; then
  t_prereq "$N" "AC5 reproducibility builds" "no target/web-tools/tools.env: run scripts/web/fetch_tools.sh"
  t_finish
  exit $?
fi
W=$T_WORK
A=$W/a/kp
BH=$W/b/Users/macuser
B=$BH/src/kilohertz-pinball-web-checkout
if ! t_checkout "$A" || ! t_checkout "$B"; then
  t_prereq "$N" "AC5 checkouts" "git is not available or $T_REPO is not a git working tree"
  t_finish
  exit $?
fi
SYSROOT=$(rustc --print sysroot)
TC=$BH/.rustup/toolchains/$(basename "$SYSROOT")
mkdir -p "$(dirname "$TC")" "$BH/.cargo" "$W/b/tmp"
cp -al "$SYSROOT" "$TC" 2> /dev/null || cp -R "$SYSROOT" "$TC"
t_tools_copy "$A/target/web-tools" || t_row "$N" "tools for checkout a" FAIL "$(tail -n 2 "$A/target/web-tools.log")"
t_tools_copy "$B/target/web-tools" || t_row "$N" "tools for checkout b" FAIL "$(tail -n 2 "$B/target/web-tools.log")"

# variant NAME: build; record "<name> <module sha256> <glue sha256> <bytes>" in $W/SHA256.txt.
variant() {
  v=$1
  out=$W/out_$v
  case $v in
    a_remap | a_plain1 | a_plain2)
      flag=""
      case $v in a_plain*) flag=--no-remap ;; esac
      td=$W/a_target
      rm -rf "$td"
      # shellcheck disable=SC2086
      env CARGO_TARGET_DIR="$td" sh "$A/scripts/web/build_web.sh" --artifact webgpu --skip-tables --out "$out" $flag > "$W/$v.log" 2>&1
      ;;
    b_remap)
      td=$W/b_a_much_longer_target_directory_name
      rm -rf "$td"
      env HOME="$BH" USER=macuser LOGNAME=macuser TMPDIR="$W/b/tmp" CARGO_HOME="$BH/.cargo" CARGO_TARGET_DIR="$td" \
        PATH="$TC/bin:$PATH" RUSTC="$TC/bin/rustc" RUSTDOC="$TC/bin/rustdoc" \
        sh "$B/scripts/web/build_web.sh" --artifact webgpu --skip-tables --out "$out" > "$W/$v.log" 2>&1
      ;;
  esac
  v_rc=$?
  rm -rf "$td"
  if [ "$v_rc" = 0 ] && [ -f "$out/webgpu/pin_web_bg.wasm" ]; then
    printf '%s %s %s %s\n' "$v" "$(t_sha256 "$out/webgpu/pin_web_bg.wasm")" "$(t_sha256 "$out/webgpu/pin_web.js")" \
      "$(wc -c < "$out/webgpu/pin_web_bg.wasm" | tr -d ' ')" >> "$W/SHA256.txt"
    return 0
  fi
  t_row "$N" "build $v" FAIL "rc=$v_rc $(tail -n 3 "$W/$v.log")"
  return 1
}
: > "$W/SHA256.txt"
for v in a_remap b_remap a_plain1 a_plain2; do variant "$v"; done
h() { awk -v v="$1" '$1 == v { print $2 }' "$W/SHA256.txt"; }
g() { awk -v v="$1" '$1 == v { print $3 }' "$W/SHA256.txt"; }
cat "$W/SHA256.txt"

if [ -n "$(h a_remap)" ] && [ "$(h a_remap)" = "$(h b_remap)" ] && [ "$(g a_remap)" = "$(g b_remap)" ]; then
  t_row "$N" "(ii) two checkouts, different paths, CARGO_HOMEs, HOME/USER/TMPDIR, sysroot and target paths: same module sha256 with the default remap" PASS "a_remap = b_remap = $(h a_remap) (glue $(g a_remap | cut -c1-16)…)"
else
  t_row "$N" "(ii) a_remap = b_remap" FAIL "a_remap $(h a_remap), b_remap $(h b_remap)"
fi
if grep -q "Downloaded " "$W/out_b_remap.log"; then
  t_row "$N" "(ii) b's CARGO_HOME was fresh (crates downloaded into it)" PASS "$(grep -c "Downloaded " "$W/out_b_remap.log") crates downloaded"
else
  t_row "$N" "(ii) b's CARGO_HOME was fresh" FAIL "no download in $W/out_b_remap.log (the build log)"
fi
if [ -n "$(h a_plain1)" ] && [ "$(h a_plain1)" = "$(h a_plain2)" ] && [ "$(g a_plain1)" = "$(g a_plain2)" ]; then
  t_row "$N" "AC5(i) same host: two build_web.sh --no-remap builds (S9's flags) of the same tree from empty target directories give the same sha256" PASS "$(h a_plain1)"
else
  t_row "$N" "AC5(i) same host: two build_web.sh --no-remap builds give the same sha256" FAIL "$(h a_plain1) vs $(h a_plain2)"
fi
if [ -n "$(h a_plain1)" ] && [ "$(h a_plain1)" != "$(h a_remap)" ]; then
  t_row "$N" "the remap changes the module (host paths are embedded without it)" PASS "no-remap $(h a_plain1 | cut -c1-16)… vs remap $(h a_remap | cut -c1-16)…"
else
  t_row "$N" "the remap changes the module" FAIL "no-remap $(h a_plain1), remap $(h a_remap)"
fi
# The remapped module embeds no host path of either checkout.
hostpaths=""
for v in a_remap b_remap; do
  m=$W/out_$v/webgpu/pin_web_bg.wasm
  [ -f "$m" ] || continue
  for p in "$A" "$B" "$BH/.cargo" "${CARGO_HOME:-$HOME/.cargo}" "$SYSROOT" "$TC"; do
    if grep -qF "$p" "$m"; then hostpaths="$hostpaths $v:$p"; fi
  done
done
if [ -z "$hostpaths" ] && [ -f "$W/out_a_remap/webgpu/pin_web_bg.wasm" ]; then
  t_row "$N" "remapped modules contain no checkout, CARGO_HOME or HOME path" PASS "$(grep -c '/cargo/registry/' "$W/out_a_remap/webgpu/pin_web_bg.wasm") /cargo/registry/ lines"
else
  t_row "$N" "remapped modules contain no host path" FAIL "$hostpaths"
fi
rm -rf "$TC" "$BH/.cargo"
t_finish
