#!/usr/bin/env python3
"""List citations of the deleted specification and record documents in tracked files.

Usage:
    python3 -I scripts/citation_check.py [--list] [--root DIR]

The repository holds no specification, decision log, run log, human queue or acceptance sheet
(docs/PROCESS.md). Comments, docs and scripts must not cite them. This script
scans every file `git ls-files` lists under the root (the repository root by default) and flags:

* the file names `docs/SPEC.md`, `SPEC.md`, `PLAN.md`, `HUMAN_QUEUE.md`, `HUMAN_ACCEPTANCE.md`,
  `DECISIONS.md`, `RUN_LOG.md`;
* section citations `SPEC §`, `SPEC Appendix`, `PLAN §` (and `PLAN Appendix`);
* bare appendix names `Appendix <X>` and `Appendix <X>.<n>` (a capital letter: `Appendix A`,
  `Appendix A.1`, `Appendix C`; lower-case "appendix" prose and "Appendix" without a letter are
  not flagged);
* requirement ids `REQ-<AREA>-<NNN>`;
* requirement ids in identifiers and text, in any case and position: `req_<area>_<nnn>`, as in a
  test function name `fn req_web_009_x()`, `fn x_req_web_025()` or `fn a_req_cab_005_b()`;
* the requirement-id wording `REQ ID`, `REQ IDs`, `REQ-ID` and an area without a number such as
  `REQ-LAT`;
* the per-unit folders of the old record layout, `docs/decisions/` and `docs/queue/`.

Exit status: 0 when nothing is cited, 1 when at least one citation is found, 2 on a usage error.
A violation prints as `path:line: text`. `--list` also prints the allow-listed hits with the
reason each is exempt, so a reviewer can see what the allow-list covers.

Allow-list (only the guard itself; every entry names its reason):

* this script and its test (they spell the patterns);
* the guard's own list of the five deleted files: the file-check step of the `citation-guard`
  job in .github/workflows/ci.yml and the spec_ci test that asserts that list
  (tests/spec_ci/tests/spec_ci_yml.rs).

Nothing else is exempt: tables, embedded data, fixtures, goldens, test titles and workflow step
names carry no citation.

The CI job `citation-guard` (.github/workflows/ci.yml) runs this script on every pull request and
also fails when any of the five deleted files exists again.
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
    re.compile(r"\bAppendix [A-Z](?:\.[0-9]+)?\b"),
    re.compile(r"\bREQ-[A-Z]+-[0-9]+"),
    re.compile(r"req_[a-z]+_[0-9]{3}", re.IGNORECASE),
    re.compile(r"\bREQ[ -]IDs?\b"),
    re.compile(r"\bREQ-[A-Z]+\b"),
    re.compile(r"\bdocs/(?:decisions|queue)/"),
]

SELF = {"scripts/citation_check.py", "scripts/tests/citation_check_test.py"}

# The guard's own list of the deleted files: single lines (path regex, line regex, reason).
ALLOW_LINES = [
    (r"^\.github/workflows/ci\.yml$", r"^\s*for f in docs/SPEC\.md ", "the citation-guard job's list of the deleted files"),
    (r"^tests/spec_ci/tests/spec_ci_yml\.rs$", r'^\s*"docs/(?:SPEC|HUMAN_QUEUE|HUMAN_ACCEPTANCE|DECISIONS|RUN_LOG)\.md",$', "the citation-guard test's list of the deleted files"),
    (r"^tests/spec_ci/tests/spec_ci_yml\.rs$", r'contains\("docs/SPEC\.md"\)', "the citation-guard test finds the file-check step"),
]

def allow_reason(path: str, line: str) -> str | None:
    """Why the hit at `path:n` is exempt, or None when it is a violation."""
    if path in SELF:
        return "the checker and its test spell the patterns"
    for path_re, line_re, reason in ALLOW_LINES:
        if re.search(path_re, path) and re.search(line_re, line):
            return reason
    return None


def scan_text(path: str, text: str) -> list[tuple[int, str, str | None]]:
    """Every citation line of `text` as (line number, line, allow reason or None)."""
    lines = text.split("\n")
    hits = []
    for n, line in enumerate(lines, 1):
        if any(p.search(line) for p in PATTERNS):
            hits.append((n, line.rstrip(), allow_reason(path, line)))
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
