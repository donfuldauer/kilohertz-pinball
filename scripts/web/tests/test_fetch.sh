#!/bin/sh
# #178 KP-084 AC3 (REQ-WEB-026): fetch_tools.sh against local fixture archives (small tar.gz
# files served through a file:// mirror, KHZ_WEB_MIRROR) with their own tools.lock rows, a curl
# shim counting calls and an xattr shim logging calls:
#   (a) wrong sha256 -> archive deleted, nothing extracted, nonzero exit
#   (b) right sha256, wrong size -> the same
#   (c) a correct archive extracts and tools.env is written; a second run makes zero curl calls
#   (d) under a shimmed Darwin `uname` the quarantine removal (xattr -dr com.apple.quarantine)
#       runs on each extracted tree; on Linux xattr is never called
#   (e) every fetched binary runs once with --version; a fixture binary failing it fails the run
#   (f) malformed tools.lock lines (bounded, incl. seeded random garbage) fail with a message
#       naming the line and fetch nothing
#   --print selects each platform's pins from the real tools.lock.
# Plus the real run on this host: fetch_tools.sh fetches the real wasi-sdk and binaryen archives
# into a fresh directory (sha256 + size verified, extracted, smoke-run), and the default
# target/web-tools (what build_web.sh uses in AC1) installs the two cargo tools and runs every
# binary once. A host that cannot reach the download sites is a missing prerequisite (SKIPPED,
# FAIL under KHZ_WEB_REQUIRE_NETWORK=1).
set -u
# shellcheck source=/dev/null  # sibling common.sh, checked as its own file
. "$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)/common.sh"
N=ac3-fetch-tools
FT=$T_WEB/fetch_tools.sh

# --- shims --------------------------------------------------------------------------------------
SHIM=$T_WORK/shim
mkdir -p "$SHIM"
REAL_CURL=$(command -v curl)
CURL_LOG=$T_WORK/curl.log
XATTR_LOG=$T_WORK/xattr.log
printf '#!/bin/sh\necho "curl $*" >> "%s"\nexec "%s" "$@"\n' "$CURL_LOG" "$REAL_CURL" > "$SHIM/curl"
printf '#!/bin/sh\necho "xattr $*" >> "%s"\nexit 0\n' "$XATTR_LOG" > "$SHIM/xattr"
cat > "$SHIM/uname" <<'EOF'
#!/bin/sh
case ${1:--s} in -m) echo "${KHZ_FAKE_UNAME_M:-x86_64}" ;; *) echo "${KHZ_FAKE_UNAME_S:-Linux}" ;; esac
EOF
chmod +x "$SHIM/curl" "$SHIM/xattr" "$SHIM/uname"
curl_calls() { if [ -f "$CURL_LOG" ]; then wc -l < "$CURL_LOG" | tr -d ' '; else echo 0; fi; }

# --- fixture archives ---------------------------------------------------------------------------
MIR=$T_WORK/mirror
mkdir -p "$MIR/src/sdkfix-1/bin" "$MIR/src/optfix-2/bin" "$MIR/src/optbad-3/bin"
for b in clang llvm-ar wasm-ld; do
  printf '#!/bin/sh\necho "%s fixture 1.0"\n' "$b" > "$MIR/src/sdkfix-1/bin/$b"
done
printf '#!/bin/sh\necho "wasm-opt fixture 2"\n' > "$MIR/src/optfix-2/bin/wasm-opt"
printf '#!/bin/sh\necho "cannot run" >&2\nexit 1\n' > "$MIR/src/optbad-3/bin/wasm-opt"
chmod +x "$MIR"/src/*/bin/*
(cd "$MIR/src" && tar -czf "$MIR/sdkfix-1.tar.gz" sdkfix-1 && tar -czf "$MIR/optfix-2.tar.gz" optfix-2 && tar -czf "$MIR/optbad-3.tar.gz" optbad-3)
SA=$(t_sha256 "$MIR/sdkfix-1.tar.gz")
SB=$(t_sha256 "$MIR/optfix-2.tar.gz")
SC=$(t_sha256 "$MIR/optbad-3.tar.gz")
ZA=$(wc -c < "$MIR/sdkfix-1.tar.gz" | tr -d ' ')
ZB=$(wc -c < "$MIR/optfix-2.tar.gz" | tr -d ' ')
ZC=$(wc -c < "$MIR/optbad-3.tar.gz" | tr -d ' ')
lockrow() { # tool platform sha bytes top
  printf '%s %s archive 1 %s %s %s https://example.invalid/dl/%s.tar.gz none\n' "$1" "$2" "$3" "$4" "$5" "$5"
}
for p in linux-x86_64 darwin-arm64; do
  lockrow wasi-sdk "$p" "$SA" "$ZA" sdkfix-1
  lockrow binaryen "$p" "$SB" "$ZB" optfix-2
done > "$T_WORK/good.lock"
{ lockrow wasi-sdk linux-x86_64 "$SA" "$ZA" sdkfix-1; lockrow binaryen linux-x86_64 "$(printf '%064d' 0)" "$ZB" optfix-2; } > "$T_WORK/badsha.lock"
{ lockrow wasi-sdk linux-x86_64 "$SA" "$ZA" sdkfix-1; lockrow binaryen linux-x86_64 "$SB" $((ZB + 1)) optfix-2; } > "$T_WORK/badsize.lock"
{ lockrow wasi-sdk linux-x86_64 "$SA" "$ZA" sdkfix-1; lockrow binaryen linux-x86_64 "$SC" "$ZC" optbad-3; } > "$T_WORK/badbin.lock"

# run_ft OUTFILE [VAR=VALUE...] -- ARGS...: fetch_tools.sh with the shims first on PATH.
run_ft() {
  r_out=$1
  shift
  r_env=""
  while [ $# -gt 0 ] && [ "$1" != -- ]; do r_env="$r_env $1"; shift; done
  shift
  # shellcheck disable=SC2086  # r_env holds VAR=VALUE words without spaces
  env PATH="$SHIM:$PATH" KHZ_WEB_MIRROR="$MIR" $r_env sh "$FT" "$@" > "$r_out" 2>&1
}

# (a) wrong sha256
T1="$T_WORK/tools a"
: > "$CURL_LOG"
run_ft "$T_WORK/a.out" -- --tools "$T1" --lock "$T_WORK/badsha.lock" --no-cargo
rc=$?
if [ "$rc" != 0 ] && grep -q 'checksum mismatch for optfix-2.tar.gz' "$T_WORK/a.out" && grep -q 'archive deleted' "$T_WORK/a.out" &&
  [ ! -e "$T1/dl/optfix-2.tar.gz" ] && [ ! -e "$T1/linux-x86_64/optfix-2" ] && [ ! -e "$T1/tools.env" ] &&
  [ -z "$(ls -A "$T1/dl")" ] && [ -z "$(find "$T1" -name '.stage.*')" ]; then
  t_row "$N" "(a) wrong sha256: nonzero exit, archive deleted, nothing extracted, no tools.env" PASS "rc=$rc; $(grep -o 'checksum mismatch for [^:]*' "$T_WORK/a.out")"
else
  t_row "$N" "(a) wrong sha256" FAIL "rc=$rc $(tail -n 2 "$T_WORK/a.out")"
fi

# (b) right sha256, wrong size
T2="$T_WORK/tools b"
run_ft "$T_WORK/b.out" -- --tools "$T2" --lock "$T_WORK/badsize.lock" --no-cargo
rc=$?
if [ "$rc" != 0 ] && grep -q 'checksum mismatch for optfix-2.tar.gz' "$T_WORK/b.out" && grep -q "($ZB bytes), pinned $SB ($((ZB + 1)) bytes)" "$T_WORK/b.out" &&
  [ ! -e "$T2/dl/optfix-2.tar.gz" ] && [ ! -e "$T2/linux-x86_64/optfix-2" ] && [ ! -e "$T2/tools.env" ]; then
  t_row "$N" "(b) right sha256, wrong size: nonzero exit, archive deleted, nothing extracted" PASS "rc=$rc"
else
  t_row "$N" "(b) right sha256, wrong size" FAIL "rc=$rc $(tail -n 2 "$T_WORK/b.out")"
fi

# (c) correct archives, then a second run
T3="$T_WORK/tools c with space"
: > "$CURL_LOG"
: > "$XATTR_LOG"
run_ft "$T_WORK/c1.out" -- --tools "$T3" --lock "$T_WORK/good.lock" --no-cargo
rc=$?
n1=$(curl_calls)
if [ "$rc" = 0 ] && [ -x "$T3/linux-x86_64/sdkfix-1/bin/clang" ] && [ -x "$T3/linux-x86_64/optfix-2/bin/wasm-opt" ] &&
  grep -qxF "KHZ_WASI_SDK='$T3/linux-x86_64/sdkfix-1'" "$T3/tools.env" && grep -qxF "KHZ_BINARYEN='$T3/linux-x86_64/optfix-2'" "$T3/tools.env" &&
  grep -qxF "KHZ_WEB_PLATFORM='linux-x86_64'" "$T3/tools.env" && [ "$n1" = 2 ] && [ -z "$(ls -A "$T3/dl")" ]; then
  t_row "$N" "(c) correct archives: verified, extracted, tools.env written (tools dir with spaces)" PASS "curl calls: $n1"
else
  t_row "$N" "(c) correct archives extract" FAIL "rc=$rc curl=$n1 $(tail -n 2 "$T_WORK/c1.out")"
fi
: > "$CURL_LOG"
run_ft "$T_WORK/c2.out" -- --tools "$T3" --lock "$T_WORK/good.lock" --no-cargo
rc=$?
n2=$(curl_calls)
if [ "$rc" = 0 ] && [ "$n2" = 0 ] && [ "$(grep -c 'already verified' "$T_WORK/c2.out")" = 2 ]; then
  t_row "$N" "(c) second run downloads nothing (curl shim: 0 calls)" PASS "2 x already verified"
else
  t_row "$N" "(c) second run downloads nothing" FAIL "rc=$rc curl calls=$n2"
fi
if [ ! -s "$XATTR_LOG" ]; then
  t_row "$N" "(d) Linux: xattr is not called" PASS ""
else
  t_row "$N" "(d) Linux: xattr is not called" FAIL "$(cat "$XATTR_LOG")"
fi

# (d) shimmed Darwin: quarantine removal on each extracted tree
T4="$T_WORK/tools d"
: > "$XATTR_LOG"
run_ft "$T_WORK/d.out" KHZ_FAKE_UNAME_S=Darwin KHZ_FAKE_UNAME_M=arm64 -- --tools "$T4" --lock "$T_WORK/good.lock" --no-cargo
rc=$?
if [ "$rc" = 0 ] && grep -qxF "xattr -dr com.apple.quarantine $T4/darwin-arm64/sdkfix-1" "$XATTR_LOG" &&
  grep -qxF "xattr -dr com.apple.quarantine $T4/darwin-arm64/optfix-2" "$XATTR_LOG" && [ "$(wc -l < "$XATTR_LOG" | tr -d ' ')" = 2 ]; then
  t_row "$N" "(d) macOS (shimmed uname Darwin/arm64): xattr -dr com.apple.quarantine on each extracted tree" PASS "$(wc -l < "$XATTR_LOG" | tr -d ' ') xattr calls"
else
  t_row "$N" "(d) macOS quarantine removal" FAIL "rc=$rc $(cat "$XATTR_LOG") $(tail -n 1 "$T_WORK/d.out")"
fi

# (e) every binary runs once with --version; a failing one fails the script
if [ "$(grep -c '^smoke OK' "$T_WORK/c1.out")" = 4 ] && grep -q '^smoke OK   bin/wasm-opt: wasm-opt fixture 2$' "$T_WORK/c1.out"; then
  t_row "$N" "(e) every fetched binary runs once with --version (clang, llvm-ar, wasm-ld, wasm-opt)" PASS "4 x smoke OK"
else
  t_row "$N" "(e) every fetched binary runs once" FAIL "$(grep smoke "$T_WORK/c1.out" | tr '\n' ' ')"
fi
T5="$T_WORK/tools e"
run_ft "$T_WORK/e.out" -- --tools "$T5" --lock "$T_WORK/badbin.lock" --no-cargo
rc=$?
if [ "$rc" != 0 ] && grep -q 'smoke FAIL binaryen' "$T_WORK/e.out" && [ ! -e "$T5/tools.env" ]; then
  t_row "$N" "(e) a fetched binary failing --version fails the script (no tools.env)" PASS "rc=$rc"
else
  t_row "$N" "(e) failing binary" FAIL "rc=$rc $(tail -n 2 "$T_WORK/e.out")"
fi

# (f) malformed pin files: bounded cases plus seeded random garbage; nothing fetched
good_a=$(lockrow wasi-sdk linux-x86_64 "$SA" "$ZA" sdkfix-1)
i=0
bad_case() { # label line
  i=$((i + 1))
  f="$T_WORK/malformed$i.lock"
  { printf '%s\n' "$good_a"; printf '%s\n' "$2"; } > "$f"
  T6="$T_WORK/tools f$i"
  : > "$CURL_LOG"
  run_ft "$T_WORK/f$i.out" -- --tools "$T6" --lock "$f" --no-cargo
  b_rc=$?
  if [ "$b_rc" = 1 ] && grep -q 'malformed pin file (nothing fetched)' "$T_WORK/f$i.out" && grep -q ":2: " "$T_WORK/f$i.out" &&
    [ "$(curl_calls)" = 0 ] && [ ! -e "$T6" ]; then
    t_row "$N" "(f) malformed tools.lock: $1 -> error naming line 2, nothing fetched" PASS "$(grep ':2: ' "$T_WORK/f$i.out" | head -n 1 | sed 's/^.*:2: //' | cut -c1-90)"
  else
    t_row "$N" "(f) malformed tools.lock: $1" FAIL "rc=$b_rc curl=$(curl_calls) $(tail -n 2 "$T_WORK/f$i.out")"
  fi
}
bad_case "8 columns" "binaryen linux-x86_64 archive 2 $SB $ZB optfix-2 https://example.invalid/dl/optfix-2.tar.gz"
bad_case "10 columns" "binaryen linux-x86_64 archive 2 $SB $ZB optfix-2 https://example.invalid/dl/optfix-2.tar.gz none extra"
bad_case "short sha256" "binaryen linux-x86_64 archive 2 abc123 $ZB optfix-2 https://example.invalid/dl/optfix-2.tar.gz none"
bad_case "upper-case sha256" "binaryen linux-x86_64 archive 2 $(printf '%s' "$SB" | tr 'a-f' 'A-F') $ZB optfix-2 https://example.invalid/dl/optfix-2.tar.gz none"
bad_case "http url" "binaryen linux-x86_64 archive 2 $SB $ZB optfix-2 http://example.invalid/dl/optfix-2.tar.gz none"
bad_case "file url" "binaryen linux-x86_64 archive 2 $SB $ZB optfix-2 file:///etc/optfix-2.tar.gz none"
bad_case "unknown platform" "binaryen linux-aarch64 archive 2 $SB $ZB optfix-2 https://example.invalid/dl/optfix-2.tar.gz none"
bad_case "unknown kind" "binaryen linux-x86_64 zip 2 $SB $ZB optfix-2 https://example.invalid/dl/optfix-2.tar.gz none"
bad_case "non-numeric size" "binaryen linux-x86_64 archive 2 $SB 12kB optfix-2 https://example.invalid/dl/optfix-2.tar.gz none"
bad_case "topdir with a path" "binaryen linux-x86_64 archive 2 $SB $ZB ../evil https://example.invalid/dl/optfix-2.tar.gz none"
bad_case "duplicate pin" "$good_a"
bad_case "cargo tool with a platform" "wasm-tools linux-x86_64 cargo 1.263.0 $SB - - https://crates.io/crates/wasm-tools/1.263.0 none"
bad_case "archive without .tar.gz" "binaryen linux-x86_64 archive 2 $SB $ZB optfix-2 https://example.invalid/dl/optfix-2.zip none"
# seeded random garbage lines (printable, bounded): every one must be refused, never fetched
seed=12345
k=0
while [ $k -lt 12 ]; do
  # shellcheck disable=SC2016  # JavaScript for node -e, not shell
  line=$(node -e '
    let x = Number(process.argv[1]) >>> 0; const r = (n) => { x ^= x << 13; x >>>= 0; x ^= x >>> 17; x ^= x << 5; x >>>= 0; return x % n; };
    const words = ["binaryen", "linux-x86_64", "archive", "cargo", "any", "2", "-", "https://", "x", "#", "\t", "%", "../", "$(id)", "`id`", ";", "\\"];
    let s = ""; const n = 1 + r(14); for (let i = 0; i < n; i++) s += words[r(words.length)] + (r(3) ? " " : "");
    if (s.trim().startsWith("#") || s.trim() === "") s = "x " + s;
    console.log(s);' $((seed + k)))
  bad_case "random garbage $k" "$line"
  k=$((k + 1))
done

# --print with the real tools.lock: each platform's pins (no network)
for p in linux-x86_64 darwin-arm64 darwin-x86_64; do
  out=$(sh "$FT" --print --platform "$p" --node 2>&1)
  wb=$(awk -v p="$p" '$1 == "binaryen" && $2 == p { print $5 }' "$T_WEB/tools.lock")
  ws=$(awk -v p="$p" '$1 == "wasi-sdk" && $2 == p { print $5 }' "$T_WEB/tools.lock")
  if printf '%s\n' "$out" | grep -qx "platform $p" && printf '%s\n' "$out" | grep -q " $wb " && printf '%s\n' "$out" | grep -q " $ws " &&
    [ "$(printf '%s\n' "$out" | grep -c ' archive ')" = 3 ] && [ "$(printf '%s\n' "$out" | grep -c ' cargo ')" = 2 ]; then
    t_row "$N" "--print selects the $p pins (wasi-sdk, binaryen, node + 2 cargo tools)" PASS "binaryen $(printf '%s' "$wb" | cut -c1-12)…"
  else
    t_row "$N" "--print $p" FAIL "$(printf '%s\n' "$out" | head -n 2)"
  fi
done

# --- the real run on this host ------------------------------------------------------------------
reach=1
urls=$(awk '!/^[[:space:]]*#/ && NF == 9 && $2 == "linux-x86_64" && $3 == "archive" && $1 != "node" { print $8 }' "$T_WEB/tools.lock")
while IFS= read -r u; do
  [ -n "$u" ] || continue
  curl -fsSIL --retry 2 --connect-timeout 20 -o /dev/null "$u" 2>/dev/null || { reach=0; unreach=$u; }
done <<EOF
$urls
EOF
if [ "$(uname -s)" != Linux ] || [ "$(uname -m)" != x86_64 ]; then
  t_prereq "$N" "real archives (linux-x86_64) fetched into a fresh directory" "this host is not Linux x86_64"
elif [ "$reach" = 0 ]; then
  t_prereq "$N" "real archives (linux-x86_64) fetched into a fresh directory" "download site unreachable: ${unreach:-?}"
else
  TR="$T_WORK/real tools"
  t0=$(date +%s)
  sh "$FT" --tools "$TR" --no-cargo > "$T_WORK/real.out" 2>&1
  rc=$?
  t1=$(date +%s)
  nok=$(grep -c '^sha256 OK' "$T_WORK/real.out")
  nsm=$(grep -c '^smoke OK' "$T_WORK/real.out")
  if [ "$rc" = 0 ] && [ "$nok" = 2 ] && [ "$nsm" = 4 ] && [ -x "$TR/linux-x86_64/wasi-sdk-32.0-x86_64-linux/bin/clang" ] &&
    [ -x "$TR/linux-x86_64/binaryen-version_132/bin/wasm-opt" ]; then
    t_row "$N" "real wasi-sdk 32.0 + binaryen 132 archives downloaded, sha256 + size verified, extracted, smoke-run" PASS "$((t1 - t0)) s; $(grep '^smoke OK   bin/clang' "$T_WORK/real.out" | cut -c12-60)"
  else
    t_row "$N" "real archives fetched" FAIL "rc=$rc sha OK=$nok smoke=$nsm $(tail -n 2 "$T_WORK/real.out")"
  fi
  rm -rf "$TR"
  # the default tools dir: build_web.sh's tools, cargo tools included
  sh "$FT" > "$T_WORK/default.out" 2>&1
  rc=$?
  nsm=$(grep -c '^smoke OK' "$T_WORK/default.out")
  if [ "$rc" = 0 ] && [ "$nsm" = 6 ] && grep -q '^smoke OK   bin/wasm-bindgen: wasm-bindgen 0.2.130$' "$T_WORK/default.out" &&
    grep -q '^smoke OK   bin/wasm-tools: wasm-tools 1.263.0' "$T_WORK/default.out"; then
    t_row "$N" "default target/web-tools: wasi-sdk, binaryen, cargo install --locked wasm-bindgen-cli 0.2.130 + wasm-tools 1.263.0, every binary run once" PASS "6 x smoke OK"
  else
    t_row "$N" "default target/web-tools" FAIL "rc=$rc smoke=$nsm $(tail -n 2 "$T_WORK/default.out")"
  fi
fi
t_finish
