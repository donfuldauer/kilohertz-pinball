#!/bin/sh
# shellcheck source-path=SCRIPTDIR
# JavaScriptCore and SpiderMonkey parity of the browser engine module (#184 KP-090; D43 parity
# promise, REQ-WEB-024 Gate A4, REQ-WEB-002, REQ-WEB-003): the web artifact's own pin_web.js and
# pin_web_bg.wasm, run in the pinned native Linux engine shells, must give the committed goldens and the
# native reference lines. Ported from spike S10's run_engines.sh (history only); #365 KP-157 added
# the per-tick budget units (adv) and the JavaScriptCore interpreter tiers. What of the spike is
# not here, and why: docs/DECISIONS.md "#184 KP-090 — web-engines subset" and the "#365 KP-157"
# entries.
#
# usage: sh scripts/web/run_engines.sh fetch [--tools DIR] [--lock FILE]
#        sh scripts/web/run_engines.sh run [--pkg DIR] [--out DIR] [--tools DIR] [--engines LIST]
#                                          [--only LIST] [--lock FILE]
#        sh scripts/web/run_engines.sh --help
#   fetch           download the shells of engines.lock (JavaScriptCore 327409@main, SpiderMonkey
#                   160.0.1 and 153.7.0esr, JSC on x86_64 only) into <tools>/engines/dl/<name>/, accept
#                   each zip only when its sha256 AND size equal the pin AND the publisher's
#                   checksum file lists the same sha256, extract it into a fresh directory, move
#                   that to <tools>/engines/<name>/, and smoke-run `-e 'print(1)'`. Prints
#                   "sha256 OK <name> ..." and "smoke OK <name> ..." lines. A verified extraction
#                   is stamped (<tools>/engines/<name>.sha256) and not fetched again.
#   run             run the units below on every engine/tier of --engines (each unit through
#                   scripts/web/engines/job.sh, PAR at a time) and write <out>/summary.md; exit 1
#                   when any unit FAILs or has no result. Units:
#                     sim       the 20 parity cases of the fixtures' cases.txt (three tables x
#                               bot60/pat60/mb8 x Lua/rules.wasm, the CI replay fixture, the
#                               600 000-tick soak): replay_digests vs the committed compact goldens
#                               (crates/pin_web/tests/fixtures/goldens)
#                     corpus    lua_corpus (79), audit_probes (14), budget_edge (1), wasm_corpus
#                               (82) vs the native pin_web_probes lines; the 33-file hostile zip
#                               corpus vs `pin_web_probes zip_check`
#                     selftest  the startup self-test (fixture hash, glam op digests, Lua C stack)
#                     micro     the 115-op float micro-test vs the native C reference
#                     adv       the per-tick budget (D45) cases of scripts/web/engines/adv/: six Lua
#                               mixes and two Wasm mixes in the CI fixture's bundle, one input
#                               recording; every tick vs the native pin_web_headless lines, and the
#                               scripts must tilt at tick 601 (the allowance runs out there)
#                   Every engine:tier runs every unit, except jsc:nojit (the Wasm interpreter of
#                   jsc:ipint with the JavaScript JITs off as well): its sim units are only the
#                   cases of $NOJIT_SIM
#   --pkg DIR       the web artifact (default <repo>/target/web/dist/webgpu)
#   --out DIR       output directory (default <repo>/target/web-engines; emptied first)
#   --tools DIR     tools root (default $KHZ_WEB_TOOLS, else <repo>/target/web-tools); the shells
#                   live in <tools>/engines, wasm-tools (micro.wat and the adv mixes' WAT -> wasm) in
#                   <tools>/cargo/bin (sh scripts/web/fetch_tools.sh) or on PATH
#   --engines LIST  space-separated engine:tier list (default: $ENGINES, else omit jsc on ARM64 from "v8:default
#                   jsc:default jsc:bbq jsc:omg sm160:default sm160:baseline sm160:ion
#                   sm153:default sm153:baseline sm153:ion jsc:ipint jsc:nojit"); v8 = Node, the
#                   control
#   --only LIST     space-separated unit kinds (default "sim corpus selftest micro adv")
#   --lock FILE     pin file (default scripts/web/engines/engines.lock)
# env: PAR                parallel units (default 2)
#      PIN_WEB_BIN        native release binaries pin_web_fixtures, pin_web_probes and
#                         pin_web_headless (default $CARGO_TARGET_DIR/release; built with cargo
#                         when missing)
#      PIN_WEB_FIXTURES   fixtures directory (default $CARGO_TARGET_DIR/pin_web_node_fixtures;
#                         written by pin_web_fixtures when missing)
#      PIN_WEB_GOLDENS    goldens directory (default crates/pin_web/tests/fixtures/goldens)
#      KHZ_JOB_TIMEOUT    seconds per unit (default 1200)
#      NOJIT_SIM          sim cases of jsc:nojit (default "replay_table_lua apex_circuit_bot60_lua
#                         apex_circuit_bot60_wasm sky_deck_mb8_lua")
# Exit codes: 0 every unit passed (run) / every shell verified (fetch); 1 failure; 2 usage;
# 3 unsupported host (shells are available on Linux x86_64 and aarch64).
set -u
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
. "$here/lib.sh"
repo=$(CDPATH='' cd -- "$here/../.." && pwd -P)

usage() {
  sed -n '/^# usage:/,/^# 3 unsupported host/s/^# \{0,1\}//p' "$here/run_engines.sh"
}

[ $# -ge 1 ] || { usage >&2; exit 2; }
what=$1
shift
case $what in
  fetch | run) ;;
  -h | --help | help) usage; exit 0 ;;
  *) usage >&2; exit 2 ;;
esac

tools=${KHZ_WEB_TOOLS:-$repo/target/web-tools}
lock=$here/engines/engines.lock
pkg=$repo/target/web/dist/webgpu
out=$repo/target/web-engines
engines=${ENGINES:-"v8:default jsc:default jsc:bbq jsc:omg sm160:default sm160:baseline sm160:ion sm153:default sm153:baseline sm153:ion jsc:ipint jsc:nojit"}
# The engine jobs consume the Linux artifact. Their hosts differ from the
# build hosts supported by khz_require_platform (no macOS, plus ARM Linux).
case "$(uname -s):$(uname -m)" in
  Linux:x86_64 | Linux:amd64) platform=linux-x86_64 ;;
  Linux:aarch64 | Linux:arm64)
    platform=linux-aarch64
    engines=${ENGINES:-"v8:default sm160:default sm160:baseline sm160:ion sm153:default sm153:baseline sm153:ion"}
    ;;
  *) khz_die "the engine shells require Linux x86_64 or aarch64" 3 ;;
esac
only="sim corpus selftest micro adv"
nojit_sim=${NOJIT_SIM:-"replay_table_lua apex_circuit_bot60_lua apex_circuit_bot60_wasm sky_deck_mb8_lua"}
while [ $# -gt 0 ]; do
  case $1 in
    --tools) [ $# -ge 2 ] || khz_die "--tools needs a directory" 2; tools=$2; shift 2 ;;
    --lock) [ $# -ge 2 ] || khz_die "--lock needs a file" 2; lock=$2; shift 2 ;;
    --pkg) { [ $# -ge 2 ] && [ "$what" = run ]; } || khz_die "--pkg needs a directory (run only)" 2; pkg=$2; shift 2 ;;
    --out) { [ $# -ge 2 ] && [ "$what" = run ]; } || khz_die "--out needs a directory (run only)" 2; out=$2; shift 2 ;;
    --engines) { [ $# -ge 2 ] && [ "$what" = run ]; } || khz_die "--engines needs a list (run only)" 2; engines=$2; shift 2 ;;
    --only) { [ $# -ge 2 ] && [ "$what" = run ]; } || khz_die "--only needs a list (run only)" 2; only=$2; shift 2 ;;
    *) usage >&2; exit 2 ;;
  esac
done

[ -f "$lock" ] || khz_die "no pin file: $lock" 2
mkdir -p "$tools/engines" || khz_die "cannot create $tools/engines"
tools=$(khz_abs_dir "$tools") || khz_die "bad tools directory"
eng=$tools/engines

# The pins: "name version sha256 bytes url checksum_url checksum_entry kind host", validated and filtered.
pins=$(awk -v host="$platform" '
  /^[ \t]*#/ || /^[ \t]*$/ { next }
  {
    if (NF != 9) { printf "engines.lock line %d: expected 9 columns, got %d\n", NR, NF > "/dev/stderr"; bad = 1; next }
    if ($3 !~ /^[0-9a-f]+$/ || length($3) != 64) { printf "engines.lock line %d: bad sha256\n", NR > "/dev/stderr"; bad = 1 }
    if ($4 !~ /^[0-9]+$/) { printf "engines.lock line %d: bad size\n", NR > "/dev/stderr"; bad = 1 }
    if ($5 !~ /^https:\/\// || $6 !~ /^https:\/\//) { printf "engines.lock line %d: https only\n", NR > "/dev/stderr"; bad = 1 }
    if ($8 != "jsc" && $8 != "sm") { printf "engines.lock line %d: kind must be jsc or sm\n", NR > "/dev/stderr"; bad = 1 }
    if ($9 != "linux-x86_64" && $9 != "linux-aarch64") { printf "engines.lock line %d: unsupported host\n", NR > "/dev/stderr"; bad = 1 }
    if ($9 == host) print $1, $2, $3, $4, $5, $6, $7, $8
  }
  END { exit bad }' "$lock") || khz_die "malformed pin file $lock" 2

[ -n "$pins" ] || khz_die "no engine pins for $platform in $lock" 2

# shell_bin NAME KIND: the shell's launcher path.
shell_bin() {
  case $2 in
    jsc) echo "$eng/$1/jsc" ;;
    *) echo "$eng/$1/js" ;;
  esac
}

# fetch_one NAME VERSION SHA256 BYTES URL CHECKSUM_URL CHECKSUM_ENTRY KIND
fetch_one() {
  f_name=$1 f_ver=$2 f_sha=$3 f_bytes=$4 f_url=$5 f_curl=$6 f_entry=$7 f_kind=$8
  f_dest=$eng/$f_name
  f_stamp=$f_dest.sha256
  f_dl=$eng/dl/$f_name
  f_zip=$f_dl/${f_url##*/}
  if [ -d "$f_dest" ] && [ -f "$f_stamp" ] && [ "$(cat "$f_stamp")" = "$f_sha" ]; then
    echo "ok   $f_name $f_ver already verified: $f_dest"
  else
    mkdir -p "$f_dl" || khz_die "cannot create $f_dl"
    if [ ! -f "$f_zip" ]; then
      echo "get  $f_name $f_ver from $f_url"
      rm -f "$f_zip.part"
      if ! curl -fsSL --retry 3 --connect-timeout 30 --max-time 1800 -o "$f_zip.part" "$f_url"; then
        rm -f "$f_zip.part"
        khz_die "download failed: $f_url"
      fi
      mv "$f_zip.part" "$f_zip"
    fi
    f_got=$(khz_sha256 "$f_zip")
    f_size=$(khz_size "$f_zip")
    if [ "$f_got" != "$f_sha" ] || [ "$f_size" != "$f_bytes" ]; then
      rm -f "$f_zip"
      khz_die "checksum mismatch for $f_name: got sha256 $f_got ($f_size bytes), pinned $f_sha ($f_bytes bytes); zip deleted, nothing extracted"
    fi
    # The publisher's checksum file must list the same sha256 for the entry.
    f_sums=$f_dl/checksums.txt
    rm -f "$f_sums"
    curl -fsSL --retry 3 --connect-timeout 30 --max-time 600 -o "$f_sums" "$f_curl" || khz_die "download failed: $f_curl"
    f_pub=$(awk -v e="$f_entry" '{ n = $2; sub(/^\*/, "", n) } n == e { print $1; exit }' "$f_sums")
    [ "$f_pub" = "$f_sha" ] || khz_die "the publisher's checksum file $f_curl lists '${f_pub:-nothing}' for $f_entry, pinned $f_sha"
    echo "sha256 OK $f_name $f_ver $f_got ($f_size bytes; equal to $f_curl)"
    f_stage=$(mktemp -d "$eng/.stage.XXXXXX") || khz_die "mktemp failed in $eng"
    if ! unzip -q "$f_zip" -d "$f_stage"; then
      rm -rf "$f_stage"
      khz_die "extract failed: $f_zip"
    fi
    rm -rf "$f_dest" "$f_stamp"
    mv "$f_stage" "$f_dest"
    echo "$f_sha" > "$f_stamp"
  fi
  f_bin=$(shell_bin "$f_name" "$f_kind")
  [ -x "$f_bin" ] || khz_die "$f_name: no executable $f_bin in the extracted zip"
  f_smoke=$(cd "$eng" && "$f_bin" -e 'print(1)' 2>&1) || khz_die "$f_name: smoke run failed: $f_smoke"
  [ "$f_smoke" = 1 ] || khz_die "$f_name: smoke run printed '$f_smoke', expected 1"
  case $f_kind in
    jsc) f_v=$(sed -n 's/.*WebKit Revision: *//p' "$eng/$f_name/README.txt" | head -n 1) ;;
    *) f_v=$("$f_bin" --version 2>&1 | head -n 1) ;;
  esac
  echo "smoke OK $f_name: print(1) = 1; ${f_v:-version unknown}"
}

if [ "$what" = fetch ]; then
  command -v curl > /dev/null 2>&1 || khz_die "curl is needed"
  command -v unzip > /dev/null 2>&1 || khz_die "unzip is needed"
  echo "$pins" | while read -r p_name p_ver p_sha p_bytes p_url p_curl p_entry p_kind; do
    (fetch_one "$p_name" "$p_ver" "$p_sha" "$p_bytes" "$p_url" "$p_curl" "$p_entry" "$p_kind") || exit 1
  done || exit 1
  echo "engine shells verified in $eng"
  exit 0
fi

# ---- run ---------------------------------------------------------------------------------------
command -v node > /dev/null 2>&1 || khz_die "node is needed (Node 22)"
command -v python3 > /dev/null 2>&1 || khz_die "python3 is needed (zip corpus, micro-test)"
pkg=$(khz_abs_dir "$pkg") || khz_die "no web artifact directory: $pkg" 2
{ [ -f "$pkg/pin_web.js" ] && [ -f "$pkg/pin_web_bg.wasm" ]; } || khz_die "no pin_web.js / pin_web_bg.wasm in $pkg"
for et in $engines; do
  e=${et%%:*}
  case $e in
    v8) ;;
    *)
      kind=$(echo "$pins" | awk -v n="$e" '$1 == n { print $8 }')
      [ -n "$kind" ] || khz_die "engine $e is not in $lock" 2
      sha=$(echo "$pins" | awk -v n="$e" '$1 == n { print $3 }')
      if [ ! -f "$eng/$e.sha256" ] || [ "$(cat "$eng/$e.sha256")" != "$sha" ] || [ ! -x "$(shell_bin "$e" "$kind")" ]; then
        khz_die "shell $e not fetched for $platform: sh scripts/web/run_engines.sh fetch"
      fi
      ;;
  esac
done
rm -rf "$out"
mkdir -p "$out/refs" "$out/res" "$out/log" "$out/tmp" || khz_die "cannot create $out"
out=$(khz_abs_dir "$out") || khz_die "bad output directory"
target=${CARGO_TARGET_DIR:-$repo/target}
case $target in /*) ;; *) target=$repo/$target ;; esac
bin=${PIN_WEB_BIN:-$target/release}
fix=${PIN_WEB_FIXTURES:-$target/pin_web_node_fixtures}
goldens=${PIN_WEB_GOLDENS:-$repo/crates/pin_web/tests/fixtures/goldens}
goldens=$(khz_abs_dir "$goldens") || khz_die "no goldens directory" 2
want_kind() { case " $only " in *" $1 "*) return 0 ;; *) return 1 ;; esac; }
in_list() { case " $2 " in *" $1 "*) return 0 ;; *) return 1 ;; esac; }
# wasm-tools (micro.wat and the adv mixes' WAT -> wasm).
wasm_tools() {
  if [ -x "$tools/cargo/bin/wasm-tools" ]; then
    echo "$tools/cargo/bin/wasm-tools"
  else
    command -v wasm-tools || khz_die "wasm-tools not found (sh scripts/web/fetch_tools.sh)"
  fi
}

# Native helpers: the fixture writer (bundles and recordings; it replays nothing), the probe
# reference lines and the per-tick budget cases' reference replays (native on each host,
# compared with the same committed goldens).
if [ ! -x "$bin/pin_web_fixtures" ] || [ ! -x "$bin/pin_web_probes" ] || [ ! -x "$bin/pin_web_headless" ]; then
  echo "build pin_web_fixtures, pin_web_probes and pin_web_headless (native release)"
  (cd "$repo" && cargo build --release -p pin_web --bin pin_web_fixtures --bin pin_web_probes --bin pin_web_headless) || khz_die "cargo build of the native helpers failed"
fi
if [ ! -f "$fix/cases.txt" ]; then
  "$bin/pin_web_fixtures" "$fix" || khz_die "pin_web_fixtures $fix failed"
fi
fix=$(khz_abs_dir "$fix") || khz_die "no fixtures directory"
ncases=$(grep -c . "$fix/cases.txt")
[ "$ncases" = 20 ] || khz_die "$fix/cases.txt has $ncases cases, expected 20"

joblist=$out/jobs.txt
: > "$joblist"
if want_kind corpus; then
  for p in lua_corpus audit_probes budget_edge wasm_corpus; do
    "$bin/pin_web_probes" "$p" > "$out/refs/$p.txt" || khz_die "pin_web_probes $p failed"
  done
  zc=$out/zipcorpus
  mkdir -p "$zc"
  python3 -I "$repo/crates/pin_web/tests/fixtures/zipcorpus/make_zip_corpus.py" "$zc" "$fix/bundles/apex_circuit_lua.zip" > "$out/log/zipcorpus.log" 2>&1 ||
    khz_die "zip corpus generator failed: $(tail -n 3 "$out/log/zipcorpus.log")"
  (cd "$zc" && LC_ALL=C ls) | sed -n '/[.]zip$/p' > "$out/refs/zip_list.txt"
  nzip=$(grep -c . "$out/refs/zip_list.txt")
  [ "$nzip" = 33 ] || khz_die "zip corpus: $nzip files, expected 33"
  # shellcheck disable=SC2046  # one argument per corpus file (names without spaces)
  (cd "$zc" && "$bin/pin_web_probes" zip_check $(sed "s|^|$zc/|" "$out/refs/zip_list.txt")) > "$out/refs/zip_check.txt" ||
    khz_die "pin_web_probes zip_check failed"
fi
if want_kind micro; then
  md=$out/micro
  mkdir -p "$md"
  python3 -I "$here/engines/micro/gen_micro.py" "$md" > "$out/log/micro_gen.log" 2>&1 || khz_die "gen_micro.py failed"
  wt=$(wasm_tools) || exit 1
  "$wt" parse "$md/micro.wat" -o "$md/micro.wasm" || khz_die "wasm-tools parse micro.wat failed"
  cc -O0 -ffp-contract=off -o "$out/tmp/micro_ref" "$here/engines/micro/ref.c" -lm || khz_die "cc ref.c failed"
  "$out/tmp/micro_ref" "$md" > "$out/log/micro_ref.log" 2>&1 || khz_die "micro reference failed"
fi

if want_kind adv; then
  # The per-tick budget cases (#365 KP-157; D45): the Wasm mixes are WAT, the bundles copies of
  # the CI fixture's bundle with the mix as rules; the native replay of each must tilt where the
  # case says (otherwise the case no longer exercises the tick's shared allowance).
  ad=$out/adv
  mkdir -p "$ad/wasm"
  python3 -I -B "$here/engines/adv/adv_test.py" > "$out/log/adv_test.log" 2>&1 ||
    khz_die "adv_test.py failed: $(tail -n 5 "$out/log/adv_test.log")"
  wt=$(wasm_tools) || exit 1
  for w in "$here"/engines/adv/*.wat; do
    "$wt" parse "$w" -o "$ad/wasm/$(basename "$w" .wat).wasm" || khz_die "wasm-tools parse $w failed"
  done
  python3 -I "$here/engines/adv/adv.py" make "$ad" "$fix/bundles/replay_table_lua.zip" "$ad/wasm" > "$out/log/adv_make.log" 2>&1 ||
    khz_die "adv.py make failed: $(tail -n 3 "$out/log/adv_make.log")"
  while read -r a_name a_bundle a_rec a_tilt; do
    "$bin/pin_web_headless" "$a_bundle" "$a_rec" input > "$out/refs/$a_name.txt" || khz_die "pin_web_headless $a_name failed"
    python3 -I "$here/engines/adv/adv.py" check "$out/refs/$a_name.txt" "$a_tilt" >> "$out/log/adv_make.log" 2>&1 ||
      khz_die "native $a_name does not tilt at tick $a_tilt: $(tail -n 1 "$out/log/adv_make.log")"
  done < "$ad/cases.txt"
  nadv=$(grep -c . "$ad/cases.txt")
  [ "$nadv" = 8 ] || khz_die "$ad/cases.txt has $nadv cases, expected 8"
fi

for et in $engines; do
  e=${et%%:*}
  t=${et#*:}
  if want_kind micro; then echo "$e $t micro micro $out/micro $out/micro/${e}_$t.bin" >> "$joblist"; fi
  if want_kind selftest; then echo "$e $t selftest selftest $pkg" >> "$joblist"; fi
  if want_kind corpus; then
    for p in lua_corpus:79 audit_probes:14 budget_edge:1 wasm_corpus:82; do
      echo "$e $t ${p%%:*} probe $pkg ${p%%:*} $out/refs/${p%%:*}.txt ${p#*:}" >> "$joblist"
    done
    echo "$e $t zip_check zip $pkg $out/zipcorpus $out/refs/zip_list.txt $out/refs/zip_check.txt" >> "$joblist"
  fi
  if want_kind sim; then
    while read -r c_name c_bundle c_rec c_kind; do
      if [ "$et" = jsc:nojit ] && ! in_list "$c_name" "$nojit_sim"; then continue; fi
      echo "$e $t $c_name case $pkg $fix $c_name $c_bundle $c_rec $c_kind $goldens/$c_name.golden" >> "$joblist"
    done < "$fix/cases.txt"
  fi
  if want_kind adv; then
    while read -r a_name a_bundle a_rec a_tilt; do
      echo "$e $t $a_name adv $pkg $a_name $a_bundle $a_rec $out/refs/$a_name.txt $a_tilt" >> "$joblist"
    done < "$out/adv/cases.txt"
  fi
done
njobs=$(grep -c . "$joblist")
par=${PAR:-2}
echo "== web-engines: $njobs units, PAR=$par, engines: $engines; module $pkg"
# The soak units first (the interpreter tier's soak, the longest unit, before all), then the other
# units of the interpreter tiers, so the tail of the run stays parallel.
slow='^jsc (ipint|nojit) '
{
  grep ' apex_circuit_soak_lua ' "$joblist" | grep -E "$slow"
  grep ' apex_circuit_soak_lua ' "$joblist" | grep -v -E "$slow"
  grep -v ' apex_circuit_soak_lua ' "$joblist" | grep -E "$slow"
  grep -v ' apex_circuit_soak_lua ' "$joblist" | grep -v -E "$slow"
} > "$joblist.sorted"
KHZ_ENGINES_OUT=$out KHZ_ENGINES_DIR=$eng xargs -P "$par" -L 1 sh "$here/engines/job.sh" < "$joblist.sorted"

# ---- summary -----------------------------------------------------------------------------------
sum=$out/summary.md
{
  echo "# web-engines summary"
  echo
  echo "module: \`$pkg\` (sha256 $(khz_sha256 "$pkg/pin_web_bg.wasm"))"
  echo
  echo "| result | engine:tier | unit | wall | detail |"
  echo "|---|---|---|---|---|"
} > "$sum"
fails=0
while read -r j_e j_t j_id _; do
  r=$out/res/${j_e}_${j_t}__$j_id.res
  if [ -f "$r" ]; then
    line=$(cat "$r")
  else
    line="FAIL $j_e:$j_t $j_id - no result file"
  fi
  case $line in
    PASS*) ;;
    *) fails=$((fails + 1)); echo "$line" ;;
  esac
  echo "$line" | awk '{ d = ""; for (i = 5; i <= NF; i++) d = d (i > 5 ? " " : "") $i; gsub(/\|/, "/", d); printf "| %s | %s | %s | %s | %s |\n", $1, $2, $3, $4, d }' >> "$sum"
done < "$joblist"
npass=$((njobs - fails))
{
  echo
  echo "== web-engines: $npass/$njobs PASS, $fails FAIL"
} >> "$sum"
echo "== web-engines: $npass/$njobs PASS, $fails FAIL (summary: $sum)"
[ "$fails" = 0 ]
