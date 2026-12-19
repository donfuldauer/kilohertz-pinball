#!/usr/bin/env python3
"""List citations of the deleted specification and record documents in tracked files.

Usage:
    python3 -I scripts/citation_check.py [--list] [--root DIR]

The repository holds no specification, decision log, run log, human queue or acceptance sheet
(docs/PROCESS.md, "Transition note"). Comments, docs and scripts must not cite them. This script
scans every file `git ls-files` lists under the root (the repository root by default) and flags:

* the file names `docs/SPEC.md`, `SPEC.md`, `PLAN.md`, `HUMAN_QUEUE.md`, `HUMAN_ACCEPTANCE.md`,
  `DECISIONS.md`, `RUN_LOG.md`;
* section citations `SPEC §`, `SPEC Appendix`, `PLAN §` (and `PLAN Appendix`);
* requirement ids `REQ-<AREA>-<NNN>`;
* the per-unit folders of the old record layout, `docs/decisions/` and `docs/queue/`.

Exit status: 0 when nothing is cited, 1 when at least one citation is found, 2 on a usage error.
A violation prints as `path:line: text`. `--list` also prints the allow-listed hits with the
reason each is exempt, so a reviewer can see what the allow-list covers.

Allow-list (kept small; every entry names its reason):

* this script and its test (they spell the patterns);
* the Transition note of docs/PROCESS.md (one paragraph; the process rewrite removes it);
* files that name a removed file on purpose or hold data that a test asserts byte for byte:
  the spikes workflow-filter test (it asserts the removed files stay out of the path filters), the
  spike log-split test data, and the data fixtures listed in `ALLOW_FILES`;
* bundled, embedded and pinned data files (`ALLOW_DATA_PATHS`): a comment edit moves a digest;
* single lines whose text a test asserts (`ALLOW_LINES`): test titles that embed a requirement id
  (renaming them would change test ids and filters), and strings another test compares;
* `PENDING_OUTSIDE_OWNED_PATHS`: vendored and pinned files outside the paths the removal unit
  owned. The follow-up that cleans them empties this list; nothing else may be added to it.
"""

from __future__ import annotations

import os
import re
import subprocess
import sys

PATTERNS = [
    re.compile(
        r"\b(?:SPEC|PLAN|HUMAN_QUEUE|HUMAN_ACCEPTANCE|DECISIONS|RUN_LOG)\.md\b"
    ),
    re.compile(r"\bSPEC §"),
    re.compile(r"\bSPEC Appendix"),
    re.compile(r"\bPLAN §"),
    re.compile(r"\bPLAN Appendix"),
    re.compile(r"\bREQ-[A-Z]+-[0-9]+"),
    re.compile(r"\bdocs/(?:decisions|queue)/"),
]

SELF = {"scripts/citation_check.py", "scripts/tests/citation_check_test.py"}

# Whole files that name a removed file or cite a requirement on purpose, with the reason.
ALLOW_FILES = {
    "tests/spec_ci/tests/spec_spikes_yml.rs": "asserts the spikes workflow filters do not list the removed files",
    "spikes/spec_0_1/tests/spec_log_split.rs": "spike test data: a frozen log layout the splitter reads",
    "crates/pin_sim/tests/fixtures/autoplay/greybox_452eedf/glass.toml": "data fixture (replay and autoplay input)",
    "crates/pin_sim/tests/fixtures/autoplay/greybox_452eedf/layout.toml": "data fixture (replay and autoplay input)",
    "crates/pin_sim/tests/fixtures/replay_table/layout.toml": "data fixture (replay hash input)",
    "crates/pin_tablegen/tests/fixtures/apex_layout.toml": "data fixture (verbatim layout)",
    "crates/pin_tablegen/tests/fixtures/mech_kit/main_nodes.digests": "golden digests file",
    "crates/pin_web/tests/fixtures/zipcorpus/expected.txt": "golden corpus listing",
    "crates/pin_script/tests/spec_fixtures/kp073/dump_digests.txt": "golden digests file",
    "crates/pin_script/tests/spec_fixtures/kp073/format_a_expected.txt": "golden expected text",
    "crates/pin_script/tests/spec_fixtures/kp073/glibc_wrong_subnormal_vectors.txt": "golden vectors",
}
for _name in (
    "bad_env_import",
    "bad_other_module",
    "bad_wasi_import",
    "eh_mixed",
    "eh_try_table",
    "good",
    "invalid_type",
    "relaxed_madd",
    "relaxed_trunc",
):
    ALLOW_FILES["scripts/web/tests/fixtures/%s.wat" % _name] = "wasm fixture module text"

# Data files whose bytes are bundled, embedded or pinned: tests compare the bundles byte for byte
# against goldens (tables), the build embeds the files (`include_str!`), or scripts read the pins.
# A comment edit in them moves a digest, so they stay as they are (path regex, reason).
ALLOW_DATA_PATHS = [
    (r"^tables/[^/]+/[^/]+\.(?:toml|lua)$", "table source copied verbatim into the bundles the digest tests pin"),
    (r"^crates/pin_core/data/[^/]+\.toml$", "embedded data file (include_str!)"),
    (r"^crates/pin_input/profiles/[^/]+\.toml$", "embedded input profile (include_str!)"),
    (r"^scripts/web/engines/adv/[^/]+\.(?:wat|lua)$", "engine test input whose digests the per-tick budget cases pin"),
    (r"^scripts/web/(?:engines/engines|tools)\.lock$", "pin files read by the web scripts and used as cache keys"),
]

# Single lines a test asserts, or test titles that embed a requirement id (path regex, line regex).
ALLOW_LINES = [
    (r"\.test\.(?:mjs|cjs|js)$", r"^\s*test\(\s*['\"]REQ-", "node test title with a requirement id"),
    (r"^\.github/workflows/(?:ci|web)\.yml$", r"^\s*- name: .*\(REQ-WEB-0", "workflow step name asserted by tests/spec_ci"),
    (r"^tests/spec_ci/tests/spec_web_yml\.rs$", r"Size report \(REQ-WEB-012", "the step name the workflow test asserts"),
    (r"^crates/pin_app/tests/windowed/(?:main|verdict)\.rs$", r"\(REQ-LAT-00[124]\)", "verdict check names the windowed tests compare"),
    (r"^crates/pin_tablegen/src/parts/validate\.rs$", r"REQ-VIS-006 requires", "message that tests.rs asserts contains the id"),
    (r"^crates/pin_tablegen/src/parts/tests\.rs$", r'contains\("REQ-VIS-006"\)', "asserts the validator message above"),
    (r"^crates/pin_web_audio/tests/spec_kp086/page/index\.html$", r"REQ-WEB-022", "browser test page title"),
]

# Outside the paths the removal unit owned (vendored code, pinned data). A follow-up empties these.
PENDING_OUTSIDE_OWNED_PATHS = [
    (r"^third_party/(?!.*KHZ_PATCHES\.md$)", "vendored and third-party harness files"),
    (r"^versions\.toml$", "root pin file"),
    (r"^physics_defaults\.toml$", "embedded defaults file read at build time"),
]

PROCESS_NOTE_MARKER = "**Transition note.**"


def process_note_lines(lines: list[str]) -> set[int]:
    """Line numbers (1-based) of the Transition note paragraph of docs/PROCESS.md."""
    out: set[int] = set()
    inside = False
    for n, line in enumerate(lines, 1):
        if not inside and line.startswith(PROCESS_NOTE_MARKER):
            inside = True
        if inside:
            if not line.strip():
                break
            out.add(n)
    return out


def allow_reason(path: str, line: str, n: int, note: set[int]) -> str | None:
    """Why the hit at `path:n` is exempt, or None when it is a violation."""
    if path in SELF:
        return "the checker and its test spell the patterns"
    if path in ALLOW_FILES:
        return ALLOW_FILES[path]
    if path == "docs/PROCESS.md" and n in note:
        return "Transition note (removed by the process rewrite)"
    for path_re, reason in ALLOW_DATA_PATHS:
        if re.search(path_re, path):
            return reason
    for path_re, line_re, reason in ALLOW_LINES:
        if re.search(path_re, path) and re.search(line_re, line):
            return reason
    for path_re, reason in PENDING_OUTSIDE_OWNED_PATHS:
        if re.search(path_re, path):
            return "pending, outside the owned paths: " + reason
    return None


def scan_text(path: str, text: str) -> list[tuple[int, str, str | None]]:
    """Every citation line of `text` as (line number, line, allow reason or None)."""
    lines = text.split("\n")
    note = process_note_lines(lines) if path == "docs/PROCESS.md" else set()
    hits = []
    for n, line in enumerate(lines, 1):
        if any(p.search(line) for p in PATTERNS):
            hits.append((n, line.rstrip(), allow_reason(path, line, n, note)))
    return hits


def tracked_files(root: str) -> list[str]:
    out = subprocess.run(
        ["git", "-C", root, "ls-files", "-z"], check=True, capture_output=True
    ).stdout
    return [p.decode("utf-8", "replace") for p in out.split(b"\0") if p]


def scan_repo(root: str) -> list[tuple[str, int, str, str | None]]:
    """Every citation in the tracked files under `root`: (path, line number, line, reason)."""
    found = []
    for path in tracked_files(root):
        full = os.path.join(root, path)
        if not os.path.isfile(full):
            continue
        with open(full, "rb") as f:
            data = f.read()
        if b"\0" in data[:8192]:
            continue
        for n, line, reason in scan_text(path, data.decode("utf-8", "replace")):
            found.append((path, n, line, reason))
    return found


def main(argv: list[str]) -> int:
    show_all = False
    root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    args = list(argv)
    while args:
        a = args.pop(0)
        if a == "--list":
            show_all = True
        elif a == "--root" and args:
            root = args.pop(0)
        else:
            print(__doc__, file=sys.stderr)
            return 2
    hits = scan_repo(root)
    bad = [h for h in hits if h[3] is None]
    for path, n, line, reason in hits:
        if reason is None:
            print("%s:%d: %s" % (path, n, line.strip()[:200]))
        elif show_all:
            print("%s:%d: allowed (%s): %s" % (path, n, reason, line.strip()[:160]))
    allowed = len(hits) - len(bad)
    print(
        "citation_check: %d citation(s) of the deleted documents, %d allow-listed"
        % (len(bad), allowed),
        file=sys.stderr,
    )
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
