#!/bin/sh
# build_web.sh's check of <out>.work, its directory of intermediate files, before that directory
# is deleted: a directory the script did not create is refused and left as it was, and so is <out>;
# its own leftovers (marked, or unmarked with the layout of earlier versions, complete or
# interrupted) are replaced.
# The tools and rustc are stubs and the cargo stub fails, so every accepted run stops at the first
# cargo build, after the cleanup. Needs: awk and the repository's Cargo.lock.
set -u
# shellcheck source=/dev/null  # sibling common.sh, checked as its own file
. "$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)/common.sh"
N=build-work-dir

TD=$T_WORK/tools
BIN=$TD/cargo/bin
mkdir -p "$BIN" "$TD/binaryen/bin" "$TD/wasi/bin" "$T_WORK/sysroot/lib/rustlib/wasm32-unknown-unknown"
stub() { # FILE BODY
  printf '#!/bin/sh\n%s\n' "$2" > "$1"
  chmod +x "$1"
}
wb=$(awk '/^name = "wasm-bindgen"$/ { getline; gsub(/^version = "|"$/, ""); print; exit }' "$T_REPO/Cargo.lock")
stub "$BIN/rustc" "case \$* in
  --version) echo 'rustc 1.97.0 (stub)' ;;
  *sysroot) echo '$T_WORK/sysroot' ;;
  *) echo 'commit-hash: 0000000000000000000000000000000000000000' ;;
esac"
# shellcheck disable=SC2016  # expanded by the stub
stub "$BIN/cargo" '[ "$1" = -V ] && exit 0
echo "error: stub cargo reached"
exit 1'
stub "$BIN/node" 'echo v22.0.0'
stub "$BIN/xcode-select" 'exit 0'
stub "$BIN/wasm-bindgen" "echo 'wasm-bindgen $wb'"
stub "$BIN/wasm-tools" 'exit 0'
stub "$TD/binaryen/bin/wasm-opt" 'exit 0'
stub "$TD/wasi/bin/clang" 'exit 0'
if ! platform=$(sh -c '. "$1/lib.sh"; khz_platform' sh "$T_WEB" 2> /dev/null); then
  t_prereq "$N" "<out>.work check" "unsupported build host"
  t_finish
  exit $?
fi
cat > "$TD/tools.env" <<EOF
KHZ_WEB_PLATFORM='$platform'
KHZ_CARGO_TOOLS='$TD/cargo'
KHZ_BINARYEN='$TD/binaryen'
KHZ_WASI_SDK='$TD/wasi'
EOF

# build CASE [ARG...]: build_web.sh into $T_WORK/CASE/site; output in $T_WORK/CASE/run.txt.
build() {
  b_dir=$T_WORK/$1
  shift
  PATH="$BIN:$PATH" sh "$T_WEB/build_web.sh" --out "$b_dir/site" --tools "$TD" --artifact webgpu \
    --skip-tables "$@" > "$b_dir/run.txt" 2>&1
}
# entries DIR: every path below DIR.
entries() { (cd "$1" && find . | LC_ALL=C sort); }

# refused CASE LABEL [ARG...]: the run stops with a message; site and site.work are unchanged.
refused() {
  r_case=$1
  r_label=$2
  shift 2
  mkdir -p "$T_WORK/$r_case/site"
  : > "$T_WORK/$r_case/site/.khz-web-dist"
  echo old > "$T_WORK/$r_case/site/index.html"
  r_before=$(entries "$T_WORK/$r_case")
  build "$r_case" "$@"
  r_rc=$?
  mv "$T_WORK/$r_case/run.txt" "$T_WORK/$r_case.txt"
  if [ "$r_rc" = 1 ] && grep -q 'site.work is not .*build_web.sh' "$T_WORK/$r_case.txt" &&
    [ "$(entries "$T_WORK/$r_case")" = "$r_before" ]; then
    t_row "$N" "refused, nothing deleted: $r_label" PASS "$(tail -n 1 "$T_WORK/$r_case.txt")"
  else
    t_row "$N" "refused, nothing deleted: $r_label" FAIL "rc=$r_rc $(tail -n 2 "$T_WORK/$r_case.txt")"
  fi
}

# replaced CASE LABEL: the run gets to the cargo build with a fresh, marked site.work.
replaced() {
  build "$1"
  a_left=$(entries "$T_WORK/$1/site.work" | tr '\n' ' ')
  if grep -q 'stub cargo reached' "$T_WORK/$1/run.txt" && [ "$a_left" = ". ./.khz-web-work " ]; then
    t_row "$N" "accepted and replaced: $2" PASS ""
  else
    t_row "$N" "accepted and replaced: $2" FAIL "left: $a_left; $(tail -n 2 "$T_WORK/$1/run.txt")"
  fi
}

# --- not the script's ---------------------------------------------------------------------------
W=$T_WORK/unrelated/site.work
mkdir -p "$W" && echo precious > "$W/notes.txt"
refused unrelated "an unrelated file"
refused unrelated "an unrelated file (--dry-run)" --dry-run
W=$T_WORK/hidden/site.work
mkdir -p "$W" && echo precious > "$W/.notes"
refused hidden "an unrelated hidden file"
W=$T_WORK/mixed/site.work
mkdir -p "$W/webgpu" && : > "$W/webgpu/pin_web.cargo.wasm" && echo precious > "$W/notes.txt"
refused mixed "an unmarked build with a foreign file beside it"
W=$T_WORK/inner/site.work
mkdir -p "$W/webgpu" && : > "$W/webgpu/pin_web.cargo.wasm" && echo precious > "$W/webgpu/shader.wgsl"
refused inner "an unmarked build with a foreign file in webgpu/"
W=$T_WORK/tables/site.work
mkdir -p "$W/tables" && echo precious > "$W/tables/mine.toml"
refused tables "a tables/ directory without any module build"
mkdir -p "$T_WORK/file" && echo precious > "$T_WORK/file/site.work"
refused file "a regular file"

# --- the script's own leftovers -----------------------------------------------------------------
mkdir -p "$T_WORK/fresh"
replaced fresh "no <out>.work yet"
replaced fresh "the marked directory of the interrupted run before"
W=$T_WORK/fresh/site.work
mkdir -p "$W/tables/greybox" && : > "$W/tables/greybox/table.toml" && : > "$W/table-builders"
replaced fresh "a marked directory with table builds"
mkdir -p "$T_WORK/empty/site.work"
replaced empty "an empty directory"
W=$T_WORK/full/site.work
mkdir -p "$W/webgpu" "$W/webgl" "$W/tables/greybox"
for f in webgpu/pin_web.cargo.wasm webgpu/pin_web.js webgpu/pin_web.d.ts webgpu/pin_web_bg.wasm \
  webgpu/pin_web_bg.wasm.d.ts webgl/pin_web.cargo.wasm check_webgpu.txt check_webgl.txt \
  tables/greybox/table.toml table-builders files.txt; do
  : > "$W/$f"
done
replaced full "an unmarked complete build of an earlier version"
W=$T_WORK/partial/site.work
mkdir -p "$W/webgl" && : > "$W/webgl/pin_web.cargo.wasm"
replaced partial "an unmarked build interrupted in the first artifact"
mkdir -p "$T_WORK/bare/site.work/webgpu"
replaced bare "an unmarked build interrupted before its first file"
t_finish
