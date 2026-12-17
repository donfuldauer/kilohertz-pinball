#!/bin/bash
# #178 KP-084 AC2 (REQ-WEB-026) and the unsupported-host part of AC1 (D43): shell portability of
# every scripts/web/*.sh (rewritten from spike S11's test_portability.sh for this repository).
#   - static: every scripts/web/*.sh starts with #!/bin/sh; no bashism ([[, arrays, `local`,
#     `echo -e`, `source`, $'..', process substitution, `function`, ==, pipefail); ShellCheck
#     --shell=sh (shellcheck-py from PyPI, hash-pinned in shellcheck-requirements.txt) passes
#   - dynamic: the scripts run as `<shell> script` under dash, bash --posix and busybox sh
#     (Debian's dynamic busybox, pinned in test_tools.lock; it looks commands up on PATH so the
#     shims below stand in), with a BSD-like PATH that lacks sha256sum, nproc and realpath and
#     traps (logs and fails) readlink -f, stat -c, sed -i/-r, grep -P, date -d, xargs -r, sort -V,
#     du -b, find -printf and cp --parents; `sh` on PATH is the shell under test
#   - shimmed uname/sysctl select darwin-arm64 (also an x86_64 shell under Rosetta 2:
#     sysctl.proc_translated = 1), darwin-x86_64 and linux-x86_64, and refuse Linux/aarch64,
#     MINGW64 and FreeBSD with exit 3 (lib.sh, fetch_tools.sh and build_web.sh)
#   - lib.sh helpers (sha256 through node / shasum / sha256sum, size, CPU count), fetch_tools.sh
#     on fixture archives (verify, extract, quarantine on a Darwin shim, cache, wrong pin),
#     wasm_env.sh, build_web.sh --dry-run (Linux, Darwin with and without the Command Line Tools,
#     foreign tools), check_module.sh and size_report.sh
# The test harness itself may use bash; the scripts under test never do.
# Network prerequisites (busybox .deb, shellcheck-py; cached under target/web-tests/tools) follow
# the SKIPPED / KHZ_WEB_REQUIRE_NETWORK=1 convention.
set -u
# shellcheck source=/dev/null  # sibling common.sh, checked as its own file
. "$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)/common.sh"
N=ac2-portability
WEB=$T_WEB
TP=$T_WORK
TOOLS=${KHZ_WEB_TEST_TOOLS:-$T_REPO/target/web-tests-tools}
mkdir -p "$TP/home" "$TOOLS"

# ---- static checks -----------------------------------------------------------------------------
SCRIPTS=()
for f in "$WEB"/*.sh; do SCRIPTS+=("$f"); done
bad=""
for f in "${SCRIPTS[@]}"; do [ "$(head -n 1 "$f")" = '#!/bin/sh' ] || bad="$bad $(basename "$f")"; done
if [ -z "$bad" ]; then t_row "$N" "every scripts/web/*.sh begins with #!/bin/sh" PASS "${#SCRIPTS[@]} scripts"; else t_row "$N" "#!/bin/sh first line" FAIL "$bad"; fi
# Code lines only (comments dropped); patterns that dash or POSIX sh reject or that differ.
bashisms() { # FILE...: one "<file>:<line>:<text>" per hit
  local f
  for f in "$@"; do
    sed -e 's/^[[:space:]]*#.*$//' "$f" | grep -nE '(^|[[:space:];&|])\[\[[[:space:]]|^[[:space:]]*local[[:space:]]|[^[:alnum:]_]local[[:space:]]+[a-z_]+=|echo -e|^[[:space:]]*source[[:space:]]|\$'"'"'|<\(|>\(|^[[:space:]]*function[[:space:]]+[[:alnum:]_]+[[:space:]]*(\(\))?[[:space:]]*\{|[[:alnum:]_]+=\(|\$\{[[:alnum:]_]+\[|pipefail|\$\{[^}]*//|&>|\[ "?\$[[:alnum:]_{}]*"? == ' |
      sed "s|^|$(basename "$f"):|"
  done
}
bash_hits=$(bashisms "${SCRIPTS[@]}")
if [ -z "$bash_hits" ]; then
  t_row "$N" "no bashism in scripts/web/*.sh ([[, arrays, local, echo -e, source, \$'..', <( ), function, \${x//}, &>, ==, pipefail)" PASS ""
else
  t_row "$N" "no bashism in scripts/web/*.sh" FAIL "$bash_hits"
fi
# Negative control: every line of this snippet is a bashism the scan must report.
cat > "$TP/bashisms.sample" <<'EOF2'
if [[ -n $x ]]; then :; fi
f() { local y=1; }
echo -e "a\tb"
source ./lib.sh
x=$'\t'
diff <(echo a) <(echo b)
function g { :; }
arr=(a b)
echo "${arr[0]}"
set -o pipefail
echo "${x//a/b}"
cmd &> /dev/null
[ "$x" == y ]
EOF2
n_hits=$(bashisms "$TP/bashisms.sample" | wc -l | tr -d ' ')
if [ "$n_hits" = 13 ]; then t_row "$N" "negative control: the bashism scan reports all 13 sample bashisms" PASS ""; else t_row "$N" "negative control: bashism scan" FAIL "$n_hits of 13 reported"; fi

# ShellCheck from PyPI (hash-pinned) in a venv under target/.
SC=$TOOLS/scvenv/bin/shellcheck
if [ ! -x "$SC" ]; then
  rm -rf "$TOOLS/scvenv"
  if python3 -m venv "$TOOLS/scvenv" > "$TP/venv.log" 2>&1 &&
    "$TOOLS/scvenv/bin/pip" install -q --require-hashes -r "$T_TESTS/shellcheck-requirements.txt" >> "$TP/venv.log" 2>&1; then
    :
  else
    rm -rf "$TOOLS/scvenv"
  fi
fi
if [ -x "$SC" ]; then
  if (cd "$WEB" && "$SC" --shell=sh -x ./*.sh) > "$TP/shellcheck.txt" 2>&1; then
    t_row "$N" "shellcheck --shell=sh -x scripts/web/*.sh: no findings" PASS "$("$SC" --version | sed -n 2p); $(grep -c 'shellcheck disable' "$WEB"/*.sh | awk -F: '{s += $2} END {print s}') commented disable directives"
  else
    t_row "$N" "shellcheck --shell=sh" FAIL "$(grep -c '^In ' "$TP/shellcheck.txt") findings: $(grep -m 3 'SC[0-9]' "$TP/shellcheck.txt" | tr '\n' ' ')"
  fi
else
  t_prereq "$N" "shellcheck --shell=sh scripts/web/*.sh" "could not install shellcheck-py from PyPI ($(tail -n 1 "$TP/venv.log" 2>/dev/null))"
fi

# busybox: Debian's dynamic build, sha256-pinned, extracted into a fresh directory.
BB=$TOOLS/busybox/bin/busybox
if [ ! -x "$BB" ]; then
  read -r _ bb_sha bb_size bb_url < <(awk '$1 == "busybox-deb"' "$T_TESTS/test_tools.lock")
  rm -rf "$TOOLS/busybox" "$TOOLS/busybox.deb"
  if curl -fsSL --retry 3 -o "$TOOLS/busybox.deb" "$bb_url" 2> "$TP/bb.log"; then
    got=$(t_sha256 "$TOOLS/busybox.deb")
    size=$(wc -c < "$TOOLS/busybox.deb" | tr -d ' ')
    if [ "$got" = "$bb_sha" ] && [ "$size" = "$bb_size" ]; then
      mkdir -p "$TOOLS/busybox.x"
      if command -v dpkg-deb > /dev/null; then
        dpkg-deb -x "$TOOLS/busybox.deb" "$TOOLS/busybox.x"
      else
        (cd "$TOOLS/busybox.x" && ar x "$TOOLS/busybox.deb" && tar -xf data.tar.*)
      fi
      [ -x "$TOOLS/busybox.x/bin/busybox" ] && mkdir -p "$TOOLS/busybox/bin" && cp "$TOOLS/busybox.x/bin/busybox" "$BB"
      rm -rf "$TOOLS/busybox.x"
    else
      echo "busybox .deb sha256 $got ($size B) != pin $bb_sha ($bb_size B)" > "$TP/bb.log"
      t_row "$N" "busybox .deb matches test_tools.lock" FAIL "$(cat "$TP/bb.log")"
    fi
    rm -f "$TOOLS/busybox.deb"
  fi
fi

# ---- fake environment --------------------------------------------------------------------------
FB=$TP/fakebin
mkdir -p "$FB"
for t in awk cat chmod cut dirname basename env gzip head ln ls mkdir mktemp mv tail tar tr wc getconf \
  node shasum perl curl touch tee id cmp python3; do
  p=$(command -v "$t") && ln -s "$p" "$FB/$t"
done
# rm: the last rm on PATH (a wrapper earlier on PATH execs the next one).
rm_real=""
IFS=: read -r -a pdirs <<< "$PATH"
for d in "${pdirs[@]}"; do [ -x "$d/rm" ] && rm_real=$d/rm; done
ln -s "${rm_real:-/bin/rm}" "$FB/rm"
TRAPLOG=$TP/traps.log
: > "$TRAPLOG"
trapwrap() { # name forbidden-args-ERE (matched against " <args> ")
  local real
  real=$(command -v "$1")
  # Never write through an existing entry (a symlink there would point at the real tool).
  rm -f "$FB/$1"
  printf '#!/bin/sh\nif printf "%%s\\n" " $* " | %s -qE -- %s; then echo "TRAP %s $*" >> %s; exit 99; fi\nexec %s "$@"\n' \
    "$(command -v grep)" "'$2'" "$1" "'$TRAPLOG'" "$real" > "$FB/.$1.tmp"
  chmod +x "$FB/.$1.tmp"
  mv "$FB/.$1.tmp" "$FB/$1"
}
trapwrap readlink ' -[a-zA-Z]*f '
trapwrap stat ' (-c|--format|--printf)'
trapwrap sed ' (-[a-zA-Z]*r[a-zA-Z]* |-i |-i[^ ]* |--in-place|--regexp-extended)'
trapwrap grep ' -[a-zA-Z]*P'
trapwrap xargs ' (-r|--no-run-if-empty) '
trapwrap date ' (-d|--date)'
trapwrap sort ' -[a-zA-Z]*V'
trapwrap du ' -[a-zA-Z]*b'
trapwrap find ' -printf '
trapwrap cp ' --parents '
for t in sha256sum nproc realpath; do [ ! -e "$FB/$t" ] || t_row "$N" "fake PATH lacks $t" FAIL "present"; done
cat > "$FB/uname" <<'EOF'
#!/bin/sh
case ${1:--s} in -m) echo "${KHZ_FAKE_UNAME_M:?}" ;; *) echo "${KHZ_FAKE_UNAME_S:?}" ;; esac
EOF
cat > "$FB/sysctl" <<'EOF'
#!/bin/sh
case "$*" in
  "-n sysctl.proc_translated")
    if [ -n "${KHZ_FAKE_TRANSLATED:-}" ]; then echo "$KHZ_FAKE_TRANSLATED"; exit 0; fi
    echo "sysctl: unknown oid 'sysctl.proc_translated'" >&2; exit 1 ;;
  "-n hw.ncpu") echo 4 ;;
  *) exit 1 ;;
esac
EOF
printf '#!/bin/sh\necho "xattr $*" >> "%s"\nexit 0\n' "$TP/xattr.log" > "$FB/xattr"
chmod +x "$FB/uname" "$FB/sysctl" "$FB/xattr"
XC=$TP/xcbin
mkdir -p "$XC"
printf '#!/bin/sh\necho /Library/Developer/CommandLineTools\n' > "$XC/xcode-select"
chmod +x "$XC/xcode-select"
RB=$TP/rustbin
mkdir -p "$RB"
SYSROOT=$(rustc --print sysroot)
ln -s "$SYSROOT/bin/rustc" "$RB/rustc"
ln -s "$SYSROOT/bin/cargo" "$RB/cargo"
for v in shasum sha256sum none; do mkdir -p "$TP/min-$v"; ln -s "$(command -v cut)" "$TP/min-$v/cut"; done
ln -s "$(command -v shasum)" "$TP/min-shasum/shasum"
ln -s "$(command -v sha256sum)" "$TP/min-sha256sum/sha256sum"

# rsh SHELL S M TRANSLATED -- args...: run "<shell> args" in the fake environment.
# XENV=(K=V ...) adds variables; XPATH appends PATH entries.
XENV=()
rsh() {
  local n=$1 s=$2 m=$3 tr=$4
  shift 5
  local -a envs=(HOME="$TP/home" PATH="$TP/$n/shbin:$FB${XPATH:+:$XPATH}" LC_ALL=C TMPDIR="$TP/tmp"
    KHZ_FAKE_UNAME_S="$s" KHZ_FAKE_UNAME_M="$m")
  [ "$tr" != - ] && envs+=(KHZ_FAKE_TRANSLATED="$tr")
  envs+=("${XENV[@]}")
  env -i "${envs[@]}" "${SH_CMD[@]}" "$@"
}
mkdir -p "$TP/tmp"

# ---- fixtures ----------------------------------------------------------------------------------
TF="$TP/data with space.bin"
head -c 1000003 /dev/urandom > "$TF"
REF_SHA=$(t_sha256 "$TF")
REF_SIZE=1000003
FM=$TP/mirror
mkdir -p "$FM/src/sdkfix-1/bin" "$FM/src/optfix-2/bin"
for b in clang llvm-ar wasm-ld; do printf '#!/bin/sh\necho "%s fixture"\n' "$b" > "$FM/src/sdkfix-1/bin/$b"; done
printf '#!/bin/sh\necho "wasm-opt fixture"\n' > "$FM/src/optfix-2/bin/wasm-opt"
chmod +x "$FM"/src/*/bin/*
(cd "$FM/src" && tar -czf "$FM/sdkfix-1.tar.gz" sdkfix-1 && tar -czf "$FM/optfix-2.tar.gz" optfix-2)
SA=$(t_sha256 "$FM/sdkfix-1.tar.gz")
SB=$(t_sha256 "$FM/optfix-2.tar.gz")
ZA=$(wc -c < "$FM/sdkfix-1.tar.gz" | tr -d ' ')
ZB=$(wc -c < "$FM/optfix-2.tar.gz" | tr -d ' ')
printf 'wasi-sdk darwin-arm64 archive 1 %s %s sdkfix-1 https://example.invalid/sdkfix-1.tar.gz none\nbinaryen darwin-arm64 archive 2 %s %s optfix-2 https://example.invalid/optfix-2.tar.gz none\n' \
  "$SA" "$ZA" "$SB" "$ZB" > "$TP/small.lock"
awk -v z="$(printf '%064d' 0)" -v b="$SB" '{ if ($5 == b) $5 = z; print }' "$TP/small.lock" > "$TP/bad.lock"
# Real tools (fetch_tools.sh) for the dry runs and the module checks: present or a prerequisite.
have_tools=0
if t_tools; then have_tools=1; fi
if [ "$have_tools" = 1 ]; then
  TB=$TP/btools
  mkdir -p "$TB/linux" "$TB/mac"
  grep -v '^KHZ_WEB_PLATFORM=' "${KHZ_WEB_TOOLS:-$T_REPO/target/web-tools}/tools.env" > "$TB/body.env"
  { echo "KHZ_WEB_PLATFORM='linux-x86_64'"; cat "$TB/body.env"; } > "$TB/linux/tools.env"
  { echo "KHZ_WEB_PLATFORM='darwin-arm64'"; cat "$TB/body.env"; } > "$TB/mac/tools.env"
  "$T_WASM_TOOLS" parse "$T_TESTS/fixtures/good.wat" -o "$TP/good.wasm"
  "$T_WASM_TOOLS" parse "$T_TESTS/fixtures/bad_env_import.wat" -o "$TP/bad_env.wasm"
else
  t_prereq "$N" "build_web.sh --dry-run / check_module.sh under each shell" "no target/web-tools/tools.env: run scripts/web/fetch_tools.sh"
fi
REPO_SP="$TP/repo with space"
mkdir -p "$REPO_SP"

SHELL_LIST="dash bash-posix busybox-sh"
for name in $SHELL_LIST; do
  L=$TP/$name
  mkdir -p "$L/shbin"
  case $name in
    dash)
      if ! command -v dash > /dev/null; then t_prereq "$name" "dash available" "dash not installed"; continue; fi
      SH_CMD=("$(command -v dash)"); ln -s "$(command -v dash)" "$L/shbin/sh" ;;
    bash-posix)
      SH_CMD=("$(command -v bash)" --posix); ln -s "$(command -v bash)" "$L/shbin/sh" ;;
    busybox-sh)
      if [ ! -x "$BB" ]; then t_prereq "$name" "busybox sh (Debian dynamic build)" "busybox .deb not downloaded ($(head -n 1 "$TP/bb.log" 2>/dev/null))"; continue; fi
      SH_CMD=("$BB" sh); ln -s "$BB" "$L/shbin/sh" ;;
  esac
  : > "$TRAPLOG"
  # shellcheck disable=SC2016  # the single-quoted code is for the shell under test
  ver=$("${SH_CMD[@]}" -c 'echo ${BASH_VERSION:-}' 2>/dev/null)
  [ "$name" = busybox-sh ] && ver=$("$BB" 2>&1 | head -n 1 | cut -c1-40)
  [ "$name" = dash ] && ver="dash"

  # P: platform detection (lib.sh)
  pcase() { # want-out want-rc S M translated label
    local out rc
    out=$(rsh "$name" "$3" "$4" "$5" -- -c ". '$WEB/lib.sh'; khz_platform" 2> "$L/p.err")
    rc=$?
    if [ "$out" = "$1" ] && [ "$rc" = "$2" ]; then
      t_row "$name" "lib.sh platform $6 -> ${1:-refused, exit $2}" PASS "$(tr '\n' ' ' < "$L/p.err" | cut -c1-100)"
    else
      t_row "$name" "lib.sh platform $6" FAIL "got '$out' rc=$rc, want '$1' rc=$2"
    fi
  }
  pcase linux-x86_64 0 Linux x86_64 - "Linux/x86_64"
  pcase darwin-arm64 0 Darwin arm64 - "Darwin/arm64"
  pcase darwin-x86_64 0 Darwin x86_64 0 "Darwin/x86_64, proc_translated=0 (Intel)"
  pcase darwin-x86_64 0 Darwin x86_64 - "Darwin/x86_64, no proc_translated key"
  pcase darwin-arm64 0 Darwin x86_64 1 "Darwin/x86_64, proc_translated=1 (Rosetta 2)"
  pcase "" 3 Linux aarch64 - "Linux/aarch64"
  pcase "" 3 MINGW64_NT-10.0-26100 x86_64 - "MINGW64 (Git Bash)"
  pcase "" 3 FreeBSD amd64 - "FreeBSD/amd64"

  # AC1: fetch_tools.sh and build_web.sh stop with a message and exit 3 on unsupported hosts
  for host in "Linux aarch64" "MINGW64_NT-10.0-26100 x86_64" "FreeBSD amd64"; do
    # shellcheck disable=SC2086  # intentional word splitting of "uname -s uname -m"
    set -- $host
    for s in fetch_tools.sh build_web.sh; do
      out=$(XPATH="$RB" rsh "$name" "$1" "$2" - -- "$WEB/$s" 2>&1)
      rc=$?
      if [ "$rc" = 3 ] && printf '%s' "$out" | grep -q 'unsupported build host'; then
        t_row "$name" "AC1 $s on $1/$2: message + exit 3" PASS "$(printf '%s' "$out" | head -n 1 | cut -c1-90)"
      else
        t_row "$name" "AC1 $s on $1/$2: exit 3" FAIL "rc=$rc $(printf '%s' "$out" | head -n 2)"
      fi
    done
  done

  # S: sha256 helper per backend, automatic order, size, CPU count
  for t in node shasum sha256sum; do
    got=$(XENV=("KHZ_SHA256_TOOL=$t"); XPATH="$TP/min-sha256sum" rsh "$name" Linux x86_64 - -- -c ". '$WEB/lib.sh'; khz_sha256 '$TF'" 2>&1)
    if [ "$got" = "$REF_SHA" ]; then t_row "$name" "khz_sha256 via $t (file name with a space)" PASS "${got:0:16}"; else t_row "$name" "khz_sha256 via $t" FAIL "got $got"; fi
  done
  got=$(rsh "$name" Linux x86_64 - -- -c ". '$WEB/lib.sh'; khz_sha256 '$TF'" 2>&1)
  if [ "$got" = "$REF_SHA" ]; then t_row "$name" "khz_sha256 automatic: node first" PASS ""; else t_row "$name" "khz_sha256 automatic" FAIL "got $got"; fi
  for v in shasum sha256sum; do
    got=$(env -i PATH="$L/shbin:$TP/min-$v" "${SH_CMD[@]}" -c ". '$WEB/lib.sh'; khz_sha256 '$TF'" 2>&1)
    if [ "$got" = "$REF_SHA" ]; then t_row "$name" "khz_sha256 automatic without node -> $v" PASS ""; else t_row "$name" "khz_sha256 automatic -> $v" FAIL "got $got"; fi
  done
  got=$(env -i PATH="$L/shbin:$TP/min-none" "${SH_CMD[@]}" -c ". '$WEB/lib.sh'; khz_sha256 '$TF'" 2>&1)
  rc=$?
  if [ "$rc" = 1 ] && printf '%s' "$got" | grep -q 'no sha256 tool'; then t_row "$name" "khz_sha256 without any tool: clear error" PASS "$got"; else t_row "$name" "khz_sha256 without any tool" FAIL "rc=$rc $got"; fi
  got=$(rsh "$name" Linux x86_64 - -- -c ". '$WEB/lib.sh'; echo \$(khz_size '$TF') \$(khz_ncpu)" 2>&1)
  if [ "${got%% *}" = "$REF_SIZE" ] && [ "${got#* }" -ge 1 ] 2> /dev/null; then t_row "$name" "khz_size / khz_ncpu (getconf) without stat -c / nproc" PASS "$got"; else t_row "$name" "khz_size/khz_ncpu" FAIL "$got"; fi
  got=$(rsh "$name" Linux x86_64 - -- -c ". '$WEB/lib.sh'; mkdir -p '$TP/real dir'; ln -sfn '$TP/real dir' '$TP/link dir'; khz_abs_dir '$TP/link dir'" 2>&1)
  if [ "$got" = "$TP/real dir" ]; then t_row "$name" "khz_abs_dir resolves a symlinked directory (pwd -P)" PASS ""; else t_row "$name" "khz_abs_dir" FAIL "$got"; fi

  # F: fetch_tools.sh (--print per platform; fixture fetch on a Darwin shim)
  for pk in "Linux x86_64 - linux-x86_64 wasi-sdk-32.0-x86_64-linux" "Darwin arm64 - darwin-arm64 wasi-sdk-32.0-arm64-macos" \
    "Darwin x86_64 1 darwin-arm64 wasi-sdk-32.0-arm64-macos" "Darwin x86_64 0 darwin-x86_64 wasi-sdk-32.0-x86_64-macos"; do
    # shellcheck disable=SC2086  # intentional word splitting of a space-separated record
    set -- $pk
    out=$(rsh "$name" "$1" "$2" "$3" -- "$WEB/fetch_tools.sh" --print --node 2>&1)
    if printf '%s\n' "$out" | grep -qx "platform $4" && printf '%s\n' "$out" | grep -q " $5 " &&
      [ "$(printf '%s\n' "$out" | grep -c ' archive ')" = 3 ] && [ "$(printf '%s\n' "$out" | grep -c ' cargo ')" = 2 ]; then
      t_row "$name" "fetch_tools.sh --print on $1/$2 (translated=$3) selects $4" PASS ""
    else
      t_row "$name" "fetch_tools.sh --print on $1/$2 selects $4" FAIL "$(printf '%s\n' "$out" | head -n 2)"
    fi
  done
  T3="$TP/$name tools"
  rm -f "$TP/xattr.log"
  out=$(XENV=("KHZ_WEB_MIRROR=$FM"); rsh "$name" Darwin arm64 - -- "$WEB/fetch_tools.sh" --lock "$TP/small.lock" --tools "$T3" --no-cargo 2>&1)
  rc=$?
  if [ "$rc" = 0 ] && [ -x "$T3/darwin-arm64/sdkfix-1/bin/clang" ] && grep -qxF "KHZ_WASI_SDK='$T3/darwin-arm64/sdkfix-1'" "$T3/tools.env" &&
    [ "$(printf '%s\n' "$out" | grep -c '^smoke OK')" = 4 ]; then
    t_row "$name" "fetch_tools.sh: fetch (curl file://), sha256 + size, extract, smoke; tools dir with a space" PASS "tools.env written"
  else
    t_row "$name" "fetch_tools.sh fixture fetch" FAIL "rc=$rc $(printf '%s\n' "$out" | tail -n 2)"
  fi
  if grep -qxF "xattr -dr com.apple.quarantine $T3/darwin-arm64/sdkfix-1" "$TP/xattr.log" 2> /dev/null; then
    t_row "$name" "fetch_tools.sh on Darwin: com.apple.quarantine removed" PASS "$(wc -l < "$TP/xattr.log" | tr -d ' ') xattr calls"
  else
    t_row "$name" "fetch_tools.sh on Darwin: quarantine removal" FAIL "$(cat "$TP/xattr.log" 2> /dev/null)"
  fi
  out=$(XENV=("KHZ_WEB_MIRROR=$FM"); rsh "$name" Darwin arm64 - -- "$WEB/fetch_tools.sh" --lock "$TP/small.lock" --tools "$T3" --no-cargo 2>&1)
  rc=$?
  if [ "$rc" = 0 ] && [ "$(printf '%s\n' "$out" | grep -c 'already verified')" = 2 ]; then t_row "$name" "fetch_tools.sh second run: nothing fetched" PASS ""; else t_row "$name" "second run" FAIL "rc=$rc"; fi
  T4="$TP/$name bad"
  out=$(XENV=("KHZ_WEB_MIRROR=$FM"); rsh "$name" Darwin arm64 - -- "$WEB/fetch_tools.sh" --lock "$TP/bad.lock" --tools "$T4" --no-cargo 2>&1)
  rc=$?
  if [ "$rc" = 1 ] && printf '%s' "$out" | grep -q 'checksum mismatch for optfix-2.tar.gz' && [ ! -e "$T4/darwin-arm64/optfix-2" ] && [ ! -e "$T4/dl/optfix-2.tar.gz" ]; then
    t_row "$name" "fetch_tools.sh wrong pin: exit 1, archive deleted, not extracted" PASS ""
  else
    t_row "$name" "fetch_tools.sh wrong pin" FAIL "rc=$rc $(printf '%s\n' "$out" | tail -n 1)"
  fi

  # W: wasm_env.sh drops host flags, keeps paths with spaces
  out=$(XENV=("CFLAGS=-I/opt/homebrew/include" "CPATH=/opt/homebrew/include" "RUSTFLAGS=-Cfoo" "CARGO_HOME=$TP/home/.cargo"); XPATH="$RB" \
    rsh "$name" Linux x86_64 - -- -c ". '$WEB/lib.sh'; KHZ_WASI_SDK='$TP/sdk'; KHZ_WEB_REPO='$REPO_SP'; . '$WEB/wasm_env.sh';
      echo \"CFLAGS=\${CFLAGS-unset} CPATH=\${CPATH-unset} RUSTFLAGS=\${RUSTFLAGS-unset}\";
      printf '%s' \"\$CARGO_ENCODED_RUSTFLAGS\" | tr '\\037' '\\n'; echo" 2>&1)
  if printf '%s\n' "$out" | grep -qx 'CFLAGS=unset CPATH=unset RUSTFLAGS=unset' && printf '%s\n' "$out" | grep -qxF -- "--remap-path-prefix=$REPO_SP=/khz" &&
    printf '%s\n' "$out" | grep -qx 'target-feature=+simd128'; then
    t_row "$name" "wasm_env.sh: host CFLAGS/CPATH/RUSTFLAGS dropped, remap with spaces intact" PASS "$(printf '%s\n' "$out" | grep -c remap-path-prefix) remap entries"
  else
    t_row "$name" "wasm_env.sh" FAIL "$(printf '%s\n' "$out" | head -n 2)"
  fi

  if [ "$have_tools" = 1 ]; then
    # B: build_web.sh prerequisite checks (dry run; real builds are test_build.sh)
    out=$(XPATH="$RB" rsh "$name" Linux x86_64 - -- "$WEB/build_web.sh" --repo "$T_REPO" --tools "$TB/linux" --out "$TP/dist-$name" --dry-run 2>&1)
    rc=$?
    if [ "$rc" = 0 ] && printf '%s' "$out" | grep -q 'would run' && printf '%s' "$out" | grep -q -- '-u CC_wasm32-unknown-unknown' &&
      printf '%s' "$out" | grep -q 'wasm-opt version 132'; then
      t_row "$name" "build_web.sh --dry-run on Linux: every prerequisite check passes" PASS "plan + environment printed"
    else
      t_row "$name" "build_web.sh --dry-run on Linux" FAIL "rc=$rc $(printf '%s\n' "$out" | tail -n 2)"
    fi
    # REQ-WEB-012. Only the font pipeline uses compact code on both.
    font_args=
    for package in harfrust read-fonts skrifa; do
      knob="profile.release.package.$package.opt-level=\"z\""
      font_args="$font_args --config '$knob'"
      if [ "$(printf '%s\n' "$out" | grep -Fc "$knob")" = 2 ] &&
        printf '%s\n' "$out" | grep -F "$knob" | grep -q -- '--features webgl$'; then
        t_row "$name" "both renderers use $knob" PASS ""
      else
        t_row "$name" "font profile $knob" FAIL "$out"
      fi
    done
    if printf '%s\n' "$out" | grep -- '--features webgpu$' | grep -qF "cargo build$font_args --locked"; then
      t_row "$name" "WebGPU overrides only the font pipeline" PASS ""
    else
      t_row "$name" "WebGPU profiles" FAIL "$out"
    fi
    for package in wast naga pin_assets gltf-json gltf wasmparser toml image serde_json png zune-jpeg zip; do
      level=z
      if [ "$package" = wast ]; then level=s; fi
      knob="profile.release.package.$package.opt-level=\"$level\""
      if [ "$(printf '%s\n' "$out" | grep -Fc "$knob")" = 1 ] &&
        printf '%s\n' "$out" | grep -F "$knob" | grep -q -- '--features webgl$'; then
        t_row "$name" "only WebGL uses $knob" PASS ""
      else
        t_row "$name" "WebGL profile $knob" FAIL "$out"
      fi
    done
    if headless=$(XPATH="$RB" rsh "$name" Linux x86_64 - -- "$WEB/build_web.sh" --repo "$T_REPO" --tools "$TB/linux" --out "$TP/dist-$name" --artifact webgl --features default --dry-run 2>&1) &&
      printf '%s\n' "$headless" | grep -q 'cargo build --locked'; then
      t_row "$name" "headless default keeps the standard release profile" PASS ""
    else
      t_row "$name" "headless override" FAIL "$headless"
    fi
    out=$(XPATH="$RB" rsh "$name" Darwin arm64 - -- "$WEB/build_web.sh" --repo "$T_REPO" --tools "$TB/linux" --dry-run 2>&1)
    rc=$?
    if [ "$rc" = 1 ] && printf '%s' "$out" | grep -q 'Xcode Command Line Tools missing'; then
      t_row "$name" "build_web.sh on macOS without the Command Line Tools: refused (xcode-select --install)" PASS ""
    else
      t_row "$name" "build_web.sh CLT check" FAIL "rc=$rc $out"
    fi
    out=$(XPATH="$RB:$XC" rsh "$name" Darwin arm64 - -- "$WEB/build_web.sh" --repo "$T_REPO" --tools "$TB/linux" --dry-run 2>&1)
    rc=$?
    if [ "$rc" = 1 ] && printf '%s' "$out" | grep -q 'are for linux-x86_64, this host is darwin-arm64'; then
      t_row "$name" "build_web.sh refuses another platform's tools" PASS ""
    else
      t_row "$name" "build_web.sh foreign tools" FAIL "rc=$rc $out"
    fi
    out=$(XPATH="$RB:$XC" rsh "$name" Darwin x86_64 1 -- "$WEB/build_web.sh" --repo "$T_REPO" --tools "$TB/mac" --out "$TP/dist-$name" --dry-run 2>&1)
    rc=$?
    if [ "$rc" = 0 ] && printf '%s' "$out" | grep -q 'host darwin-arm64 (Darwin x86_64)'; then
      t_row "$name" "build_web.sh on macOS (Rosetta 2 shim) with the Command Line Tools: dry run passes" PASS ""
    else
      t_row "$name" "build_web.sh macOS dry run" FAIL "rc=$rc $(printf '%s\n' "$out" | tail -n 2)"
    fi
    # C: check_module.sh and size_report.sh
    out=$(XENV=("KHZ_WEB_TOOLS=${KHZ_WEB_TOOLS:-$T_REPO/target/web-tools}"); rsh "$name" Linux x86_64 - -- "$WEB/check_module.sh" "$TP/good.wasm" --webgpu 2>&1)
    rc=$?
    if [ "$rc" = 0 ] && printf '%s' "$out" | grep -q '^CHECK MODULE: PASS'; then t_row "$name" "check_module.sh: valid module passes" PASS ""; else t_row "$name" "check_module.sh valid" FAIL "rc=$rc $(printf '%s\n' "$out" | tail -n 2)"; fi
    out=$(XENV=("KHZ_WEB_TOOLS=${KHZ_WEB_TOOLS:-$T_REPO/target/web-tools}"); rsh "$name" Linux x86_64 - -- "$WEB/check_module.sh" "$TP/bad_env.wasm" --webgpu 2>&1)
    rc=$?
    if [ "$rc" = 1 ] && printf '%s' "$out" | grep -q '^FAIL imports'; then t_row "$name" "check_module.sh: env import fails (imports)" PASS ""; else t_row "$name" "check_module.sh env import" FAIL "rc=$rc"; fi
    out=$(rsh "$name" Linux x86_64 - -- "$WEB/size_report.sh" "webgpu=$TP/good.wasm" 2>&1)
    rc=$?
    if [ "$rc" = 0 ] && printf '%s' "$out" | grep -q '^| webgpu | 211 |'; then t_row "$name" "size_report.sh: raw / gzip / brotli table" PASS ""; else t_row "$name" "size_report.sh" FAIL "rc=$rc $(printf '%s\n' "$out" | head -n 3)"; fi
  fi

  if [ -s "$TRAPLOG" ]; then
    t_row "$name" "no GNU-only tool flag used" FAIL "$(tr '\n' ';' < "$TRAPLOG")"
  else
    t_row "$name" "no GNU-only tool flag used (trap log empty; no sha256sum/nproc/realpath on PATH) [$ver]" PASS ""
  fi
done
# The traps themselves work (a negative control).
: > "$TRAPLOG"
env -i PATH="$FB" "$FB/readlink" -f / > /dev/null 2>&1
env -i PATH="$FB" "$FB/sed" -i 's/a/b/' "$TP/none" > /dev/null 2>&1
if [ "$(wc -l < "$TRAPLOG" | tr -d ' ')" = 2 ]; then t_row "$N" "negative control: the GNU-flag traps fire (readlink -f, sed -i)" PASS ""; else t_row "$N" "negative control: traps fire" FAIL "$(cat "$TRAPLOG")"; fi
t_finish
