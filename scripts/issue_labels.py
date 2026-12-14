#!/usr/bin/env python3
"""Add and remove labels on a GitHub issue without a DELETE request.

Usage:
    python3 scripts/issue_labels.py <issue> [+label ...] [-label ...] [--repo owner/name]
                                    [--skip-if label ...]

Examples:
    python3 scripts/issue_labels.py 100 +in-progress -ready        # claim (work-issue §1 step 4)
    python3 scripts/issue_labels.py 101 +ready -blocked \
        --skip-if status:blocked-failure                           # unblock (work-issue §7 step 3)
    python3 scripts/issue_labels.py 100 -in-progress               # close-out (work-issue §7 step 4)

The script reads the issue's current labels (GET) and writes the whole new list in one
`PUT repos/<repo>/issues/<n>/labels` call, so the issue is never left without its status label in
between. It never sends `DELETE`: `.claude/settings.json` denies `gh api -X DELETE *` for
unattended sessions, and this script is the sanctioned way for agents to remove a label
(DECISIONS.md "Process — Label changes go through scripts/issue_labels.py"). It works on open and
closed issues. `--skip-if` leaves the issue unchanged when it carries any of the named labels (for
example a person's `status:blocked-failure` hold). Exit status is 0 on success or skip, 1 on a
GitHub error, 2 on bad arguments.
"""

from __future__ import annotations

import json
import subprocess
import sys

DEFAULT_REPO = "donfuldauer/kilohertz-pinball"


def gh_api(args: list[str], stdin: str | None = None) -> object:
    proc = subprocess.run(
        ["gh", "api", *args],
        input=stdin,
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        sys.stderr.write(proc.stderr or proc.stdout)
        raise SystemExit(1)
    return json.loads(proc.stdout) if proc.stdout.strip() else None


def parse(argv: list[str]) -> tuple[str, str, list[str], list[str], list[str]]:
    repo = DEFAULT_REPO
    issue = ""
    add: list[str] = []
    remove: list[str] = []
    skip_if: list[str] = []
    mode = "labels"
    it = iter(argv)
    for arg in it:
        if arg == "--repo":
            repo = next(it, "")
        elif arg == "--skip-if":
            mode = "skip"
        elif mode == "skip":
            skip_if.append(arg)
        elif not issue and arg.isdigit():
            issue = arg
        elif arg.startswith("+") and len(arg) > 1:
            add.append(arg[1:])
        elif arg.startswith("-") and len(arg) > 1:
            remove.append(arg[1:])
        else:
            sys.stderr.write(f"unexpected argument {arg!r}\n{__doc__}")
            raise SystemExit(2)
    if not issue or not repo or not (add or remove):
        sys.stderr.write(__doc__ or "")
        raise SystemExit(2)
    overlap = set(add) & set(remove)
    if overlap:
        sys.stderr.write(f"label(s) both added and removed: {sorted(overlap)}\n")
        raise SystemExit(2)
    return repo, issue, add, remove, skip_if


def main(argv: list[str]) -> int:
    repo, issue, add, remove, skip_if = parse(argv)
    current = gh_api([f"repos/{repo}/issues/{issue}/labels?per_page=100"])
    names = [label["name"] for label in current]  # type: ignore[union-attr]
    held = [name for name in skip_if if name in names]
    if held:
        print(f"#{issue}: skipped (carries {', '.join(held)}); labels {names}")
        return 0
    target = [name for name in names if name not in remove]
    target += [name for name in add if name not in target]
    if target == names:
        print(f"#{issue}: unchanged {names}")
        return 0
    result = gh_api(
        ["-X", "PUT", f"repos/{repo}/issues/{issue}/labels", "--input", "-"],
        stdin=json.dumps({"labels": target}),
    )
    got = sorted(label["name"] for label in result)  # type: ignore[union-attr]
    if got != sorted(target):
        sys.stderr.write(f"#{issue}: wrote {sorted(target)} but GitHub reports {got}\n")
        return 1
    print(f"#{issue}: {names} -> {target}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
