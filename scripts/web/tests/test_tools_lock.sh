#!/bin/sh
# #178 KP-084 AC8 (REQ-WEB-026): the pins in scripts/web/tools.lock against their publishers.
#   - format: every non-comment row has 9 columns, https URLs, all three platform keys have a
#     wasi-sdk and a binaryen row, and fetch_tools.sh --print accepts the file
#   - wasm-bindgen-cli's version equals Cargo.lock's wasm-bindgen
#   - wasi-sdk 32 (no checksum file is published): each pin equals the GitHub release asset
#     digest (the sha256 of the asset bytes) and size. Source, in order: the GitHub API
#     (api.github.com/repos/WebAssembly/wasi-sdk/releases/tags/wasi-sdk-32, assets[].digest;
#     $GITHUB_TOKEN when set), else downloading every asset the URL pattern names from
#     github.com and hashing it ("digest via download"). The row evidence says which source and
#     which assets were checked.
#   - binaryen version_132: each pin equals the published <archive>.sha256
#   - node 22.23.5: each pin equals SHASUMS256.txt; the cargo tools: the crates.io index cksum
# A host that cannot reach a publisher is a missing prerequisite (SKIPPED; FAIL under
# KHZ_WEB_REQUIRE_NETWORK=1). A mismatch is always a FAIL.
set -u
# shellcheck source=/dev/null  # sibling common.sh, checked as its own file
. "$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)/common.sh"
N=ac8-tools-lock
LOCK=$T_WEB/tools.lock
rows() { awk '!/^[[:space:]]*#/ && NF > 0' "$LOCK"; }
C="curl -fsSL --retry 3 --connect-timeout 30"

# --- format -------------------------------------------------------------------------------------
bad=$(rows | awk 'NF != 9 { print NR": "NF" columns" }')
if [ -z "$bad" ] && [ "$(rows | wc -l | tr -d ' ')" -ge 11 ]; then
  t_row "$N" "every tools.lock row has 9 columns" PASS "$(rows | wc -l | tr -d ' ') rows"
else
  t_row "$N" "every tools.lock row has 9 columns" FAIL "$bad"
fi
bad=$(rows | awk '$8 !~ /^https:\/\// || ($9 != "none" && $9 !~ /^https:\/\//) { print $1, $2 }')
if [ -z "$bad" ]; then t_row "$N" "every url and upstream_checksum is https (or none)" PASS ""; else t_row "$N" "urls are https" FAIL "$bad"; fi
miss=""
for t in wasi-sdk binaryen; do
  for p in linux-x86_64 darwin-arm64 darwin-x86_64; do
    [ "$(rows | awk -v t="$t" -v p="$p" '$1 == t && $2 == p' | wc -l | tr -d ' ')" = 1 ] || miss="$miss $t/$p"
  done
done
if [ -z "$miss" ]; then t_row "$N" "linux-x86_64, darwin-arm64, darwin-x86_64 each have one wasi-sdk and one binaryen row" PASS ""; else t_row "$N" "platform rows" FAIL "missing:$miss"; fi
if sh "$T_WEB/fetch_tools.sh" --print --platform linux-x86_64 > /dev/null 2>&1; then
  t_row "$N" "fetch_tools.sh validates the committed tools.lock" PASS ""
else
  t_row "$N" "fetch_tools.sh validates the committed tools.lock" FAIL "$(sh "$T_WEB/fetch_tools.sh" --print 2>&1 | head -n 3)"
fi
lockv=$(awk '/^name = "wasm-bindgen"$/ { getline; gsub(/^version = "|"$/, ""); print; exit }' "$T_REPO/Cargo.lock")
pinv=$(rows | awk '$1 == "wasm-bindgen-cli" { print $4 }')
if [ -n "$lockv" ] && [ "$lockv" = "$pinv" ]; then
  t_row "$N" "wasm-bindgen-cli pin = Cargo.lock wasm-bindgen" PASS "$pinv"
else
  t_row "$N" "wasm-bindgen-cli pin = Cargo.lock wasm-bindgen" FAIL "tools.lock $pinv, Cargo.lock $lockv"
fi

# --- wasi-sdk digests ---------------------------------------------------------------------------
# url_digest URL: "<sha256> <bytes>" of the downloaded bytes (streamed, nothing stored), or fails.
url_digest() {
  u_rc=$T_WORK/curl.rc
  u_res=$( { $C "$1"; echo $? > "$u_rc"; } | node -e '
    const h = require("crypto").createHash("sha256"); let n = 0;
    process.stdin.on("data", (d) => { h.update(d); n += d.length; });
    process.stdin.on("end", () => console.log(h.digest("hex") + " " + n));')
  [ "$(cat "$u_rc" 2>/dev/null)" = 0 ] || return 1
  printf '%s\n' "$u_res"
}
WREL=https://github.com/WebAssembly/wasi-sdk/releases/download/wasi-sdk-32
API=https://api.github.com/repos/WebAssembly/wasi-sdk/releases/tags/wasi-sdk-32
auth=""
[ -n "${GITHUB_TOKEN:-}" ] && auth="Authorization: Bearer $GITHUB_TOKEN"
source=""
if [ -n "$auth" ]; then
  $C -H "$auth" -H 'Accept: application/vnd.github+json' "$API" > "$T_WORK/release.json" 2> "$T_WORK/api.err" && source=api
else
  $C -H 'Accept: application/vnd.github+json' "$API" > "$T_WORK/release.json" 2> "$T_WORK/api.err" && source=api
fi
api_note="api.github.com: $(head -n 1 "$T_WORK/api.err" 2>/dev/null)"
if [ "$source" = api ]; then
  # every wasi-sdk-32.0-*.tar.gz asset: "<name> <sha256> <size>"
  node -e '
    const r = JSON.parse(require("fs").readFileSync(process.argv[1], "utf8"));
    for (const a of r.assets || []) if (/^wasi-sdk-32\.0-.*\.tar\.gz$/.test(a.name))
      console.log(a.name, String(a.digest || "").replace(/^sha256:/, ""), a.size);' "$T_WORK/release.json" > "$T_WORK/digests.txt" || source=""
fi
if [ "$source" != api ]; then
  # The URL pattern and spike S11's RESULTS.md (sections 2.1 and 9) name these assets; the
  # Windows ones exist under the same pattern (no pin, no reference value: digest recorded only).
  : > "$T_WORK/digests.txt"
  fails=""
  for a in x86_64-linux arm64-linux arm64-macos x86_64-macos x86_64-windows arm64-windows; do
    name=wasi-sdk-32.0-$a.tar.gz
    if d=$(url_digest "$WREL/$name"); then
      echo "$name $d" >> "$T_WORK/digests.txt"
    else
      fails="$fails $name"
    fi
  done
  source=download
  [ -z "$fails" ] || source=""
fi
if [ -z "$source" ]; then
  t_prereq "$N" "wasi-sdk pins = GitHub release asset digests" "neither the GitHub API nor the github.com release downloads are reachable ($api_note; download failed:${fails:-})"
else
  checked=""
  bad=""
  for p in linux-x86_64 darwin-arm64 darwin-x86_64; do
    # shellcheck disable=SC2046  # intentional word splitting of the awk fields
    set -- $(rows | awk -v p="$p" '$1 == "wasi-sdk" && $2 == p { print $5, $6, $8 }')
    name=${3##*/}
    got=$(awk -v n="$name" '$1 == n { print $2, $3 }' "$T_WORK/digests.txt")
    if [ "$got" = "$1 $2" ]; then checked="$checked $name"; else bad="$bad $name(pin $1 $2, release ${got:-absent})"; fi
  done
  # arm64-linux is no build host: compare with the value spike S11 recorded (RESULTS.md 2.1).
  ref="b2070865e6cb0c1e97a38e6ac8d9c37a9dfcd0752764ebabc6bacd3e60cedb96 142940986"
  got=$(awk '$1 == "wasi-sdk-32.0-arm64-linux.tar.gz" { print $2, $3 }' "$T_WORK/digests.txt")
  if [ "$got" = "$ref" ]; then checked="$checked wasi-sdk-32.0-arm64-linux.tar.gz(=S11)"; else bad="$bad arm64-linux(S11 $ref, release ${got:-absent})"; fi
  others=$(awk '$1 !~ /-(x86_64-linux|arm64-linux|arm64-macos|x86_64-macos)\.tar\.gz$/ { printf " %s=%s/%s", $1, substr($2, 1, 16), $3 }' "$T_WORK/digests.txt")
  cp "$T_WORK/digests.txt" "$T_WORK/../wasi_sdk_32_digests.txt" 2>/dev/null || true
  if [ -z "$bad" ]; then
    t_row "$N" "wasi-sdk pins = GitHub release asset digests (digest via $source)" PASS "checked:$checked; also hashed (unpinned):$others"
  else
    t_row "$N" "wasi-sdk pins = GitHub release asset digests (digest via $source)" FAIL "mismatch:$bad"
  fi
fi

# --- binaryen .sha256 files ---------------------------------------------------------------------
bad=""
ok=0
unreach=""
for p in linux-x86_64 darwin-arm64 darwin-x86_64; do
  # shellcheck disable=SC2046  # intentional word splitting of the awk fields
  set -- $(rows | awk -v p="$p" '$1 == "binaryen" && $2 == p { print $5, $8, $9 }')
  if pub=$($C "$3" 2>/dev/null); then
    if [ "$pub" = "$1  ${2##*/}" ]; then ok=$((ok + 1)); else bad="$bad $p(published: $pub)"; fi
  else
    unreach="$unreach $3"
  fi
done
if [ -n "$unreach" ]; then
  t_prereq "$N" "binaryen pins = published .sha256 files" "unreachable:$unreach"
elif [ -z "$bad" ]; then
  t_row "$N" "binaryen pins = published .sha256 files (3 platforms)" PASS "$ok equal"
else
  t_row "$N" "binaryen pins = published .sha256 files" FAIL "$bad"
fi

# --- node SHASUMS256.txt, crates.io index checksums ---------------------------------------------
if $C https://nodejs.org/dist/v22.23.5/SHASUMS256.txt > "$T_WORK/SHASUMS256.txt" 2>/dev/null; then
  bad=$(rows | awk '$1 == "node" { n = $8; sub(/^.*\//, "", n); print $5 "  " n }' | while IFS= read -r l; do grep -qxF "$l" "$T_WORK/SHASUMS256.txt" || echo "$l"; done)
  if [ -z "$bad" ]; then t_row "$N" "node pins = nodejs.org SHASUMS256.txt (3 platforms)" PASS ""; else t_row "$N" "node pins = SHASUMS256.txt" FAIL "$bad"; fi
else
  t_prereq "$N" "node pins = nodejs.org SHASUMS256.txt" "nodejs.org unreachable"
fi
for c in wasm-bindgen-cli wasm-tools; do
  # shellcheck disable=SC2046  # intentional word splitting of the awk fields
  set -- $(rows | awk -v c="$c" '$1 == c { print $4, $5, $9 }')
  if idx=$($C "$3" 2>/dev/null); then
    got=$(printf '%s\n' "$idx" | node -e '
      const v = process.argv[1]; let out = "";
      for (const l of require("fs").readFileSync(0, "utf8").split("\n")) { if (!l) continue; const j = JSON.parse(l); if (j.vers === v) out = j.cksum; }
      console.log(out);' "$1")
    if [ "$got" = "$2" ]; then t_row "$N" "$c $1 pin = crates.io index cksum" PASS "$(printf '%s' "$2" | cut -c1-16)…"; else t_row "$N" "$c $1 pin = crates.io index cksum" FAIL "index: ${got:-absent}"; fi
  else
    t_prereq "$N" "$c pin = crates.io index cksum" "index.crates.io unreachable"
  fi
done
t_finish
