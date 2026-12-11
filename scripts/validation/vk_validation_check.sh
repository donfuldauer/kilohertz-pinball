#!/bin/sh
# vk_validation_check.sh <log-file>
#
# Scan the captured stdout/stderr of a run under the Khronos Vulkan validation
# layer (VK_LOADER_LAYERS_ENABLE='*validation*', VK_LAYER_REPORT_FLAGS=info,warn,error,
# WGPU_VALIDATION=0) and fail on any error-level validation message.
# Issue #312 / KP-141; SPEC §4 Subphase 1.4 deliverable 1; D19.
#
# Exit codes:
#   0  the layer loaded and the log has no error-level validation message
#   1  at least one error-level validation message; every offending line is
#      printed to stdout with one line of context before and after it
#   2  the log file is missing, unreadable, not a regular file, or empty
#   3  no error-level message, but nothing shows that the layer ever loaded
#      (the check never passes vacuously)
#
# Observed layer format (vulkan-validationlayers 1.3.275 on lavapipe, run by
# the pin_app windowed targets with WGPU_VALIDATION=0; the layer's own
# default debug-utils messenger writes to stdout, one message per line,
# followed by indented "Objects: N" / "[i] 0x..., type: N, name: NULL" lines):
#   SYNC-HAZARD-READ-AFTER-WRITE(ERROR / SPEC): msgNum: -455515022 - Validation Error: [ SYNC-HAZARD-READ-AFTER-WRITE ] Object 0: handle = 0x..., type = VK_OBJECT_TYPE_QUEUE; | MessageID = 0xe4d96472 | vkQueueSubmit():  Hazard READ_AFTER_WRITE ...
#   <id>(WARNING / PERF): msgNum: N - Validation Performance Warning: [ <id> ] ...
# A host that registers its own debug-report callback (vulkaninfo) prints:
#   WARNING: [Validation] Code 0 : Validation Warning: [ UNASSIGNED-BestPractices-Error-Result ] ...
# With VK_LOADER_DEBUG=layer the loader prints the load marker:
#   INFO | LAYER:      Insert instance layer "VK_LAYER_KHRONOS_validation" (libVkLayer_khronos_validation.so)
# A clean run with only the #232 settings prints NO layer line at all, so the
# run must add VK_LOADER_DEBUG=layer or this check exits 3 (never vacuous).
#
# What counts as an error (case-insensitive where noted):
#   - "Validation Error" / "Validation ERROR" (any case) anywhere on the line;
#   - a SYNC-HAZARD-*, UNASSIGNED-Threading-* id on any line that is not a
#     warning or information message (these ids are only ever reported at
#     error level by the layer);
#   - an UNASSIGNED-CoreValidation-* id on a line that also carries ERROR
#     severity;
#   - a layer line whose severity field is ERROR: the messenger form
#     "<id>(ERROR / <TYPE>): msgNum: ..." and the older
#     "ERROR : VALIDATION - Message Id Number: ..." form.
# Loader lines ("ERROR | LAYER: ...", "WARNING | LAYER: ...") and program
# output such as "error: XDG_RUNTIME_DIR is invalid" are not validation
# messages and are not errors here.
# What is NOT an error: "Validation Warning:", "Validation Performance
# Warning:", "Validation Information:"/info-level text, and ordinary program
# output (test names, panics are judged by the test harness, not here).
#
# Layer-loaded markers: "VK_LAYER_KHRONOS_validation", "Validation Layer",
# or any "Validation <level>" layer message of any level.
#
# The log is untrusted text: nothing in it is executed, every variable is
# quoted, and non-printable bytes (CR from CRLF logs, NUL, escape sequences)
# are removed before matching and printing.

set -u

if [ "$#" -ne 1 ]; then
    echo "usage: vk_validation_check.sh <log-file>" >&2
    exit 2
fi

log=$1

if [ ! -e "$log" ]; then
    echo "vk_validation_check: log file '$log' does not exist" >&2
    exit 2
fi
if [ ! -f "$log" ]; then
    echo "vk_validation_check: '$log' is not a regular file" >&2
    exit 2
fi
if [ ! -r "$log" ]; then
    echo "vk_validation_check: log file '$log' is not readable" >&2
    exit 2
fi
if [ ! -s "$log" ]; then
    echo "vk_validation_check: log file '$log' is empty" >&2
    exit 2
fi

# Keep tab, newline and printable ASCII only. This drops CR (CRLF logs), NUL
# (which would make grep treat the log as binary) and terminal escapes.
clean() {
    LC_ALL=C tr -cd '\11\12\40-\176' < "$log"
}

nonerror_level='Validation (Warning|Performance Warning|Perf Warning|Information|Info|Verbose)[[:space:]]*:'

error_re='[Vv][Aa][Ll][Ii][Dd][Aa][Tt][Ii][Oo][Nn][[:space:]]+[Ee][Rr][Rr][Oo][Rr]'
error_re="$error_re|SYNC-HAZARD-|UNASSIGNED-Threading-"
error_re="$error_re|ERROR[^A-Za-z]*UNASSIGNED-CoreValidation-|UNASSIGNED-CoreValidation-.*ERROR"
error_re="$error_re|^[[:space:]]*ERROR[[:space:]]*:[[:space:]]*\\[?[[:space:]]*VALIDATION"
error_re="$error_re|\\(ERROR / [A-Z]+\\):[[:space:]]*msgNum:"

# Line numbers of error-level lines (warning/info lines excluded unless they
# also say "Validation Error").
error_lines=$(clean | LC_ALL=C grep -n -E -e "$error_re" \
    | LC_ALL=C grep -v -E -e "^[0-9]+:.*($nonerror_level)" ; \
    clean | LC_ALL=C grep -n -E -e "$nonerror_level" \
    | LC_ALL=C grep -E -e '[Vv][Aa][Ll][Ii][Dd][Aa][Tt][Ii][Oo][Nn][[:space:]]+[Ee][Rr][Rr][Oo][Rr]')

if [ -n "$error_lines" ]; then
    nums=$(printf '%s\n' "$error_lines" | LC_ALL=C sed -n 's/^\([0-9][0-9]*\):.*/\1/p' | sort -n -u)
    count=$(printf '%s\n' "$nums" | LC_ALL=C grep -c -E '^[0-9]+$')
    echo "vk_validation_check: $count error-level validation message line(s) in '$log':"
    # Print each offending line with one line of context, using awk on the
    # cleaned text (no evaluation of log content).
    clean | LC_ALL=C awk -v list="$(printf '%s\n' "$nums" | tr '\n' ' ')" '
        BEGIN { n = split(list, a, " "); for (i = 1; i <= n; i++) if (a[i] != "") want[a[i] + 0] = 1 }
        { line[NR] = $0 }
        END {
            last = 0
            for (i = 1; i <= NR; i++) {
                if (!(i in want)) continue
                from = i - 1; if (from < 1) from = 1
                to = i + 1; if (to > NR) to = NR
                if (from <= last) from = last + 1
                else if (last > 0) print "--"
                for (j = from; j <= to; j++) {
                    mark = (j in want) ? ">" : " "
                    printf "%s%d: %s\n", mark, j, line[j]
                }
                last = to
            }
        }'
    exit 1
fi

marker_re='VK_LAYER_KHRONOS_validation|Validation Layer|Validation (Error|Warning|Performance Warning|Perf Warning|Information|Info|Verbose)[[:space:]]*:'
if ! clean | LC_ALL=C grep -q -i -E -e "$marker_re"; then
    echo "vk_validation_check: no error-level message, but '$log' shows no sign that the Vulkan validation layer loaded (expected VK_LAYER_KHRONOS_validation, 'Validation Layer' or a layer message); refusing to pass vacuously" >&2
    exit 3
fi

echo "vk_validation_check: '$log': validation layer loaded, no error-level message"
exit 0
