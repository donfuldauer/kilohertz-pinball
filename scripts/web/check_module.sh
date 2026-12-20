#!/bin/sh
# shellcheck source-path=SCRIPTDIR
# Check one optimised browser engine module (#178 KP-084; design W20).
#
# usage: sh scripts/web/check_module.sh MODULE.wasm [--webgpu | --webgl | --max-brotli BYTES]
#                                       [--glue-module NAME] [--tools DIR]
#   --webgpu            brotli budget 3.0 MiB (3145728 bytes): the WebGPU artifact
#   --webgl             brotli budget 3.5 MiB (3670016 bytes): the WebGL2 artifact
#                       (#565: each raised by 0.5 MiB, which the modules had reached; at
#                       least 15 % headroom over the measured 2610768 / 3145609 bytes)
#   --max-brotli BYTES  an explicit brotli budget (the last budget option wins); with no budget
#                       option the size is printed and not checked
#   --glue-module NAME  the only allowed import module (default ./pin_web_bg.js, the wasm-bindgen
#                       glue of `--out-name pin_web`)
#   --tools DIR         fetch_tools.sh install root (default: $KHZ_WEB_TOOLS, else
#                       <repo>/target/web-tools); wasm-tools is taken from there, else from PATH
#
# Every check runs; each failure prints "FAIL <check>: <reason>" and the exit code is 1:
#   validate       wasm-tools validate with the pinned feature list (no relaxed-simd, no
#                  threads, no memory64, no gc)
#   imports        any import from a module other than the glue, any env.* or wasi_* import
#                  (rustc turns an undefined C symbol into a silent env import)
#   exceptions     any try_table (exnref EH), or legacy try mixed with try_table (JavaScriptCore
#                  rejects mixed modules); legacy try/catch only is accepted
#   relaxed-simd   any relaxed-SIMD opcode
#   size           brotli (quality 11, lgwin 24, Node's zlib) above the budget
# The last line is "CHECK MODULE: PASS <module>" or "CHECK MODULE: FAIL <module> (<checks>)".
# Exit codes: 0 pass; 1 a check failed; 2 usage or missing tool.
set -eu
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
. "$here/lib.sh"

FEATURES=mvp,simd,exceptions,legacy-exceptions,bulk-memory,saturating-float-to-int,sign-extension,mutable-global,reference-types,multi-value
module=""
budget=""
budget_name=""
glue=./pin_web_bg.js
tools=${KHZ_WEB_TOOLS:-}
while [ $# -gt 0 ]; do
  case $1 in
    --webgpu) budget=3145728; budget_name="WebGPU 3.0 MiB"; shift ;;
    --webgl) budget=3670016; budget_name="WebGL2 3.5 MiB"; shift ;;
    --max-brotli)
      [ $# -ge 2 ] || khz_die "--max-brotli needs a byte count" 2
      case $2 in '' | *[!0-9]*) khz_die "--max-brotli needs a byte count, got: $2" 2 ;; esac
      budget=$2
      budget_name="$2 bytes"
      shift 2
      ;;
    --glue-module)
      [ $# -ge 2 ] || khz_die "--glue-module needs a name" 2
      glue=$2
      shift 2
      ;;
    --tools)
      [ $# -ge 2 ] || khz_die "--tools needs a directory" 2
      tools=$2
      shift 2
      ;;
    -h | --help) awk 'NR > 2 && /^#/ { print; next } NR > 2 { exit }' "$0"; exit 0 ;;
    -*) khz_die "unknown argument: $1" 2 ;;
    *)
      [ -z "$module" ] || khz_die "only one module per run (got $module and $1)" 2
      module=$1
      shift
      ;;
  esac
done
[ -n "$module" ] || khz_die "usage: check_module.sh MODULE.wasm [--webgpu | --webgl | --max-brotli BYTES]" 2
[ -f "$module" ] || khz_die "no such file: $module" 2
command -v node >/dev/null 2>&1 || khz_die "Node 22 not found" 2

# wasm-tools: the pinned one from fetch_tools.sh when present, else PATH.
[ -n "$tools" ] || tools=$here/../../target/web-tools
WT=""
if [ -f "$tools/tools.env" ]; then
  # shellcheck source=/dev/null
  . "$tools/tools.env"
  if [ -n "${KHZ_CARGO_TOOLS:-}" ] && [ -x "$KHZ_CARGO_TOOLS/bin/wasm-tools" ]; then
    WT=$KHZ_CARGO_TOOLS/bin/wasm-tools
  fi
fi
if [ -z "$WT" ]; then
  WT=$(command -v wasm-tools 2>/dev/null) || khz_die "wasm-tools not found: run scripts/web/fetch_tools.sh" 2
fi

work=$(mktemp -d "${TMPDIR:-/tmp}/khz-check-module.XXXXXX") || khz_die "mktemp failed" 2
trap 'rm -rf "$work"' EXIT
failed=""
fail() { # check reason
  echo "FAIL $1: $2"
  case " $failed " in *" $1 "*) ;; *) failed="$failed${failed:+ }$1" ;; esac
}

# validate
if "$WT" validate --features="$FEATURES" "$module" > "$work/validate.txt" 2>&1; then
  echo "ok   validate: wasm-tools validate --features=$FEATURES"
else
  fail validate "wasm-tools validate --features=$FEATURES: $(head -n 6 "$work/validate.txt" | tr '\n' ' ' | tr -s ' ')"
fi

# The text form serves the import, exception-handling and relaxed-SIMD checks. It is printed
# without validation, so a module that fails validation still gets these checks.
if "$WT" print "$module" > "$work/module.wat" 2> "$work/print.err"; then
  # imports: one "(import "module" "name" ..." line each in wasm-tools' text form
  grep -E '^[[:space:]]*\(import "' "$work/module.wat" > "$work/imports.txt" || true
  n_imp=$(wc -l < "$work/imports.txt" | tr -d ' \t')
  awk -v g="$glue" '
    {
      # the first quoted string after "(import " is the module name
      s = $0; sub(/^[[:space:]]*\(import "/, "", s); m = s; sub(/".*$/, "", m)
      if (m != g || m ~ /^(env|wasi_.*)$/) print
    }' "$work/imports.txt" > "$work/bad_imports.txt"
  n_bad=$(wc -l < "$work/bad_imports.txt" | tr -d ' \t')
  n_envwasi=$(grep -cE '^[[:space:]]*\(import "(env|wasi_[^"]*)"' "$work/imports.txt" || true)
  if [ "$n_bad" -eq 0 ]; then
    echo "ok   imports: $n_imp, all from $glue"
  else
    fail imports "$n_bad of $n_imp imports are not from $glue ($n_envwasi env/wasi_*): $(head -n 3 "$work/bad_imports.txt" | sed 's/^[[:space:]]*//' | tr '\n' ' ')"
  fi

  # exceptions: instruction lines are indented opcode lines in wasm-tools' flat text form
  n_try=$(grep -cE '^[[:space:]]+try([[:space:]]|$)' "$work/module.wat" || true)
  n_tt=$(grep -cE '^[[:space:]]+try_table([[:space:]]|$)' "$work/module.wat" || true)
  n_tref=$(grep -cE '^[[:space:]]+throw_ref([[:space:]]|$)' "$work/module.wat" || true)
  if [ "$n_tt" -gt 0 ] && [ "$n_try" -gt 0 ]; then
    fail exceptions "legacy try ($n_try) mixed with try_table ($n_tt): JavaScriptCore rejects mixed modules"
  elif [ "$n_tt" -gt 0 ] || [ "$n_tref" -gt 0 ]; then
    fail exceptions "try_table ($n_tt) / throw_ref ($n_tref): exnref exception handling; legacy EH only"
  else
    echo "ok   exceptions: legacy try $n_try, try_table 0"
  fi

  # relaxed-simd
  grep -E '^[[:space:]]+[a-z0-9]+x[0-9]+\.relaxed_' "$work/module.wat" > "$work/relaxed.txt" || true
  n_rel=$(wc -l < "$work/relaxed.txt" | tr -d ' \t')
  if [ "$n_rel" -eq 0 ]; then
    echo "ok   relaxed-simd: none"
  else
    fail relaxed-simd "$n_rel relaxed-SIMD instructions: $(sed 's/^[[:space:]]*//' "$work/relaxed.txt" | awk '{print $1}' | sort -u | tr '\n' ' ')"
  fi
else
  msg="wasm-tools print failed: $(head -n 2 "$work/print.err" | tr '\n' ' ')"
  fail imports "$msg"
  fail exceptions "$msg"
  fail relaxed-simd "$msg"
fi

# size: raw and brotli (quality 11, lgwin 24, as the spikes measured)
sizes=$(node -e '
const fs = require("fs"); const zlib = require("zlib");
const b = fs.readFileSync(process.argv[1]);
const br = zlib.brotliCompressSync(b, { params: {
  [zlib.constants.BROTLI_PARAM_QUALITY]: 11,
  [zlib.constants.BROTLI_PARAM_LGWIN]: 24,
  [zlib.constants.BROTLI_PARAM_SIZE_HINT]: b.length } });
console.log(b.length + " " + br.length);' "$module") || khz_die "Node brotli failed" 2
raw=${sizes% *}
brotli=${sizes#* }
mib() { awk -v b="$1" 'BEGIN { printf "%.3f", b / 1048576 }'; }
if [ -z "$budget" ]; then
  echo "ok   size: raw $raw B ($(mib "$raw") MiB), brotli $brotli B ($(mib "$brotli") MiB); no budget given"
elif [ "$brotli" -le "$budget" ]; then
  echo "ok   size: raw $raw B ($(mib "$raw") MiB), brotli $brotli B ($(mib "$brotli") MiB) <= $budget_name"
else
  fail size "brotli $brotli B ($(mib "$brotli") MiB) > $budget_name ($budget B); raw $raw B"
fi

if [ -n "$failed" ]; then
  echo "CHECK MODULE: FAIL $module ($failed)"
  exit 1
fi
echo "CHECK MODULE: PASS $module"
