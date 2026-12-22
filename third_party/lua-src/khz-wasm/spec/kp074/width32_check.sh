#!/bin/sh
# KHZ 33 and KHZ 35 (#168 KP-074): 32-bit checks of the patched Lua with the
# host's clang, no 32-bit libc or wasi-sdk needed.
#  1. KHZ 33: every Lua source compiles (-fsyntax-only, -Wall -Wextra, no
#     warning) for wasm32 and for i386 with 8-byte double alignment (the
#     wasm32 struct layout), so the compile-time size checks in lstate.c
#     hold there (same-size element types, LP64 constants).
#  2. KHZ 35: width32.c, a freestanding i386 program including lstrlib.c and
#     lutf8lib.c, runs the position helpers on a 32-bit size_t (Linux with
#     32-bit syscall support).
# usage: width32_check.sh [lua-source-dir]   (default: ../../../lua-5.4.9)
set -eu
here=$(cd "$(dirname "$0")" && pwd)
lua=${1:-$here/../../../lua-5.4.9}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
# glibc's x86_64 headers serve for syntax only; gnu/stubs-32.h is all they
# miss for a 32-bit target.
mkdir -p "$tmp/inc/gnu" && : > "$tmp/inc/gnu/stubs-32.h"
inc="-isystem $tmp/inc -isystem /usr/include/x86_64-linux-gnu -isystem /usr/include"
for t in "wasm32-unknown-unknown" "i386-linux-gnu -malign-double"; do
  # shellcheck disable=SC2086
  out=$(cd "$lua" && clang --target=$t $inc -std=gnu99 -Wall -Wextra \
    -DLUA_COMPAT_5_3 -D_WASI_EMULATED_SIGNAL -fsyntax-only \
    $(ls l*.c | grep -v -e '^lua.c$' -e '^luac.c$') 2>&1) || { echo "$out"; exit 1; }
  [ -z "$out" ] || { echo "$out"; exit 1; }
  echo "syntax ok: $t"
done
# shellcheck disable=SC2086
clang --target=i386-linux-gnu -malign-double -O1 -ffreestanding \
  -fno-stack-protector $inc -I"$lua" -DLUA_COMPAT_5_3 -ffunction-sections \
  -fdata-sections -nostdlib -static -Wl,--gc-sections \
  -o "$tmp/width32" "$here/width32.c"
if "$tmp/width32"; then echo "KHZ 35 width32: ok"; else
  echo "KHZ 35 width32: $? check(s) failed"; exit 1; fi
