#!/bin/sh
# shellcheck shell=sh
# Shared helpers of the browser build scripts in scripts/web/ (#178 KP-084; D43, REQ-WEB-026,
# design W20). Sourced by fetch_tools.sh, build_web.sh, check_module.sh and size_report.sh; it
# only defines khz_* functions.
#
# POSIX sh only, so macOS /bin/sh (bash 3.2), dash, bash --posix and busybox sh all run it. No
# GNU-only tools or flags: no sha256sum-only hashing, nproc, realpath, readlink -f, stat -c,
# sed -i/-r, grep -P, date -d or xargs -r. Every path is quoted.
#
# Supported build hosts: Linux x86_64 (incl. WSL2), macOS arm64 and macOS x86_64. Any other host
# stops with a message and exit code 3 (khz_require_platform).

# khz_die MESSAGE [EXIT_CODE]: print "error: MESSAGE" on stderr and exit (default 1).
khz_die() {
  printf 'error: %s\n' "$1" >&2
  exit "${2:-1}"
}

# khz_note MESSAGE...: one line on stderr.
khz_note() {
  printf '%s\n' "$*" >&2
}

# khz_abs_dir DIR: the physical absolute path of an existing directory (symlinks resolved, e.g.
# macOS /tmp -> /private/tmp). Fails when DIR is not a directory.
khz_abs_dir() {
  (CDPATH='' cd -- "$1" 2>/dev/null && pwd -P) || return 1
}

# khz_platform: print the build-host platform key, the column 2 of tools.lock:
#   Linux  + x86_64           -> linux-x86_64
#   Darwin + arm64            -> darwin-arm64
#   Darwin + x86_64           -> darwin-x86_64, except under Rosetta 2 (an x86_64 shell on Apple
#                                silicon: `sysctl -n sysctl.proc_translated` prints 1) -> darwin-arm64
# Anything else (Linux/aarch64, MINGW/MSYS/Cygwin, FreeBSD, ...) prints a message on stderr and
# returns 3.
khz_platform() {
  khz_s=$(uname -s 2>/dev/null) || khz_s=unknown
  khz_m=$(uname -m 2>/dev/null) || khz_m=unknown
  case "$khz_s:$khz_m" in
    Linux:x86_64 | Linux:amd64)
      echo linux-x86_64
      ;;
    Darwin:arm64 | Darwin:aarch64)
      echo darwin-arm64
      ;;
    Darwin:x86_64)
      if [ "$(sysctl -n sysctl.proc_translated 2>/dev/null)" = 1 ]; then
        khz_note "note: x86_64 shell under Rosetta 2 on Apple silicon: using the darwin-arm64 tools"
        echo darwin-arm64
      else
        echo darwin-x86_64
      fi
      ;;
    MINGW* | MSYS* | CYGWIN* | Windows*)
      khz_note "error: unsupported build host $khz_s/$khz_m: Windows is not a build host for the web version; use WSL2 (Linux x86_64)"
      return 3
      ;;
    *)
      khz_note "error: unsupported build host $khz_s/$khz_m; supported: Linux x86_64 (incl. WSL2), macOS arm64 (Apple silicon), macOS x86_64 (Intel)"
      return 3
      ;;
  esac
}

# khz_require_platform: print the platform key, or exit 3 (with khz_platform's message).
khz_require_platform() {
  khz_platform || exit 3
}

# khz_sha256 FILE: lower-case hex sha256 of FILE. Tries Node (a prerequisite of the web build)
# first, then `shasum -a 256` (macOS base system), then `sha256sum` (GNU coreutils).
# KHZ_SHA256_TOOL=node|shasum|sha256sum forces one (tests).
khz_sha256() {
  khz_t=${KHZ_SHA256_TOOL:-}
  if [ -z "$khz_t" ]; then
    if command -v node >/dev/null 2>&1; then
      khz_t=node
    elif command -v shasum >/dev/null 2>&1; then
      khz_t=shasum
    elif command -v sha256sum >/dev/null 2>&1; then
      khz_t=sha256sum
    else
      khz_die "no sha256 tool: need node, shasum or sha256sum"
    fi
  fi
  [ -f "$1" ] || khz_die "khz_sha256: no such file: $1"
  case $khz_t in
    node)
      node -e 'const h=require("crypto").createHash("sha256");const s=require("fs").createReadStream(process.argv[1]);s.on("error",(e)=>{console.error(e.message);process.exit(1)});s.on("data",(d)=>h.update(d));s.on("end",()=>console.log(h.digest("hex")))' "$1"
      ;;
    shasum)
      shasum -a 256 < "$1" | cut -c1-64
      ;;
    sha256sum)
      sha256sum < "$1" | cut -c1-64
      ;;
    *)
      khz_die "unknown KHZ_SHA256_TOOL=$khz_t"
      ;;
  esac
}

# khz_size FILE: size in bytes (wc -c pads with blanks on BSD: strip them; no stat -c).
khz_size() {
  wc -c < "$1" | tr -d ' \t'
}

# khz_ncpu: online CPU count (getconf works on glibc, musl and macOS; never nproc).
khz_ncpu() {
  khz_n=$(getconf _NPROCESSORS_ONLN 2>/dev/null) || khz_n=""
  case $khz_n in
    '' | *[!0-9]*) echo 2 ;;
    *) echo "$khz_n" ;;
  esac
}

# khz_shquote STRING: STRING as one single-quoted sh word ('it'\''s'), for generated files that
# are sourced later (tools.env) and for cc-rs's CC_SHELL_ESCAPED_FLAGS.
khz_shquote() {
  printf "'%s'" "$(printf '%s' "$1" | sed "s/'/'\\\\''/g")"
}
