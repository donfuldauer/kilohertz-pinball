#!/bin/sh
# shellcheck source-path=SCRIPTDIR
# Size report of the browser engine modules (#178 KP-084; design W20): raw, gzip -9
# and brotli (quality 11, lgwin 24) through Node's zlib, against the brotli budgets of
# (WebGPU 3.0 MiB, WebGL2 3.5 MiB; check_module.sh --webgpu / --webgl). No python, no GNU du/stat.
#
# usage: sh scripts/web/size_report.sh [DIST_DIR]        (default <repo>/target/web/dist)
#        sh scripts/web/size_report.sh NAME=FILE...        (explicit modules; NAME webgpu or
#                                                          webgl gets its budget)
# For DIST_DIR it reports <dist>/webgpu/pin_web_bg.wasm and <dist>/webgl/pin_web_bg.wasm (the
# ones that exist). Prints a Markdown table; exit 1 when a module is over its budget, 2 on a
# usage error or when no module is found.
set -eu
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
. "$here/lib.sh"

case ${1:-} in
  -h | --help) awk 'NR > 2 && /^#/ { print; next } NR > 2 { exit }' "$0"; exit 0 ;;
esac
command -v node >/dev/null 2>&1 || khz_die "Node 22 not found" 2
if [ $# -eq 0 ] || { [ $# -eq 1 ] && case $1 in *=*) false ;; *) true ;; esac; }; then
  dist=${1:-$here/../../target/web/dist}
  [ -d "$dist" ] || khz_die "no such directory: $dist (run build_web.sh first)" 2
  set --
  for a in webgpu webgl; do
    [ -f "$dist/$a/pin_web_bg.wasm" ] && set -- "$@" "$a=$dist/$a/pin_web_bg.wasm"
  done
  [ $# -gt 0 ] || khz_die "no <artifact>/pin_web_bg.wasm in $dist" 2
fi
for p in "$@"; do
  case $p in
    *=*) [ -f "${p#*=}" ] || khz_die "no such file: ${p#*=}" 2 ;;
    *) khz_die "expected NAME=FILE, got: $p" 2 ;;
  esac
done
# shellcheck disable=SC2016  # JavaScript, not shell
node -e '
const fs = require("fs"); const zlib = require("zlib");
const BUDGET = { webgpu: 3.0 * 1048576, webgl: 3.5 * 1048576 };
const M = (x) => (x / 1048576).toFixed(3);
let over = 0;
console.log("| module | raw B | raw MiB | gzip -9 MiB | brotli B | brotli MiB | budget (brotli) |");
console.log("|---|---|---|---|---|---|---|");
for (const p of process.argv.slice(1)) {
  const i = p.indexOf("="); const name = p.slice(0, i); const b = fs.readFileSync(p.slice(i + 1));
  const gz = zlib.gzipSync(b, { level: 9 }).length;
  const br = zlib.brotliCompressSync(b, { params: { [zlib.constants.BROTLI_PARAM_QUALITY]: 11,
    [zlib.constants.BROTLI_PARAM_LGWIN]: 24, [zlib.constants.BROTLI_PARAM_SIZE_HINT]: b.length } }).length;
  let verdict = "-";
  if (name in BUDGET) { const ok = br <= BUDGET[name]; if (!ok) over++; verdict = (ok ? "<= " : "OVER ") + M(BUDGET[name]) + " MiB"; }
  console.log(`| ${name} | ${b.length} | ${M(b.length)} | ${M(gz)} | ${br} | ${M(br)} | ${verdict} |`);
}
console.log(`node ${process.version}, zlib ${process.versions.zlib}, brotli ${process.versions.brotli}`);
process.exit(over ? 1 : 0);
' "$@"
