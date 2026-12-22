#!/bin/sh
# shellcheck source-path=SCRIPTDIR
# Build the browser version: both engine module artifacts (WebGPU primary, WebGL2 fallback) and
# the table bundles, into target/web/dist/ with SHA256SUMS (#178 KP-084; design W20). Linux x86_64
# (incl. WSL2), macOS arm64 and macOS x86_64; any other
# host stops with a message and exit code 3.
#
# usage: sh scripts/web/build_web.sh [--out DIR] [--artifact webgpu|webgl|both] [--skip-tables]
#                                    [--no-remap] [--features LIST] [--repo DIR] [--tools DIR]
#                                    [--dry-run]
#   --out DIR       output directory (default <repo>/target/web/dist); it is emptied first, so it
#                   must be new, empty or an earlier build_web.sh output
#   --artifact A    build only one artifact (default both)
#   --skip-tables   no table bundles (tests)
#   --no-remap      no --remap-path-prefix / -ffile-prefix-map flags (the spike S9 flags): the
#                   module bytes then depend on the checkout path and CARGO_HOME
#   --features LIST pin_web features for every selected artifact instead of the per-artifact
#                   default (`default` = cargo's default features, no --no-default-features)
#   --repo DIR      workspace root (default: two directories above this script)
#   --tools DIR     fetch_tools.sh install root (default $KHZ_WEB_TOOLS, else <repo>/target/web-tools)
#   --dry-run       run every prerequisite check, print the environment and the commands, build
#                   nothing
# Prerequisites (checked): rustc/cargo 1.97.0 with the wasm32-unknown-unknown target, Node 22,
# python3 (table bundles), `sh scripts/web/fetch_tools.sh` run for this platform, and on macOS
# the Xcode Command Line Tools (`xcode-select -p`; host linker of build scripts and proc macros).
#
# Steps (the W20 build recipe): source wasm_env.sh; per artifact `cargo build --locked --release
# --target wasm32-unknown-unknown -p pin_web --no-default-features --features <list>`;
# `wasm-bindgen --target web --out-name pin_web`; `wasm-opt -Oz --reorder-functions ...`;
# check_module.sh with the artifact's brotli budget; the table bundles (tables/<name>/build.sh,
# then scripts/package.py's deterministic bundle writer); everything into <out>/ and
# <out>/SHA256SUMS (sha256 through lib.sh: Node, shasum -a 256 or sha256sum). Layout:
#   <out>/webgpu/{pin_web.js,pin_web_bg.wasm,pin_web.d.ts}
#   <out>/webgl/{pin_web.js,pin_web_bg.wasm,pin_web.d.ts}
#   <out>/tables/<name>.pinbundle
#   <out>/SHA256SUMS            "<sha256>  <path relative to out>", sorted by path
# Log: <out>.log; intermediate files: <out>.work/, emptied first like <out>, so it must be new, empty
# or left by an earlier build_web.sh run.
set -eu
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
. "$here/lib.sh"

repo=""
out=""
tools=${KHZ_WEB_TOOLS:-}
artifacts="webgpu webgl"
tables=1
dry=0
feature_override=""
KHZ_WEB_REMAP=1
while [ $# -gt 0 ]; do
  case $1 in
    --out)
      [ $# -ge 2 ] || khz_die "--out needs a directory" 2
      out=$2
      shift 2
      ;;
    --artifact)
      [ $# -ge 2 ] || khz_die "--artifact needs webgpu, webgl or both" 2
      case $2 in
        webgpu | webgl) artifacts=$2 ;;
        both) artifacts="webgpu webgl" ;;
        *) khz_die "--artifact needs webgpu, webgl or both, got: $2" 2 ;;
      esac
      shift 2
      ;;
    --skip-tables) tables=0; shift ;;
    --no-remap) KHZ_WEB_REMAP=0; shift ;;
    --repo)
      [ $# -ge 2 ] || khz_die "--repo needs a directory" 2
      repo=$2
      shift 2
      ;;
    --tools)
      [ $# -ge 2 ] || khz_die "--tools needs a directory" 2
      tools=$2
      shift 2
      ;;
    --dry-run) dry=1; shift ;;
    --features)
      [ $# -ge 2 ] || khz_die "--features needs a list" 2
      case $2 in
        '' | *[!A-Za-z0-9_,-]*) khz_die "--features needs a comma-separated list, got: $2" 2 ;;
      esac
      feature_override=$2
      shift 2
      ;;
    -h | --help) awk 'NR > 2 && /^#/ { print; next } NR > 2 { exit }' "$0"; exit 0 ;;
    *) khz_die "unknown argument: $1" 2 ;;
  esac
done

# --- host -----------------------------------------------------------------------------------
platform=$(khz_platform) || exit 3
if [ "$(uname -s)" = Darwin ]; then
  xcode-select -p >/dev/null 2>&1 ||
    khz_die "Xcode Command Line Tools missing (host build scripts and proc macros link with cc): run xcode-select --install"
fi

# --- prerequisites ----------------------------------------------------------------------------
[ -n "$repo" ] || repo=$here/../..
KHZ_WEB_REPO=$(khz_abs_dir "$repo") || khz_die "no such directory: $repo"
if [ ! -f "$KHZ_WEB_REPO/Cargo.toml" ] || [ ! -f "$KHZ_WEB_REPO/crates/pin_web/Cargo.toml" ]; then
  khz_die "$KHZ_WEB_REPO is not the Kilohertz Pinball workspace"
fi
[ -n "$tools" ] || tools=$KHZ_WEB_REPO/target/web-tools
[ -n "$out" ] || out=$KHZ_WEB_REPO/target/web/dist
[ -f "$tools/tools.env" ] || khz_die "no $tools/tools.env: run sh scripts/web/fetch_tools.sh first"
# shellcheck source=/dev/null
. "$tools/tools.env"
[ "${KHZ_WEB_PLATFORM:-}" = "$platform" ] ||
  khz_die "the tools in $tools are for ${KHZ_WEB_PLATFORM:-?}, this host is $platform: run fetch_tools.sh"
[ -n "${KHZ_CARGO_TOOLS:-}" ] || khz_die "$tools/tools.env has no cargo tools: run fetch_tools.sh without --no-cargo"
PATH=$KHZ_CARGO_TOOLS/bin:$PATH
[ -n "${KHZ_NODE:-}" ] && PATH=$KHZ_NODE/bin:$PATH
export PATH
command -v cargo >/dev/null 2>&1 || khz_die "cargo not found (install rustup and the 1.97.0 toolchain)"
rv=$(rustc --version 2>/dev/null | awk '{print $2}')
[ "$rv" = 1.97.0 ] || khz_die "rustc ${rv:-?} found, 1.97.0 required (rustup toolchain install 1.97.0 --profile minimal --target wasm32-unknown-unknown)"
[ -d "$(rustc --print sysroot)/lib/rustlib/wasm32-unknown-unknown" ] ||
  khz_die "target missing: rustup target add wasm32-unknown-unknown"
nv=$(node --version 2>/dev/null) || khz_die "Node 22 not found"
case $nv in v22.*) ;; *) khz_die "Node $nv found, Node 22 required" ;; esac
[ "$tables" = 0 ] || command -v python3 >/dev/null 2>&1 || khz_die "python3 not found (table bundles)"
wb_want=$(awk '/^name = "wasm-bindgen"$/ { getline; gsub(/^version = "|"$/, ""); print; exit }' "$KHZ_WEB_REPO/Cargo.lock")
wb_have=$(wasm-bindgen --version 2>/dev/null | awk '{print $2}') || wb_have=""
if [ -z "$wb_want" ] || [ "$wb_have" != "$wb_want" ]; then
  khz_die "wasm-bindgen ${wb_have:-not found}, Cargo.lock pins ${wb_want:-?}: run fetch_tools.sh"
fi
command -v wasm-tools >/dev/null 2>&1 || khz_die "wasm-tools not found: run fetch_tools.sh"
WO=${KHZ_BINARYEN:-}/bin/wasm-opt
[ -x "$WO" ] || khz_die "missing $WO: run fetch_tools.sh"

# --- features ---------------------------------------------------------------------------------
# One variable per artifact: the pin_web feature list it builds with (`--no-default-features
# --features <list>`). The render features `webgpu` / `webgl` come with the web render units;
# until pin_web declares them, both artifacts build the engine without a renderer
# (issue #178, KP-084: artifacts before the render features).
has_feature() {
  awk -v f="$1" '
    /^\[features\]/ { s = 1; next }
    /^\[/ { s = 0 }
    s && $0 ~ "^[[:space:]]*" f "[[:space:]]*=" { found = 1 }
    END { exit found ? 0 : 1 }' "$KHZ_WEB_REPO/crates/pin_web/Cargo.toml"
}
features_webgpu=webgpu
features_webgl=webgl
for a in $artifacts; do
  if [ -n "$feature_override" ]; then
    eval "features_$a=\$feature_override"
  elif ! has_feature "$a"; then
    khz_note "NOTE: crates/pin_web declares no '$a' feature yet: the $a artifact builds with --no-default-features --features lua,wasmi (no renderer)"
    case $a in
      webgpu) features_webgpu=lua,wasmi ;;
      webgl) features_webgl=lua,wasmi ;;
    esac
  fi
done

# cargo_features LIST: the cargo feature arguments of a feature list ("default" = none).
cargo_features() {
  if [ "$1" = default ]; then echo ""; else echo "--no-default-features --features $1"; fi
}

# WebGL ships the shader translator. Optimise the rules
# parsers, shader translation and asset loading for size on that backend.
# Keep the simulation, audio, rule interpreter and render loop on the
# common release profile. Headless reproductions use that profile too.
webgl_profiles='profile.release.package.wast.opt-level="s"
profile.release.package.naga.opt-level="z"
profile.release.package.pin_assets.opt-level="z"
profile.release.package.gltf-json.opt-level="z"
profile.release.package.wasmparser.opt-level="z"
profile.release.package.toml.opt-level="z"
profile.release.package.image.opt-level="z"
profile.release.package.read-fonts.opt-level="z"
profile.release.package.skrifa.opt-level="z"
profile.release.package.zip.opt-level="z"'
compact_webgl() {
  case "$1:,$2," in
    webgl:*,webgl,*) return 0 ;;
    *) return 1 ;;
  esac
}

# --- output directory -------------------------------------------------------------------------
mkdir -p "$out"
out=$(khz_abs_dir "$out")
case $out in
  / | "$KHZ_WEB_REPO" | "$HOME") khz_die "refusing to use $out as the output directory" ;;
esac
if [ -n "$(ls -A "$out")" ] && [ ! -f "$out/.khz-web-dist" ]; then
  khz_die "$out is not empty and not a build_web.sh output: choose another --out"
fi
log=$out.log
work=$out.work
# own_work: whether $work may be deleted: absent, empty, marked by this script, or with exactly the
# layout of earlier versions, which wrote no marker. Those always started with an artifact's
# pin_web.cargo.wasm, so tables/ alone is not recognised.
own_work() {
  [ -e "$work" ] || [ -L "$work" ] || return 0
  [ -d "$work" ] || return 1
  [ ! -f "$work/.khz-web-work" ] || return 0
  for w_path in "$work"/* "$work"/.[!.]* "$work"/..?*; do
    [ -e "$w_path" ] || [ -L "$w_path" ] || continue # a pattern without a match
    case ${w_path##*/} in
      webgpu | webgl | tables | table-builders | check_webgpu.txt | check_webgl.txt | files.txt | SHA256SUMS) ;;
      *) return 1 ;;
    esac
  done
  for w_path in "$work"/webgpu/* "$work"/webgpu/.[!.]* "$work"/webgl/* "$work"/webgl/.[!.]*; do
    [ -e "$w_path" ] || [ -L "$w_path" ] || continue
    case ${w_path##*/} in
      pin_web.* | pin_web_bg.*) ;;
      *) return 1 ;;
    esac
  done
  [ -f "$work/webgpu/pin_web.cargo.wasm" ] || [ -f "$work/webgl/pin_web.cargo.wasm" ] ||
    [ -z "$(find "$work/." ! -type d)" ]
}
own_work || khz_die "$work is not a directory of build_web.sh's intermediate files: move it away or choose another --out"

export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-$(khz_ncpu)}"
tdir=${CARGO_TARGET_DIR:-$KHZ_WEB_REPO/target}

# --- table bundles (native cargo builds; run in a subshell without the wasm32 variables) ------
build_tables() {
  rm -rf "$work/tables"
  mkdir -p "$work/tables" "$out/tables"
  python3 -I -c '
import runpy, sys
package = runpy.run_path(sys.argv[1])
for table in package["TABLES"]:
    print(package["table_builder"](table).as_posix())
' "$KHZ_WEB_REPO/scripts/package.py" > "$work/table-builders" || khz_die "cannot enumerate table builders"
  while IFS= read -r relative; do
    script="$KHZ_WEB_REPO/$relative"
    [ -f "$script" ] || khz_die "missing table builder: $relative"
    name=$(basename -- "$(dirname -- "$script")")
    echo "== table $name" >> "$log"
    (cd "$KHZ_WEB_REPO" && sh "$script" "$work/tables/$name") </dev/null >> "$log" 2>&1 ||
      { tail -n 20 "$log" >&2; khz_die "table build failed: $script (log $log)"; }
    # shellcheck disable=SC2016  # Python, not shell
    python3 -I -c '
import importlib.util, sys
from pathlib import Path
spec = importlib.util.spec_from_file_location("khz_package", sys.argv[1])
m = importlib.util.module_from_spec(spec)
spec.loader.exec_module(m)
try:
    m.write_bundle(sys.argv[2], Path(sys.argv[3]), Path(sys.argv[4]))
except m.PackagingError as e:
    sys.exit(f"error: {e}")
' "$KHZ_WEB_REPO/scripts/package.py" "$name" "$work/tables/$name" "$out/tables/$name.pinbundle" >> "$log" 2>&1 ||
      { tail -n 5 "$log" >&2; khz_die "bundle packaging failed: $name (log $log)"; }
    # The web accepts a bundle file of at most 32 MiB.
    size=$(khz_size "$out/tables/$name.pinbundle")
    [ "$size" -le 33554432 ] || khz_die "$name.pinbundle is $size bytes, above the web limit of 32 MiB"
    echo "table bundle $name.pinbundle: $size bytes" | tee -a "$log"
  done < "$work/table-builders"
}

. "$here/wasm_env.sh"
unset_args=""
for v in $KHZ_ENV_UNSET; do unset_args="$unset_args -u $v"; done

{
  echo "== build_web.sh: host $platform ($(uname -s) $(uname -m)), remap=$KHZ_WEB_REMAP, artifacts: $artifacts"
  echo "== versions"
  rustc -vV | sed -n '1p;/^host/p;/^commit-hash/p;/^LLVM/p'
  cargo -V
  wasm-bindgen --version
  wasm-tools --version
  "$WO" --version
  "$CC_wasm32_unknown_unknown" --version | head -n 1
  node --version
  echo "== env"
  env | grep -E '^(CC_wasm32|AR_wasm32|KHZ_|CARGO_PROFILE_RELEASE|CARGO_BUILD_JOBS|CARGO_TARGET_DIR|CARGO_INCREMENTAL|CFLAGS_wasm32|CC_SHELL)' | LC_ALL=C sort
  echo "CARGO_ENCODED_RUSTFLAGS=$(printf '%s' "$CARGO_ENCODED_RUSTFLAGS" | tr '\037' ' ')"
  echo "features: webgpu=$features_webgpu webgl=$features_webgl"
} > "$log.head" 2>&1

if [ "$dry" = 1 ]; then
  cat "$log.head"
  rm -f "$log.head"
  for a in $artifacts; do
    eval "f=\$features_$a"
    args=
    if compact_webgl "$a" "$f"; then
      for profile in $webgl_profiles; do args="$args --config '$profile'"; done
    fi
    echo "== would run (in $KHZ_WEB_REPO): env$unset_args cargo build$args --locked --release --target wasm32-unknown-unknown -p pin_web $(cargo_features "$f")"
  done
  echo "== then wasm-bindgen --target web --out-name pin_web, wasm-opt -Oz --reorder-functions, check_module.sh -> $out"
  [ "$tables" = 1 ] && echo "== then table builders + scripts/package.py -> $out/tables"
  exit 0
fi

# Fresh output: everything in <out> comes from this run.
# The marker of <out>.work goes last, so an interrupted cleanup is still recognised.
mkdir -p "$work"
: > "$work/.khz-web-work"
rm -rf "$out" "${work:?}"/*
rm -rf "$work"
mkdir -p "$out" "$work"
: > "$out/.khz-web-dist"
: > "$work/.khz-web-work"
mv "$log.head" "$log"

for a in $artifacts; do
  eval "f=\$features_$a"
  echo "== artifact $a: features $f" | tee -a "$log"
  t0=$(date +%s)
  fargs=$(cargo_features "$f")
  set --
  if compact_webgl "$a" "$f"; then
    for profile in $webgl_profiles; do set -- "$@" --config "$profile"; done
    echo "== $a: cargo $*" >> "$log"
  fi
  # shellcheck disable=SC2086  # unset_args and fargs are lists of words without spaces
  (cd "$KHZ_WEB_REPO" && env $unset_args cargo build "$@" --locked --release --target wasm32-unknown-unknown \
    -p pin_web $fargs) >> "$log" 2>&1 ||
    { grep -E '^error' -A 15 "$log" | head -n 60 >&2; khz_die "cargo build failed for $a (log $log)"; }
  t1=$(date +%s)
  raw=$work/$a
  rm -rf "$raw"
  mkdir -p "$raw" "$out/$a"
  cp "$tdir/wasm32-unknown-unknown/release/pin_web.wasm" "$raw/pin_web.cargo.wasm"
  wasm-bindgen --target web --out-name pin_web --out-dir "$raw" "$raw/pin_web.cargo.wasm" >> "$log" 2>&1 ||
    khz_die "wasm-bindgen failed for $a (log $log)"
  t2=$(date +%s)
  cp "$raw/pin_web.js" "$raw/pin_web.d.ts" "$out/$a/"
  # Place frequently referenced functions first after size optimisation. This
  # gives Brotli shorter recurring call indices without changing the public ABI.
  "$WO" -Oz --reorder-functions --enable-simd --enable-exception-handling --enable-bulk-memory \
    --enable-nontrapping-float-to-int --enable-sign-ext --enable-mutable-globals \
    --enable-reference-types --enable-multivalue --strip-debug --strip-producers \
    "$raw/pin_web_bg.wasm" -o "$out/$a/pin_web_bg.wasm" >> "$log" 2>&1 ||
    khz_die "wasm-opt failed for $a (log $log)"
  t3=$(date +%s)
  echo "== $a timings (s): cargo $((t1 - t0)) wasm-bindgen $((t2 - t1)) wasm-opt $((t3 - t2)); sizes (B): cargo $(khz_size "$raw/pin_web.cargo.wasm") bindgen $(khz_size "$raw/pin_web_bg.wasm") final $(khz_size "$out/$a/pin_web_bg.wasm")" >> "$log"
  sh "$here/check_module.sh" "$out/$a/pin_web_bg.wasm" "--$a" --tools "$tools" > "$work/check_$a.txt" 2>&1 || {
    cat "$work/check_$a.txt" >&2
    khz_die "check_module.sh failed for $a"
  }
  tee -a "$log" < "$work/check_$a.txt"
done

if [ "$tables" = 1 ]; then
  # The table builds are native: run them without the wasm32 rustflags and C flags.
  (
    unset CARGO_ENCODED_RUSTFLAGS CC_SHELL_ESCAPED_FLAGS CFLAGS_wasm32_unknown_unknown
    build_tables
  )
fi

# The player and AudioWorklet are part of both distributions. The worklet
# is a separate cdylib with a small C ABI and no wasm-bindgen glue.
mkdir -p "$out/audio"
cp "$KHZ_WEB_REPO"/crates/pin_web/www/* "$out/"
cp "$KHZ_WEB_REPO"/crates/pin_web_audio/www/*.js "$out/audio/"
# shellcheck disable=SC2086  # unset_args is a list of env -u arguments
(cd "$KHZ_WEB_REPO" && env $unset_args cargo build --locked --release \
  --target wasm32-unknown-unknown -p pin_web_audio) >> "$log" 2>&1 ||
  { tail -n 20 "$log" >&2; khz_die "cargo build failed for pin_web_audio (log $log)"; }
cp "$tdir/wasm32-unknown-unknown/release/pin_web_audio.wasm" "$out/audio/"

# SHA256SUMS: every file of <out> (the .khz-web-dist marker excepted), sorted by path.
(cd "$out" && find . -type f ! -name SHA256SUMS ! -name .khz-web-dist) | sed 's|^\./||' | LC_ALL=C sort > "$work/files.txt"
: > "$work/SHA256SUMS"
while IFS= read -r f; do
  printf '%s  %s\n' "$(khz_sha256 "$out/$f")" "$f" >> "$work/SHA256SUMS"
done < "$work/files.txt"
mv "$work/SHA256SUMS" "$out/SHA256SUMS"
{
  echo "== SHA256SUMS"
  cat "$out/SHA256SUMS"
} >> "$log"
cat "$out/SHA256SUMS"
echo "built $out (log $log)"
