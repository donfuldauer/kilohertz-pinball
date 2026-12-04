#!/usr/bin/env bash
# KP-072 (#166), REQ-WEB-005 / REQ-WEB-011 / D9: the build output must not
# depend on the file system's directory order. The repository (without
# target/ and .git) is copied twice, once onto the scratch file system (ext4
# here) and once onto tmpfs (/dev/shm); its third_party/lua-src tree is created
# file by file so that an unsorted listing of lua-5.4.9/ gives the .c files in
# different orders (on tmpfs they are created in reversed order if the natural
# orders agree). The audit module (build_module.sh of each copy) is built from
# each copy with the same relative layout: the scratch crate is <root> itself,
# with <root>/repo and <root>/target below it (cargo hashes a path dependency
# by its path relative to the workspace root only when it lies inside that
# root, otherwise by its absolute path, which would change every symbol hash),
# and <root> remapped to
# /khz (rustc --remap-path-prefix through rustc_remap.sh, which keeps the
# flag out of cargo's -C metadata hash; clang -ffile-prefix-map). Pass = identical module bytes (sha256) and Lua archive
# members (file names without cc's per-directory hash prefix) in
# lexicographic order and in the same order in both builds.
#
# usage: order_independence.sh
# env: WASI_SDK (required), KHZ_WASI_SYSROOT (default $WASI_SDK/share/wasi-sysroot),
#      KHZ_SPEC_SCRATCH (ext4 side, default ${CARGO_TARGET_DIR:-<repo>/target}/khz072_spec),
#      KHZ_TMPFS (tmpfs side, default /dev/shm), KHZ_KEEP_TMPFS=1 keeps the tmpfs copy.
set -uo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
REPO=$(cd "$HERE/../../../.." && pwd)
SCRATCH=${KHZ_SPEC_SCRATCH:-${CARGO_TARGET_DIR:-$REPO/target}/khz072_spec}
TMPFS=${KHZ_TMPFS:-/dev/shm}
: "${WASI_SDK:?set WASI_SDK to the wasi-sdk 32 install}"
export KHZ_WASI_SYSROOT=${KHZ_WASI_SYSROOT:-$WASI_SDK/share/wasi-sysroot}
AR=$WASI_SDK/bin/llvm-ar
SRC=$REPO/third_party/lua-src
A=$SCRATCH/order/a
B=$TMPFS/khz072_order_$(id -u)/b
fail() { echo "ORDER_INDEPENDENCE: FAIL: $*"; exit 1; }
cleanup() { [ "${KHZ_KEEP_TMPFS:-0}" = 1 ] || rm -rf "$TMPFS/khz072_order_$(id -u)"; }
trap cleanup EXIT

mkdir -p "$SCRATCH" "$TMPFS/khz072_order_$(id -u)"
echo "== file systems: A on $(stat -f -c %T "$SCRATCH"), B on $(stat -f -c %T "$TMPFS")"
rm -rf "$A" "$B"; mkdir -p "$A" "$B"

# copy_tree <dst> <order>: copies lua-src (no target/), creating the files of
# every directory in sorted (fwd) or reversed (rev) name order.
copy_tree() {
  local dst=$1 order=$2 sortflag=""
  [ "$order" = rev ] && sortflag=-r
  (cd "$SRC" && find . -path ./target -prune -o -type d -print | LC_ALL=C sort) \
    | while read -r d; do mkdir -p "$dst/$d"; done
  (cd "$SRC" && find . -path ./target -prune -o -type f -print | LC_ALL=C sort $sortflag) \
    | while read -r f; do cp -p "$SRC/$f" "$dst/$f"; done
}
listing() { ls -U "$1/repo/third_party/lua-src/lua-5.4.9" | grep '\.c$' | tr '\n' ' '; }

for r in "$A" "$B"; do
  mkdir -p "$r/repo"
  tar -C "$REPO" --exclude=./target --exclude=./.git --exclude=./third_party/lua-src -cf - . \
    | tar -C "$r/repo" -xf - || fail "copy failed"
done
copy_tree "$A/repo/third_party/lua-src" fwd
copy_tree "$B/repo/third_party/lua-src" fwd
la=$(listing "$A"); lb=$(listing "$B")
if [ "$la" = "$lb" ]; then
  echo "   natural orders agree; recreating B's lua-src in reversed order"
  rm -rf "$B/repo/third_party/lua-src"; copy_tree "$B/repo/third_party/lua-src" rev; lb=$(listing "$B")
fi
echo "A ls -U lua-5.4.9/*.c: $la"
echo "B ls -U lua-5.4.9/*.c: $lb"
[ "$la" != "$lb" ] || fail "could not make the two listings differ"
echo "sorted:                $(ls "$A/repo/third_party/lua-src/lua-5.4.9" | grep '\.c$' | tr '\n' ' ')"
diff -r "$A/repo" "$B/repo" >/dev/null || fail "the two copies differ in content"
# HOOK: after-copy (scratch mutation checks insert edits here)

# One wrapper path for both builds (see rustc_remap.sh).
export KHZ_RUSTC_WRAPPER=$HERE/rustc_remap.sh
build() { # build <root>: prints the module path
  "$1/repo/third_party/lua-src/khz-wasm/spec/build_module.sh" \
    "$1/repo/third_party/lua-src" "$1" "$1/target" "$1" | tail -1
}
echo "== build A"; WA=$(build "$A") || fail "build A failed"
echo "== build B"; WB=$(build "$B") || fail "build B failed"

lua_archive() { # the Lua static library of the wasm32 build under <root>/target
  find "$1/target/wasm32-unknown-unknown/release/build" -name 'liblua*.a' | LC_ALL=C sort
}
# HOOK: after-build (scratch mutation checks insert edits here)
status=0
for r in A B; do
  root=$A; [ $r = B ] && root=$B
  n=$(lua_archive "$root" | wc -l)
  [ "$n" = 1 ] || { echo "$r: expected one Lua archive, found $n"; status=1; continue; }
  ar=$(lua_archive "$root")
  "$AR" t "$ar" > "$SCRATCH/order/members_$r.txt"
  echo "$r archive ${ar#$root/}: $(tr '\n' ' ' < "$SCRATCH/order/members_$r.txt")"
  # cc names each object <hash of its source directory>-<file>.o; the hash
  # depends on the absolute path, so order and compare on the file name.
  sed 's/^[0-9a-f]\{16\}-//' "$SCRATCH/order/members_$r.txt" > "$SCRATCH/order/m_$r.txt"
  if LC_ALL=C sort -c "$SCRATCH/order/m_$r.txt" 2>/dev/null; then
    echo "$r archive members: lexicographic"
  else
    echo "$r archive members: NOT in lexicographic order"; status=1
  fi
done
if [ $status = 0 ]; then
  if diff -u "$SCRATCH/order/m_A.txt" "$SCRATCH/order/m_B.txt"; then
    echo "archive member order: identical"
  else
    echo "archive member order: DIFFERS"; status=1
  fi
fi
ha=$(sha256sum "$WA" | cut -d' ' -f1); hb=$(sha256sum "$WB" | cut -d' ' -f1)
echo "A module sha256 $ha size $(stat -c %s "$WA")"
echo "B module sha256 $hb size $(stat -c %s "$WB")"
if [ "$ha" = "$hb" ]; then echo "module bytes: identical"; else echo "module bytes: DIFFER"; status=1; fi
[ $status = 0 ] || fail "see above"
echo "ORDER_INDEPENDENCE: PASS"
