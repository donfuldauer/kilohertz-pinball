#!/bin/sh
# Self-test for scripts/validation/vk_validation_check.sh (issue #312 / KP-141;
# SPEC §4 Subphase 1.4 deliverable 1; D19; issue acceptance "The validation run
# of both targets reports no error-level message").
#
# Runs the checker on fixture logs trimmed from real vulkan-validationlayers
# 1.3.275 output (scripts/validation/tests/fixtures/) plus a few generated
# cases (long log, CRLF, empty, missing). No network, no GPU.
# Prints one line per case; exits non-zero if any case fails.

set -u

here=$(cd "$(dirname "$0")" && pwd)
check="$here/../vk_validation_check.sh"
fx="$here/fixtures"

tmp=$(mktemp -d "${TMPDIR:-/tmp}/vkcheck.XXXXXX") || exit 1
trap 'rm -rf "$tmp"' EXIT HUP INT TERM

pass=0
fail=0

# case <name> <expected-exit> <log> [required stdout substring]
run_case() {
    name=$1
    want=$2
    log=$3
    needle=${4:-}
    sh "$check" "$log" > "$tmp/out" 2> "$tmp/err"
    got=$?
    ok=1
    why=""
    if [ "$got" -ne "$want" ]; then
        ok=0
        why="exit $got, want $want"
    elif [ -n "$needle" ] && ! grep -F -q -e "$needle" "$tmp/out"; then
        ok=0
        why="stdout lacks '$needle'"
    elif [ "$want" -ge 2 ] && [ ! -s "$tmp/err" ]; then
        ok=0
        why="no message on stderr"
    fi
    if [ "$ok" -eq 1 ]; then
        pass=$((pass + 1))
        echo "PASS $name (exit $got)"
    else
        fail=$((fail + 1))
        echo "FAIL $name ($why)"
        sed 's/^/    out| /' "$tmp/out"
        sed 's/^/    err| /' "$tmp/err"
    fi
}

# --- the seven required cases ---
run_case "clean log -> 0" 0 "$fx/clean.log"
run_case "SYNC-HAZARD-READ-AFTER-WRITE error -> 1" 1 "$fx/sync_hazard.log" "SYNC-HAZARD-READ-AFTER-WRITE"
run_case "UNASSIGNED-Threading-MultipleThreads-Write error -> 1" 1 "$fx/threading.log" "UNASSIGNED-Threading-MultipleThreads-Write"
run_case "warnings and performance warnings only -> 0" 0 "$fx/warnings_only.log"
run_case "no layer marker -> 3" 3 "$fx/no_layer.log"
: > "$tmp/empty.log"
run_case "empty file -> 2" 2 "$tmp/empty.log"
run_case "missing file -> 2" 2 "$tmp/does-not-exist.log"

# --- context lines: offending line plus one line before and after ---
run_case "error printed with preceding context" 1 "$fx/sync_hazard.log" " 4: [device_loss_window] test playfield_only_frame"
run_case "error printed with following context" 1 "$fx/threading.log" " 7:     Objects: 1"
run_case "offending line is marked" 1 "$fx/threading.log" ">6: UNASSIGNED-Threading-MultipleThreads-Write(ERROR / SPEC)"

# --- long log with the error in the middle ---
{
    i=0
    while [ "$i" -lt 20000 ]; do
        cat "$fx/clean.log"
        i=$((i + 1))
        [ "$i" -ge 200 ] && break
    done
    grep -F 'SYNC-HAZARD-READ-AFTER-WRITE' "$fx/sync_hazard.log"
    i=0
    while [ "$i" -lt 5000 ]; do
        echo "Validation Information: [ UNASSIGNED-info-$i ] Object 0: handle = 0x1, type = VK_OBJECT_TYPE_DEVICE; | MessageID = 0x0 | filler info line $i"
        i=$((i + 1))
    done
} > "$tmp/long.log"
run_case "error in the middle of a long info log -> 1" 1 "$tmp/long.log" "SYNC-HAZARD-READ-AFTER-WRITE"

# --- CRLF line endings ---
for f in clean sync_hazard threading warnings_only no_layer; do
    awk '{ printf "%s\r\n", $0 }' "$fx/$f.log" > "$tmp/$f.crlf.log"
done
run_case "CRLF clean log -> 0" 0 "$tmp/clean.crlf.log"
run_case "CRLF sync hazard -> 1" 1 "$tmp/sync_hazard.crlf.log" "SYNC-HAZARD-READ-AFTER-WRITE"
run_case "CRLF threading -> 1" 1 "$tmp/threading.crlf.log" "UNASSIGNED-Threading-MultipleThreads-Write"
run_case "CRLF warnings only -> 0" 0 "$tmp/warnings_only.crlf.log"
run_case "CRLF no layer -> 3" 3 "$tmp/no_layer.crlf.log"

# --- other error forms named by the brief ---
printf '%s\n' "Validation Information: [ WARNING-CreateInstance-status-message ] Khronos Validation Layer Active" \
    "ERROR : VALIDATION - Message Id Number: 0 | Message Id Name: UNASSIGNED-CoreValidation-DrawState-InvalidImageLayout" \
    > "$tmp/old_format.log"
run_case "older 'ERROR : VALIDATION' severity format -> 1" 1 "$tmp/old_format.log" "UNASSIGNED-CoreValidation-"
printf '%s\n' "Validation ERROR: [ VUID-vkCmdDraw-None-02859 ] something" > "$tmp/upper.log"
run_case "'Validation ERROR' -> 1" 1 "$tmp/upper.log" "VUID-vkCmdDraw-None-02859"
printf '%s\n' "Validation Warning: [ UNASSIGNED-CoreValidation-Shader-OutputNotConsumed ] not an error" \
    > "$tmp/core_warn.log"
run_case "UNASSIGNED-CoreValidation- at warning level -> 0" 0 "$tmp/core_warn.log"

printf '%s\n' "INFO | LAYER:      Insert instance layer \"VK_LAYER_KHRONOS_validation\" (libVkLayer_khronos_validation.so)" \
    "VUID-vkCmdDraw-None-08600(ERROR / SPEC): msgNum: 1 - [ VUID-vkCmdDraw-None-08600 ] severity only in the messenger prefix" \
    > "$tmp/messenger_sev.log"
run_case "messenger '(ERROR / SPEC): msgNum:' severity -> 1" 1 "$tmp/messenger_sev.log" "VUID-vkCmdDraw-None-08600"

# --- the real base output: the error is in one line, the next lines are its continuation ---
grep -v -E 'SYNC-HAZARD|Objects: 1|name: NULL' "$fx/sync_hazard.log" > "$tmp/sync_removed.log"
run_case "sync fixture with the message removed -> 0" 0 "$tmp/sync_removed.log"

# --- allow-listed upstream false positive VUID-StandaloneSpirv-None-10684 /
# 0xb210f7c2 (layer 1.4.341 format; DECISIONS "#312 KP-141 — Allow-list ...") ---
run_case "10684 block x3 plus layer marker -> 0, count printed" 0 "$fx/spirv_10684.log" "allow-listed 3"

marker='INFO | LAYER:      Insert instance layer "VK_LAYER_KHRONOS_validation" (libVkLayer_khronos_validation.so)'
{
    cat "$fx/spirv_10684.log"
    echo "Validation Error: [ VUID-vkCmdDraw-None-02859 ] | MessageID = 0x1234 | other error"
} > "$tmp/10684_plus_other.log"
run_case "10684 plus another Validation Error -> 1" 1 "$tmp/10684_plus_other.log" "VUID-vkCmdDraw-None-02859"
grep -E '^>' "$tmp/out" > "$tmp/marked" || true
if [ -s "$tmp/marked" ] && ! grep -F -q -e 'StandaloneSpirv' "$tmp/marked" \
    && grep -F -q -e 'VUID-vkCmdDraw-None-02859' "$tmp/marked"; then
    pass=$((pass + 1))
    echo "PASS only the other error is marked with '>'"
else
    fail=$((fail + 1))
    echo "FAIL '>' lines are not exactly the other error"
    sed 's/^/    marked| /' "$tmp/marked"
fi

grep -v -F -e 'VK_LAYER_KHRONOS_validation' "$fx/spirv_10684.log" | grep -v -F -e 'device_loss_window' > "$tmp/10684_nomarker.log"
printf '%s\n' 'Validation Error: [ VUID-StandaloneSpirv-None-10684 ] | MessageID = 0xb210f7c2' > "$tmp/10684_only.log"
run_case "10684 block without any layer marker -> 3" 3 "$tmp/10684_nomarker.log"
run_case "single 10684 line, no real marker -> 3" 3 "$tmp/10684_only.log"

printf '%s\n' "$marker" 'Validation Error: [ VUID-StandaloneSpirv-None-10684 ] | MessageID = 0x12345678' \
    > "$tmp/10684_other_id.log"
run_case "10684 with a different MessageID -> 1" 1 "$tmp/10684_other_id.log" "0x12345678"
printf '%s\n' "$marker" 'Validation Error: [ VUID-vkCmdDraw-None-02859 ] | MessageID = 0xb210f7c2' \
    > "$tmp/other_vuid_same_id.log"
run_case "0xb210f7c2 with a different VUID -> 1" 1 "$tmp/other_vuid_same_id.log" "VUID-vkCmdDraw-None-02859"

awk '{ printf "%s\r\n", $0 }' "$fx/spirv_10684.log" > "$tmp/10684.crlf.log"
run_case "CRLF 10684 block x3 -> 0, count printed" 0 "$tmp/10684.crlf.log" "allow-listed 3"

# --- untrusted text: shell metacharacters are not executed ---
# shellcheck disable=SC2016 # the $(...) and backquotes must stay literal
printf '%s\n' 'Validation Information: [ x ] $(touch '"$tmp"'/pwned) `touch '"$tmp"'/pwned2` ; touch '"$tmp"'/pwned3' \
    > "$tmp/hostile.log"
run_case "shell metacharacters in log are inert -> 0" 0 "$tmp/hostile.log"
if [ -e "$tmp/pwned" ] || [ -e "$tmp/pwned2" ] || [ -e "$tmp/pwned3" ]; then
    fail=$((fail + 1))
    echo "FAIL log content was executed"
else
    pass=$((pass + 1))
    echo "PASS log content was not executed"
fi

# --- a directory is not a log ---
run_case "directory instead of file -> 2" 2 "$tmp"

echo "vk_validation_check self-test: $pass passed, $fail failed"
[ "$fail" -eq 0 ]
