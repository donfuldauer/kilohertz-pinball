"""No process file uses the retired progress labels (#557 KP-257, acceptance criterion 1).

Work-unit progress is GitHub's issue status (docs/PROCESS.md P1 "Statuses"). This test fails if
the process files, skills, agents, templates, scripts or workflows name the three retired
progress labels as labels: a backticked or double-quoted label token, a `label:` search
qualifier, a `+label` / `-label` edit argument, or "labelled <label>"-style prose. Ordinary
English ("a PR that is ready to merge", "the unit is blocked") does not match.

Allowed on purpose (excluded from the patterns, not from the scan):
- `status:blocked-failure`, the P7 hold label a person clears;
- `cancel-in-progress`, the GitHub Actions concurrency key.
Excluded files: scripts/issue_status.py, whose one-time migration must name the old labels.

Run: python3 -I -m unittest discover -s scripts/tests -p '*_test.py'
"""

from __future__ import annotations

import fnmatch
import os
import re
import subprocess
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]

WORDS = r"(?:blocked|ready|in-progress)"
# A label word must end there: `blocked` must not be the start of `blocked-failure`.
END = r"(?![\w-])"

PATTERNS = [
    # `ready`, "ready" (a label token in backticks or double quotes)
    re.compile(r"[`\"]" + WORDS + r"[`\"]"),
    # label:ready (a search qualifier). `status:blocked-failure` has no `label:` prefix.
    re.compile(r"\blabel:" + WORDS + END),
    # +ready / -blocked (an issue_labels.py edit argument). The look-behind keeps word-internal
    # hyphens out, which is what lets the Actions key `cancel-in-progress` through.
    re.compile(r"(?<![\w:/.-])[+-]" + WORDS + END),
    # "labelled ready", "label it `blocked`", "labeled as in-progress" (prose about the labels)
    re.compile(r"\blabel(?:led|ed|s)?\s+(?:it\s+|them\s+|as\s+)?`?" + WORDS + END, re.IGNORECASE),
]

PROCESS_GLOBS = [
    "docs/PROCESS.md",
    "docs/DEVELOPMENT.md",
    "docs/BRIEF_TEMPLATE.md",
    "AGENTS.md",
    "CLAUDE.md",
    "GEMINI.md",
    ".claude/skills/*",
    ".agents/skills/*",
    ".claude/agents/*",
    ".agents/agents/*",
    ".github/ISSUE_TEMPLATE/*",
    ".github/pull_request_template.md",
    "scripts/*.py",
    ".github/workflows/*.yml",
]

# The migration in this script maps the retired labels to statuses, so it must name them.
EXCLUDED = {"scripts/issue_status.py"}

# Phrases that name one of the words as something other than an issue label; removed from a line
# before matching. `get_session` reports a session state of `blocked` (work-issue §1 step 4).
ALLOWED_PHRASES = ["`get_session` reports `working` or `blocked`"]


def find_hits(text: str) -> list[str]:
    """Every retired-label use in `text` (the matched substrings, in order)."""
    for phrase in ALLOWED_PHRASES:
        text = text.replace(phrase, "")
    hits = []
    for pattern in PATTERNS:
        hits.extend(m.group(0) for m in pattern.finditer(text))
    return hits


def _matches(path: str) -> bool:
    """Whether a repository-relative path is one of the scanned process files."""
    if path in EXCLUDED:
        return False
    for glob in PROCESS_GLOBS:
        if glob.endswith("/*"):
            if path.startswith(glob[:-1]):  # whole subtree (skills and agents nest)
                return True
        elif "*" in glob:
            if fnmatch.fnmatch(path, glob) and "/" not in path[len(glob.split("*")[0]):]:
                return True
        elif path == glob:
            return True
    return False


def process_files() -> list[str]:
    """Repository-relative paths of the scanned files (`git ls-files`, or a directory walk)."""
    try:
        out = subprocess.run(
            ["git", "ls-files", "-z"], cwd=ROOT, capture_output=True, check=True
        ).stdout.decode()
        paths = [p for p in out.split("\0") if p]
    except (OSError, subprocess.CalledProcessError):
        paths = []
        for dirpath, dirnames, filenames in os.walk(ROOT):
            dirnames[:] = [d for d in dirnames if d not in (".git", "target", "node_modules")]
            for name in filenames:
                paths.append(os.path.relpath(os.path.join(dirpath, name), ROOT).replace(os.sep, "/"))
    return sorted(p for p in paths if _matches(p) and (ROOT / p).is_file())


class MatcherTest(unittest.TestCase):
    """The matcher is not vacuous: it finds each label form and passes ordinary English."""

    def test_positive_strings(self):
        """Each retired-label form is found."""
        for text in (
            "labelled `ready`",
            "carries the `blocked` label",
            "remove `in-progress`",
            'labels: ["work-unit", "blocked"]',
            "q='is:issue label:ready'",
            "label:in-progress",
            "label:blocked ",
            "issue_labels.py 100 +in-progress -ready",
            "issue_labels.py 101 +ready -blocked",
            "(-in-progress)",
            "is labelled blocked",
            "label it ready",
            "Labeled as in-progress",
        ):
            self.assertTrue(find_hits(text), text)

    def test_negative_strings(self):
        """Ordinary English, the P7 hold label and the Actions key are not hits."""
        for text in (
            "a PR that is ready to merge",
            "the unit is blocked under P7",
            "work is in progress",
            "label `status:blocked-failure`",
            "+status:blocked-failure",
            "label:status:blocked-failure",
            "cancel-in-progress: false",
            "concurrency: { cancel-in-progress: true }",
            "non-blocked issue",
            "already-ready state",
            "status Todo",
            "`ready-for-review`",
            "labelled `status:blocked-failure`",
            "live if `get_session` reports `working` or `blocked` (and ended otherwise)",
        ):
            self.assertEqual(find_hits(text), [], text)

    def test_scope(self):
        """The scanned set covers the listed process files and leaves out the migration."""
        self.assertTrue(_matches("docs/PROCESS.md"))
        self.assertTrue(_matches(".claude/skills/work-issue/SKILL.md"))
        self.assertTrue(_matches(".agents/agents/task-executor.md"))
        self.assertTrue(_matches(".github/ISSUE_TEMPLATE/work-unit.md"))
        self.assertTrue(_matches(".github/workflows/ci.yml"))
        self.assertTrue(_matches("scripts/issue_labels.py"))
        self.assertFalse(_matches("scripts/issue_status.py"))
        self.assertFalse(_matches("scripts/tests/status_wording_test.py"))
        self.assertFalse(_matches("scripts/gate_a3/run.py"))
        self.assertFalse(_matches("docs/briefs/wave6/x.md"))
        files = process_files()
        self.assertIn("docs/PROCESS.md", files)
        self.assertIn(".claude/skills/work-issue/SKILL.md", files)
        self.assertGreater(len(files), 20)


class ProcessFilesTest(unittest.TestCase):
    """Acceptance criterion 1: no process file uses the retired progress labels."""

    def test_no_retired_progress_label(self):
        """Statuses, not labels: every hit is reported with its file and line."""
        found = []
        for path in process_files():
            text = (ROOT / path).read_text(encoding="utf-8", errors="replace")
            for number, line in enumerate(text.splitlines(), 1):
                for hit in find_hits(line):
                    found.append(f"{path}:{number}: {hit!r} in {line.strip()[:120]}")
        self.assertEqual(found, [], "\n" + "\n".join(found))


if __name__ == "__main__":
    unittest.main()
