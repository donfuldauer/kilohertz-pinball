#!/bin/sh
# shellcheck source-path=SCRIPTDIR
# Fetch and verify the pinned browser build tools for this build host (#178 KP-084; D43,
# REQ-WEB-026, design W20; build recipe step 2).
#
# usage: sh scripts/web/fetch_tools.sh [--tools DIR] [--lock FILE] [--platform KEY] [--print]
#                                      [--node] [--no-cargo] [--no-smoke]
#   --tools DIR     install root (default: $KHZ_WEB_TOOLS, else <repo>/target/web-tools)
#   --lock FILE     pin file (default: tools.lock next to this script)
#   --platform KEY  linux-x86_64 | darwin-arm64 | darwin-x86_64 (default: detected by lib.sh);
#                   another host's key needs --no-smoke (its binaries cannot run here)
#   --print         validate the pin file, print the pins selected for the platform, exit
#   --node          also fetch the pinned Node (otherwise Node 22 must already be on PATH)
#   --no-cargo      skip the `cargo install` tools (wasm-bindgen-cli, wasm-tools)
#   --no-smoke      do not run the fetched binaries once with --version
# env: KHZ_WEB_MIRROR  directory or URL prefix to fetch the archives from by file name instead
#                      of their upstream URL (CI cache, offline tests); the pins are checked
#                      either way. Archives are always fetched with curl (a directory becomes a
#                      file:// URL).
#      KHZ_KEEP_DL=1   keep the verified archives in <tools>/dl after extraction.
#
# Steps: pick the platform key (exit 3 on an unsupported host); validate every tools.lock line
# (a malformed line stops the script before anything is fetched); download each archive of the
# key with curl into <tools>/dl/; accept it only when its sha256 AND its size equal the pin,
# otherwise delete it and extract nothing (exit 1); extract it into a fresh staging directory and
# move its top directory to <tools>/<platform>/<topdir>; on macOS (uname -s = Darwin) remove
# com.apple.quarantine from the extracted tree; `cargo install --locked` wasm-bindgen-cli and
# wasm-tools into <tools>/cargo (skipped when the installed --version already matches); run
# every fetched binary once with --version (a binary that does not run fails the script); write
# <tools>/tools.env (sourced by build_web.sh). A verified extraction is recorded in
# <tools>/<platform>/<topdir>.sha256, so a second run downloads nothing.
# Exit codes: 0 every selected tool verified; 1 failure; 2 usage; 3 unsupported build host.
set -eu
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
. "$here/lib.sh"

tools=${KHZ_WEB_TOOLS:-}
lock=$here/tools.lock
platform=""
mode=fetch
want_node=0
want_cargo=1
smoke=1
while [ $# -gt 0 ]; do
  case $1 in
    --tools)
      [ $# -ge 2 ] || khz_die "--tools needs a directory" 2
      tools=$2
      shift 2
      ;;
    --lock)
      [ $# -ge 2 ] || khz_die "--lock needs a file" 2
      lock=$2
      shift 2
      ;;
    --platform)
      [ $# -ge 2 ] || khz_die "--platform needs a key" 2
      platform=$2
      shift 2
      ;;
    --print) mode=print; shift ;;
    --node) want_node=1; shift ;;
    --no-cargo) want_cargo=0; shift ;;
    --no-smoke) smoke=0; shift ;;
    -h | --help) awk 'NR > 2 && /^#/ { print; next } NR > 2 { exit }' "$0"; exit 0 ;;
    *) khz_die "unknown argument: $1" 2 ;;
  esac
done

if [ -z "$platform" ]; then
  platform=$(khz_platform) || exit 3
fi
case $platform in
  linux-x86_64 | darwin-arm64 | darwin-x86_64) ;;
  *) khz_die "unknown platform key: $platform (linux-x86_64, darwin-arm64, darwin-x86_64)" 2 ;;
esac
[ -f "$lock" ] || khz_die "pin file not found: $lock"

# Validate the whole pin file (every line, every platform) before anything is fetched. A line
# that is not a comment must have the 9 columns with well-formed values; the error names the
# line. Untrusted input: nothing of a malformed file is used.
lock_errors=$(awk '
  function bad(msg) { printf "%s:%d: %s\n", FILENAME, FNR, msg; nbad++ }
  /^[[:space:]]*#/ || NF == 0 { next }
  {
    if (NF != 9) { bad("expected 9 columns (tool platform kind version sha256 bytes topdir url upstream_checksum), got " NF); next }
    if ($1 !~ /^[a-z0-9][a-z0-9-]*$/) bad("bad tool name: " $1)
    if ($2 !~ /^(linux-x86_64|darwin-arm64|darwin-x86_64|any)$/) bad("bad platform: " $2)
    if ($4 !~ /^[0-9A-Za-z][0-9A-Za-z._+-]*$/) bad("bad version: " $4)
    if ($5 !~ /^[0-9a-f]+$/ || length($5) != 64) bad("sha256 must be 64 lower-case hex digits: " $5)
    if ($8 !~ /^https:\/\/[A-Za-z0-9.-]+\/[!-~]*$/) bad("url must be https: " $8)
    if ($9 != "none" && $9 !~ /^https:\/\/[A-Za-z0-9.-]+\/[!-~]*$/) bad("upstream_checksum must be none or an https url: " $9)
    if ($3 == "archive") {
      if ($2 == "any") bad("an archive needs a platform key, not any")
      if ($6 !~ /^[1-9][0-9]*$/) bad("archive bytes must be a positive integer: " $6)
      if ($7 !~ /^[A-Za-z0-9][A-Za-z0-9._+-]*$/) bad("bad topdir: " $7)
      if ($8 !~ /\.tar\.gz$/) bad("archive url must end in .tar.gz: " $8)
      if (seen[$1 SUBSEP $2]++) bad("duplicate pin for " $1 " " $2)
    } else if ($3 == "cargo") {
      if ($2 != "any") bad("a cargo tool has platform any")
      if ($6 != "-" || $7 != "-") bad("a cargo tool has bytes and topdir -")
      if ($1 !~ /^(wasm-bindgen-cli|wasm-tools)$/) bad("unknown cargo tool: " $1)
      if (seen[$1]++) bad("duplicate pin for " $1)
    } else {
      bad("kind must be archive or cargo: " $3)
    }
  }
  END { exit nbad ? 1 : 0 }' "$lock") || true
[ -z "$lock_errors" ] || khz_die "malformed pin file (nothing fetched):
$lock_errors"

# Selected pins: "tool kind version sha256 bytes topdir url", one per line.
pins() {
  awk -v p="$platform" -v node="$want_node" -v cargo="$want_cargo" '
    /^[[:space:]]*#/ || NF == 0 { next }
    ($2 == p || $2 == "any") {
      if ($1 == "node" && node != 1) next
      if ($3 == "cargo" && cargo != 1) next
      print $1, $3, $4, $5, $6, $7, $8
    }' "$lock"
}
if [ "$mode" = print ]; then
  echo "platform $platform"
  pins
  exit 0
fi
[ -n "$(pins | awk '$2 == "archive"')" ] || khz_die "no archive pins for $platform in $lock"

if [ -z "$tools" ]; then
  repo=$(khz_abs_dir "$here/../..") || khz_die "cannot resolve the repository root"
  tools=$repo/target/web-tools
fi
mkdir -p "$tools/dl" "$tools/$platform" || khz_die "cannot create $tools"
tools=$(khz_abs_dir "$tools")
command -v curl >/dev/null 2>&1 || khz_die "curl not found"
command -v tar >/dev/null 2>&1 || khz_die "tar not found"

# file:// URL of an absolute local path (only '%' and ' ' need escaping for curl here).
file_url() {
  printf 'file://%s' "$(printf '%s' "$1" | sed -e 's/%/%25/g' -e 's/ /%20/g')"
}

# fetch_archive TOOL VERSION SHA256 BYTES TOPDIR URL
fetch_archive() {
  f_tool=$1
  f_ver=$2
  f_sha=$3
  f_bytes=$4
  f_top=$5
  f_url=$6
  f_dest=$tools/$platform/$f_top
  f_stamp=$f_dest.sha256
  if [ -d "$f_dest" ] && [ -f "$f_stamp" ] && [ "$(cat "$f_stamp")" = "$f_sha" ]; then
    echo "ok   $f_tool $f_ver ($platform) already verified: $f_dest"
    return 0
  fi
  f_name=${f_url##*/}
  f_arc=$tools/dl/$f_name
  f_src=$f_url
  if [ -n "${KHZ_WEB_MIRROR:-}" ]; then
    case $KHZ_WEB_MIRROR in
      http://* | https://* | file://*) f_src=${KHZ_WEB_MIRROR%/}/$f_name ;;
      *)
        f_mirror=$(khz_abs_dir "$KHZ_WEB_MIRROR") || khz_die "KHZ_WEB_MIRROR is not a directory: $KHZ_WEB_MIRROR"
        f_src=$(file_url "$f_mirror/$f_name")
        ;;
    esac
  fi
  if [ ! -f "$f_arc" ]; then
    echo "get  $f_tool $f_ver ($platform) from $f_src"
    rm -f "$f_arc.part"
    if ! curl -fsSL --retry 3 --connect-timeout 30 --max-time 3600 -o "$f_arc.part" "$f_src"; then
      rm -f "$f_arc.part"
      khz_die "download failed: $f_src"
    fi
    mv "$f_arc.part" "$f_arc"
  fi
  f_got=$(khz_sha256 "$f_arc")
  f_size=$(khz_size "$f_arc")
  if [ "$f_got" != "$f_sha" ] || [ "$f_size" != "$f_bytes" ]; then
    rm -f "$f_arc"
    khz_die "checksum mismatch for $f_name: got sha256 $f_got ($f_size bytes), pinned $f_sha ($f_bytes bytes); archive deleted, nothing extracted"
  fi
  echo "sha256 OK $f_name $f_got ($f_size bytes)"
  f_stage=$(mktemp -d "$tools/.stage.XXXXXX") || khz_die "mktemp failed in $tools"
  if ! tar -xzf "$f_arc" -C "$f_stage"; then
    rm -rf "$f_stage"
    khz_die "extract failed: $f_arc"
  fi
  if [ ! -d "$f_stage/$f_top" ]; then
    rm -rf "$f_stage"
    khz_die "archive $f_name has no top directory $f_top"
  fi
  rm -rf "$f_dest" "$f_stamp"
  mv "$f_stage/$f_top" "$f_dest"
  rm -rf "$f_stage"
  # curl sets no quarantine attribute, but an archive copied in by hand (or a mirror filled by a
  # browser download) may carry one, and Gatekeeper would then block the unsigned binaries.
  if [ "$(uname -s 2>/dev/null)" = Darwin ]; then
    if command -v xattr >/dev/null 2>&1; then
      xattr -dr com.apple.quarantine "$f_dest" 2>/dev/null || true
    else
      khz_note "note: xattr not found; com.apple.quarantine not removed from $f_dest"
    fi
  fi
  printf '%s\n' "$f_sha" > "$f_stamp"
  [ "${KHZ_KEEP_DL:-0}" = 1 ] || rm -f "$f_arc"
  echo "ok   $f_tool $f_ver ($platform) -> $f_dest"
}

# cargo_bin CRATE: the installed binary name.
cargo_bin() {
  case $1 in
    wasm-bindgen-cli) echo wasm-bindgen ;;
    *) echo "$1" ;;
  esac
}

# version_matches BINARY VERSION: `BINARY --version` names exactly VERSION.
version_matches() {
  v_out=$("$1" --version 2>/dev/null | head -n 1) || return 1
  case " $v_out " in
    *" $2 "*) return 0 ;;
    *) return 1 ;;
  esac
}

# cargo_tool CRATE VERSION
cargo_tool() {
  c_crate=$1
  c_ver=$2
  c_bin=$tools/cargo/bin/$(cargo_bin "$c_crate")
  if [ -x "$c_bin" ] && version_matches "$c_bin" "$c_ver"; then
    echo "ok   $c_crate $c_ver already installed: $c_bin"
    return 0
  fi
  command -v cargo >/dev/null 2>&1 || khz_die "cargo not found: install rustup and the pinned toolchain (1.97.0) first"
  echo "cargo install --locked $c_crate $c_ver"
  cargo install --locked --root "$tools/cargo" "$c_crate" --version "$c_ver" ||
    khz_die "cargo install $c_crate $c_ver failed"
  version_matches "$c_bin" "$c_ver" || khz_die "$c_bin does not report version $c_ver"
}

pinlist=$tools/.pins.$$
tmp_env=$tools/.tools.env.$$
trap 'rm -f "$pinlist" "$tmp_env"' EXIT
pins > "$pinlist"
{
  echo "# Generated by scripts/web/fetch_tools.sh for $platform; sourced by build_web.sh."
  echo "KHZ_WEB_PLATFORM=$(khz_shquote "$platform")"
} > "$tmp_env"
smoke_list=""
while read -r p_tool p_kind p_ver p_sha p_bytes p_top p_url; do
  case $p_kind in
    archive)
      fetch_archive "$p_tool" "$p_ver" "$p_sha" "$p_bytes" "$p_top" "$p_url"
      p_dir=$tools/$platform/$p_top
      case $p_tool in
        wasi-sdk)
          echo "KHZ_WASI_SDK=$(khz_shquote "$p_dir")" >> "$tmp_env"
          smoke_list="$smoke_list wasi-sdk:bin/clang wasi-sdk:bin/llvm-ar wasi-sdk:bin/wasm-ld"
          ;;
        binaryen)
          echo "KHZ_BINARYEN=$(khz_shquote "$p_dir")" >> "$tmp_env"
          smoke_list="$smoke_list binaryen:bin/wasm-opt"
          ;;
        node)
          echo "KHZ_NODE=$(khz_shquote "$p_dir")" >> "$tmp_env"
          smoke_list="$smoke_list node:bin/node"
          ;;
        *) khz_die "no binaries known for archive tool $p_tool" ;;
      esac
      ;;
    cargo)
      cargo_tool "$p_tool" "$p_ver"
      smoke_list="$smoke_list cargo:bin/$(cargo_bin "$p_tool")"
      ;;
    *) khz_die "unknown kind $p_kind in $lock" ;;
  esac
done < "$pinlist"
[ "$want_cargo" = 1 ] && echo "KHZ_CARGO_TOOLS=$(khz_shquote "$tools/cargo")" >> "$tmp_env"

if [ "$smoke" = 1 ]; then
  # Run every fetched binary once: catches a wrong architecture, a missing bundled library, an
  # unsigned or quarantined binary the kernel or Gatekeeper kills, before the build does.
  for s in $smoke_list; do
    s_tool=${s%%:*}
    s_rel=${s#*:}
    case $s_tool in
      cargo) s_bin=$tools/cargo/$s_rel ;;
      *) s_bin=$tools/$platform/$(awk -v t="$s_tool" -v p="$platform" '!/^[[:space:]]*#/ && $1 == t && $2 == p { print $7 }' "$lock")/$s_rel ;;
    esac
    [ -x "$s_bin" ] || khz_die "smoke FAIL $s_tool: $s_bin is missing or not executable"
    if s_out=$("$s_bin" --version 2>&1) && [ -n "$s_out" ]; then
      echo "smoke OK   $s_rel: $(printf '%s\n' "$s_out" | head -n 1)"
    else
      khz_die "smoke FAIL $s_tool: '$s_bin --version' did not run: $(printf '%s\n' "$s_out" | head -n 3 | tr '\n' ' ')"
    fi
  done
fi
mv "$tmp_env" "$tools/tools.env"
echo "tools for $platform verified; environment in $tools/tools.env"
