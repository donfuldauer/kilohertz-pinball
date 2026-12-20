#!/usr/bin/env python3
"""Read and change a GitHub issue's status (Backlog, Todo, In progress, In review, ...).

Work-unit progress is GitHub's built-in issue status (docs/PROCESS.md P1 "Statuses"), not a
label. This helper is the one sanctioned way for a session to read or move it.

Usage:
    python3 scripts/issue_status.py <n> <status> [--if <status> ...] [--repo owner/name]
    python3 scripts/issue_status.py get <n> [--repo owner/name]
    python3 scripts/issue_status.py list <status> [--state open|closed|all] [--label <label> ...]
                                    [--repo owner/name]
    python3 scripts/issue_status.py migrate [--dry-run | --apply] [--repo owner/name]

Examples:
    python3 scripts/issue_status.py 100 "In progress" --if Todo   # claim (work-issue §1 step 4)
    python3 scripts/issue_status.py 101 Todo --if Backlog         # unblock (work-issue §7 step 3)
    python3 scripts/issue_status.py list Todo --label work-unit    # ready work-unit issues

Status names are matched case-insensitively against the repository's live list
(`GET repos/<repo>/planning-statuses`) and resolved to ids at run time: issue statuses are a GitHub
public preview and the docs say names can change, so no id is hard-coded here. `--if` takes status
names and `none` (an issue with no status); when the current status is not one of them the issue
is left alone. The helper reads the issue first and never moves a closed issue. A change is one
`PATCH repos/<repo>/issues/<n>` with `status=<name>`, checked against the id GitHub reports back.
No `DELETE` is ever sent.

`migrate` is the one-time move from the retired progress labels to statuses (#557, KP-257): it
maps each open `work-unit` issue's labels to a status, then removes those labels from every issue
with the read-then-`PUT` approach of `scripts/issue_labels.py`. It is a dry run unless `--apply`
is given, and prints a Markdown before-and-after table either way.

Exit status: 0 success, skip or unchanged; 1 GitHub error; 2 bad arguments; 3 closed issue
refused.
"""

from __future__ import annotations

import importlib.util
import json
import re
import subprocess
import sys
from pathlib import Path
from typing import Callable

DEFAULT_REPO = "donfuldauer/kilohertz-pinball"
PAGE_SIZE = 100

EXIT_OK = 0
EXIT_GITHUB = 1
EXIT_ARGS = 2
EXIT_CLOSED = 3

# The retired progress labels, in precedence order (highest progress first), with the status
# each one maps to. Only the migration names them; nothing else reads or writes them.
OLD_LABELS = ("in-progress", "ready", "blocked")
LABEL_TO_STATUS = {"in-progress": "In progress", "ready": "Todo", "blocked": "Backlog"}
IN_REVIEW = "In review"
HOLD_LABEL = "status:blocked-failure"

# GitHub's closing keywords followed by a whole issue number (`#12` never matches `#123`).
CLOSING_RE = re.compile(
    r"\b(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?)\s*:?\s+#(\d+)(?!\w)", re.IGNORECASE
)


class GitHubError(Exception):
    """A `gh api` call failed; the message is GitHub's error text."""


class UsageError(Exception):
    """The command line is invalid; the message says why (exit 2)."""


def gh_api(args: list[str], stdin: str | None = None) -> object:
    """Run `gh api <args>` and return its decoded JSON; raise GitHubError on failure.

    This is the only function that talks to GitHub; tests replace it with a fake.
    """
    proc = subprocess.run(
        ["gh", "api", *args],
        input=stdin,
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        raise GitHubError((proc.stderr or proc.stdout).strip())
    return json.loads(proc.stdout) if proc.stdout.strip() else None


def call(args: list[str], stdin: str | None = None) -> object:
    """Call the module's current `gh_api` (looked up at call time so a test fake takes effect)."""
    return gh_api(args, stdin)


def _issue_labels_module():
    """Load `scripts/issue_labels.py` by path (works under `python3 -I`, which drops sys.path[0])."""
    path = Path(__file__).resolve().with_name("issue_labels.py")
    spec = importlib.util.spec_from_file_location("kp_issue_labels", path)
    module = importlib.util.module_from_spec(spec)  # type: ignore[arg-type]
    spec.loader.exec_module(module)  # type: ignore[union-attr]
    return module


# --- statuses ---------------------------------------------------------------------------------


def load_statuses(repo: str) -> list[dict]:
    """Return the repository's live status list (`id`, `name`, `category` per entry)."""
    data = call([f"repos/{repo}/planning-statuses"])
    if isinstance(data, dict):
        for key in ("planning_statuses", "statuses", "items"):
            if isinstance(data.get(key), list):
                data = data[key]
                break
    if not isinstance(data, list):
        raise GitHubError(f"unexpected planning-statuses response: {data!r}")
    return [s for s in data if isinstance(s, dict) and "id" in s and "name" in s]


def resolve(name: str, statuses: list[dict]) -> dict:
    """Return the live status whose name equals `name` case-insensitively; UsageError if none."""
    wanted = name.strip().casefold()
    for status in statuses:
        if str(status["name"]).casefold() == wanted:
            return status
    valid = ", ".join(str(s["name"]) for s in statuses)
    raise UsageError(f"unknown status {name!r}; valid statuses: {valid}")


def resolve_by_id(status_id: object, statuses: list[dict]) -> dict | None:
    """Return the live status with id `status_id`, or None."""
    for status in statuses:
        if status["id"] == status_id:
            return status
    return None


def status_name(status: object) -> str:
    """Display name of an issue's `status` field (`none` when the issue has no status)."""
    if isinstance(status, dict) and status.get("name") is not None:
        return str(status["name"])
    return "none"


def status_id(status: object) -> object:
    """Id of an issue's `status` field, or None when it has no status."""
    return status.get("id") if isinstance(status, dict) else None


def get_issue(repo: str, number: int) -> dict:
    """Read one issue (state, labels, status)."""
    data = call([f"repos/{repo}/issues/{number}"])
    if not isinstance(data, dict):
        raise GitHubError(f"#{number}: unexpected issue response")
    return data


def patch_status(repo: str, number: int, target: dict) -> None:
    """PATCH the issue's status to `target` and check GitHub reports the same id back."""
    result = call(["-X", "PATCH", f"repos/{repo}/issues/{number}", "-f", f"status={target['name']}"])
    got = result.get("status") if isinstance(result, dict) else None
    if status_id(got) != target["id"]:
        raise GitHubError(
            f"#{number}: wrote status {target['name']!r} (id {target['id']}) "
            f"but GitHub reports {status_name(got)!r} (id {status_id(got)})"
        )


def search(query: str) -> list[dict]:
    """Run a `search/issues` query with explicit paging (never `--paginate`)."""
    items: list[dict] = []
    page = 1
    while True:
        data = call(
            ["-X", "GET", "search/issues", "-f", f"q={query}",
             "-F", f"per_page={PAGE_SIZE}", "-F", f"page={page}"]
        )
        batch = data.get("items", []) if isinstance(data, dict) else []
        items.extend(batch)
        if len(batch) < PAGE_SIZE:
            return items
        page += 1


def open_pulls(repo: str) -> list[dict]:
    """List the repository's open pull requests with explicit paging."""
    pulls: list[dict] = []
    page = 1
    while True:
        batch = call(["-X", "GET", f"repos/{repo}/pulls?state=open&per_page={PAGE_SIZE}&page={page}"])
        batch = batch if isinstance(batch, list) else []
        pulls.extend(batch)
        if len(batch) < PAGE_SIZE:
            return pulls
        page += 1


def closing_refs(body: str | None) -> set[int]:
    """Issue numbers a PR body closes with a GitHub closing keyword (`Closes #N`, `fixes #N`, ...)."""
    return {int(n) for n in CLOSING_RE.findall(body or "")}


# --- commands ---------------------------------------------------------------------------------


def cmd_set(repo: str, number: int, target_name: str, if_names: list[str]) -> int:
    """Move issue `number` to `target_name`, optionally only from the `--if` statuses."""
    statuses = load_statuses(repo)
    target = resolve(target_name, statuses)
    allowed: list[object] = []
    allowed_names: list[str] = []
    for name in if_names:
        if name.strip().casefold() == "none":
            allowed.append(None)
            allowed_names.append("none")
        else:
            status = resolve(name, statuses)
            allowed.append(status["id"])
            allowed_names.append(str(status["name"]))
    issue = get_issue(repo, number)
    if issue.get("state") != "open":
        print(f"#{number}: closed, status not changed")
        return EXIT_CLOSED
    current = issue.get("status")
    if if_names and status_id(current) not in allowed:
        print(f"#{number}: skipped (status is {status_name(current)}, wanted {' or '.join(allowed_names)})")
        return EXIT_OK
    if status_id(current) == target["id"]:
        print(f"#{number}: unchanged ({target['name']})")
        return EXIT_OK
    patch_status(repo, number, target)
    print(f"#{number}: {status_name(current)} -> {target['name']}")
    return EXIT_OK


def cmd_get(repo: str, number: int) -> int:
    """Print the issue's current status name (`none` when it has none)."""
    print(status_name(get_issue(repo, number).get("status")))
    return EXIT_OK


def cmd_list(repo: str, name: str, state: str, labels: list[str]) -> int:
    """Print the numbers of issues with status `name`, one per line, in ascending order."""
    target = resolve(name, load_statuses(repo))
    parts = [f"repo:{repo}", "is:issue"]
    if state in ("open", "closed"):
        parts.append(f"is:{state}")
    parts += [f"label:{label}" for label in labels]
    parts.append(f'status:"{target["name"]}"')
    for number in sorted(int(item["number"]) for item in search(" ".join(parts))):
        print(number)
    return EXIT_OK


# --- migration --------------------------------------------------------------------------------


def label_names(issue: dict) -> list[str]:
    """Label names of an issue object, in GitHub's order."""
    return [label["name"] if isinstance(label, dict) else str(label) for label in issue.get("labels", [])]


def plan_status(labels: list[str], in_review: bool) -> tuple[str | None, str]:
    """Map the retired progress labels to a target status name and a note.

    Precedence is progress order (in-progress, then ready, then blocked). `in_review` is whether a
    non-draft open PR closes the issue; it only turns an in-progress issue into In review. Returns
    `(None, "kept")` when the issue carries none of the three labels.
    """
    present = [label for label in OLD_LABELS if label in labels]
    if not present:
        return None, "kept"
    top = present[0]
    target = IN_REVIEW if top == "in-progress" and in_review else LABEL_TO_STATUS[top]
    notes = []
    if len(present) > 1:
        notes.append(f"conflict: {' + '.join(present)}, took {top}")
    if HOLD_LABEL in labels:
        notes.append(f"{HOLD_LABEL} kept")
    return target, "; ".join(notes)


def strip_old(labels: list[str]) -> list[str]:
    """The label list without the retired progress labels."""
    return [label for label in labels if label not in OLD_LABELS]


def remove_old_labels(repo: str, number: int, apply: bool) -> tuple[list[str], list[str]]:
    """Re-read the issue's labels and, when `apply`, PUT the list without the retired labels.

    Returns (labels before, labels after). Uses `issue_labels.put_labels` (whole-list `PUT`,
    never `DELETE`).
    """
    current = call([f"repos/{repo}/issues/{number}/labels?per_page={PAGE_SIZE}"])
    before = [label["name"] for label in current] if isinstance(current, list) else []
    after = strip_old(before)
    if apply and after != before:
        got = _issue_labels_module().put_labels(repo, str(number), after, api=call)
        if got != sorted(after):
            raise GitHubError(f"#{number}: wrote labels {sorted(after)} but GitHub reports {got}")
    return before, after


def _cell(text: object) -> str:
    """Escape a value for a Markdown table cell."""
    return str(text).replace("|", "\\|").replace("\n", " ")


def _labels_cell(labels: list[str]) -> str:
    """Render a label list for the table."""
    return ", ".join(labels) if labels else "(none)"


def migrate(repo: str, apply: bool) -> int:
    """Move open work-unit issues from the retired labels to statuses; print the table.

    Dry run (the default) makes only GET calls and prints the planned values. `--apply` PATCHes
    each status first and removes the labels second, so an interrupted run can be re-run; an
    error on one issue is reported in its row and the run continues (exit 1 at the end).
    """
    statuses = load_statuses(repo)
    targets = {name: resolve(name, statuses) for name in (*LABEL_TO_STATUS.values(), IN_REVIEW)}
    reviewed: set[int] = set()
    for pull in open_pulls(repo):
        if not pull.get("draft"):
            reviewed |= closing_refs(pull.get("body"))
    issues = sorted(
        search(f"repo:{repo} is:issue is:open label:work-unit"), key=lambda item: int(item["number"])
    )
    main_numbers = {int(item["number"]) for item in issues}

    failures = 0
    counts = {"changed": 0, "unchanged": 0, "kept": 0, "error": 0}
    rows: list[str] = []
    for item in issues:
        number = int(item["number"])
        labels = label_names(item)
        before = item["status"] if "status" in item else get_issue(repo, number).get("status")
        name, note = plan_status(labels, number in reviewed)
        after_name = status_name(before) if name is None else targets[name]["name"]
        labels_after = strip_old(labels)
        status_written = False
        try:
            if name is None:
                counts["kept"] += 1
            elif status_id(before) == targets[name]["id"]:
                counts["unchanged"] += 1
            else:
                if apply:
                    patch_status(repo, number, targets[name])
                status_written = True
                counts["changed"] += 1
            if labels_after != labels:
                labels, labels_after = remove_old_labels(repo, number, apply)
        except GitHubError as err:
            failures += 1
            counts["error"] += 1
            note = "; ".join(filter(None, [note, f"ERROR: {err}"]))
            if not status_written and name is not None:
                after_name = f"{status_name(before)} (not changed)"
            labels_after = labels
        rows.append(
            f"| #{number} | {_cell(item.get('title', ''))} | {_cell(_labels_cell(labels))} | "
            f"{_cell(status_name(before))} | {_cell(after_name)} | "
            f"{_cell(_labels_cell(labels_after))} | {_cell(note)} |"
        )

    extra: dict[int, dict] = {}
    for label in OLD_LABELS:
        for item in search(f"repo:{repo} is:issue label:{label}"):
            number = int(item["number"])
            if number not in main_numbers:
                extra[number] = item
    label_rows: list[str] = []
    for number in sorted(extra):
        item = extra[number]
        labels = label_names(item)
        labels_after = strip_old(labels)
        note = ""
        try:
            labels, labels_after = remove_old_labels(repo, number, apply)
        except GitHubError as err:
            failures += 1
            counts["error"] += 1
            note = f"ERROR: {err}"
            labels_after = labels
        label_rows.append(
            f"| #{number} | {_cell(item.get('state', ''))} | {_cell(item.get('title', ''))} | "
            f"{_cell(_labels_cell(labels))} | {_cell(_labels_cell(labels_after))} | {_cell(note)} |"
        )

    mode = "apply" if apply else "dry-run (planned values; nothing written)"
    print(f"Status migration for {repo}: {mode}")
    print()
    print("Open work-unit issues:")
    print()
    print("| # | title | labels before | status before | status after | labels after | note |")
    print("|---|---|---|---|---|---|---|")
    for row in rows:
        print(row)
    print()
    print("Other issues carrying a retired progress label (label removal only, status unchanged):")
    print()
    print("| # | state | title | labels before | labels after | note |")
    print("|---|---|---|---|---|---|")
    for row in label_rows:
        print(row)
    print()
    print(
        f"Counts: {len(rows)} open work-unit issues; {counts['changed']} status changes; "
        f"{counts['unchanged']} already at target; {counts['kept']} kept (no retired label); "
        f"{len(label_rows)} label-only issues; {counts['error']} errors."
    )
    return EXIT_GITHUB if failures else EXIT_OK


# --- command line -----------------------------------------------------------------------------


def _number(text: str) -> int:
    """Parse an issue number; UsageError when it is not a positive integer."""
    if not text.isdigit() or int(text) <= 0:
        raise UsageError(f"not an issue number: {text!r}")
    return int(text)


def run(argv: list[str]) -> int:
    """Parse `argv` and run the command; raises UsageError or GitHubError."""
    repo = DEFAULT_REPO
    positional: list[str] = []
    if_names: list[str] = []
    labels: list[str] = []
    state = "open"
    has_if = False
    mode: str | None = None
    it = iter(argv)
    current: list[str] = positional
    for arg in it:
        if arg == "--repo":
            repo = next(it, "")
            if not repo:
                raise UsageError("--repo needs owner/name")
            current = positional
        elif arg == "--if":
            has_if = True
            current = if_names
        elif arg == "--label":
            labels.append(next(it, ""))
            current = positional
        elif arg == "--state":
            state = next(it, "")
            if state not in ("open", "closed", "all"):
                raise UsageError("--state must be open, closed or all")
            current = positional
        elif arg in ("--dry-run", "--apply"):
            if mode and mode != arg:
                raise UsageError("give only one of --dry-run and --apply")
            mode = arg
            current = positional
        elif arg.startswith("--"):
            raise UsageError(f"unknown option {arg!r}")
        else:
            current.append(arg)
    if has_if and not if_names:
        raise UsageError("--if needs at least one status name (or none)")
    if not positional:
        raise UsageError("missing command")
    command = positional[0]
    if command == "migrate":
        if len(positional) != 1 or if_names or labels:
            raise UsageError("migrate takes only --dry-run, --apply and --repo")
        return migrate(repo, apply=mode == "--apply")
    if mode:
        raise UsageError(f"{mode} only applies to migrate")
    if command == "get":
        if len(positional) != 2 or if_names or labels:
            raise UsageError("usage: get <n>")
        return cmd_get(repo, _number(positional[1]))
    if command == "list":
        if len(positional) != 2 or if_names:
            raise UsageError("usage: list <status> [--state open|closed|all] [--label <label> ...]")
        return cmd_list(repo, positional[1], state, labels)
    if len(positional) != 2 or labels:
        raise UsageError("usage: <n> <status> [--if <status> ...]")
    return cmd_set(repo, _number(command), positional[1], if_names)


def main(argv: list[str], api: Callable[..., object] | None = None) -> int:
    """Entry point: run the command and map errors to exit codes (1 GitHub, 2 arguments)."""
    global gh_api
    saved = gh_api
    if api is not None:
        gh_api = api  # type: ignore[assignment]
    try:
        return run(argv)
    except UsageError as err:
        sys.stderr.write(f"{err}\n{__doc__}")
        return EXIT_ARGS
    except GitHubError as err:
        sys.stderr.write(f"GitHub error: {err}\n")
        return EXIT_GITHUB
    finally:
        gh_api = saved


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
