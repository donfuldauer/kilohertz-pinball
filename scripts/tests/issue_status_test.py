"""Tests for scripts/issue_status.py (#557 KP-257): the status helper and the label migration.

Every test runs against `FakeGitHub`, an in-memory stand-in for `gh api` whose status ids are
deliberately not GitHub's live ids, so a hard-coded id in the helper fails these tests. The fake
fails any `DELETE` request and any `--paginate` flag (requirements 1 and 2 of the brief).

Run: python3 -I -m unittest discover -s scripts/tests -p '*_test.py'
"""

from __future__ import annotations

import contextlib
import importlib.util
import io
import json
import re
import unittest
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

SCRIPT = Path(__file__).resolve().parents[1] / "issue_status.py"
REPO = "o/r"


def load_module():
    """Import scripts/issue_status.py by path (the tests run under `python3 -I`)."""
    spec = importlib.util.spec_from_file_location("issue_status_under_test", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


MOD = load_module()

# Arbitrary ids and an extra entry: the helper must read these at run time.
STATUSES = [
    {"id": 41, "name": "Backlog", "category": "backlog"},
    {"id": 17, "name": "Todo", "category": "planned"},
    {"id": 93, "name": "In progress", "category": "started"},
    {"id": 58, "name": "In review", "category": "started"},
    {"id": 12, "name": "Done", "category": "completed"},
    {"id": 77, "name": "Not planned", "category": "not_planned"},
]


def status(name: str, statuses=STATUSES) -> dict:
    """The status object GitHub puts on an issue for `name`."""
    for entry in statuses:
        if entry["name"] == name:
            return dict(entry)
    raise KeyError(name)


class FakeGitHub:
    """In-memory `gh api` double: issues, labels, pulls, search and planning statuses."""

    def __init__(self, statuses=None):
        self.statuses = [dict(s) for s in (statuses or STATUSES)]
        self.issues: dict[int, dict] = {}
        self.pulls: list[dict] = []
        self.calls: list[tuple[str, list[str], str | None]] = []
        self.fail_patch: set[int] = set()
        self.patch_reports: dict[int, dict | None] = {}

    # --- set-up -------------------------------------------------------------------------------
    def add_issue(self, number, labels=(), state="open", status_name=None, title=None):
        """Create an issue."""
        self.issues[number] = {
            "number": number,
            "title": title or f"KP-{number}: unit {number}",
            "state": state,
            "labels": [{"name": label} for label in labels],
            "status": status(status_name, self.statuses) if status_name else None,
        }

    def add_pull(self, number, body, draft=False):
        """Create an open pull request."""
        self.pulls.append({"number": number, "body": body, "draft": draft})

    def labels_of(self, number) -> list[str]:
        """Current label names of an issue."""
        return [label["name"] for label in self.issues[number]["labels"]]

    # --- views --------------------------------------------------------------------------------
    def methods(self) -> list[str]:
        """HTTP methods of every call made, in order."""
        return [method for method, _, _ in self.calls]

    def writes(self) -> list[tuple[str, list[str], str | None]]:
        """Every non-GET call."""
        return [call for call in self.calls if call[0] != "GET"]

    # --- the fake `gh api` --------------------------------------------------------------------
    def __call__(self, args, stdin=None):
        args = list(args)
        assert "--paginate" not in args, f"--paginate used: {args}"
        method = "GET"
        if "-X" in args:
            method = args[args.index("-X") + 1]
        elif "--method" in args:
            method = args[args.index("--method") + 1]
        assert method != "DELETE", f"DELETE sent: {args}"
        self.calls.append((method, args, stdin))
        endpoint = next(a for a in args if a.startswith("repos/") or a.startswith("search/"))
        fields = {}
        for flag in ("-f", "-F"):
            for i, a in enumerate(args):
                if a == flag:
                    key, _, value = args[i + 1].partition("=")
                    fields[key] = value
        url = urlsplit(endpoint)
        query = {k: v[0] for k, v in parse_qs(url.query).items()}
        path = url.path
        if path == f"repos/{REPO}/planning-statuses":
            return [dict(s) for s in self.statuses]
        if path == "search/issues":
            return self._search(fields["q"], int(fields["per_page"]), int(fields["page"]))
        if path == f"repos/{REPO}/pulls":
            per, page = int(query["per_page"]), int(query["page"])
            return self.pulls[(page - 1) * per: page * per]
        m = re.fullmatch(rf"repos/{re.escape(REPO)}/issues/(\d+)(/labels)?", path)
        if m:
            number = int(m.group(1))
            if number not in self.issues:
                raise MOD.GitHubError("Not Found (HTTP 404)")
            issue = self.issues[number]
            if m.group(2):
                if method == "PUT":
                    names = json.loads(stdin)["labels"]
                    issue["labels"] = [{"name": n} for n in names]
                return [dict(label) for label in issue["labels"]]
            if method == "PATCH":
                if number in self.fail_patch:
                    raise MOD.GitHubError("Validation Failed (HTTP 422)")
                target = fields["status"]
                found = next(s for s in self.statuses if s["name"] == target)
                issue["status"] = dict(found)
                reply = json.loads(json.dumps(issue))
                if number in self.patch_reports:
                    reply["status"] = self.patch_reports[number]
                return reply
            return json.loads(json.dumps(issue))
        raise AssertionError(f"unexpected call {args}")

    def _search(self, q, per_page, page):
        terms = re.findall(r'(\w+):("[^"]*"|\S+)', q)
        hits = []
        for number in sorted(self.issues):
            issue = self.issues[number]
            ok = True
            for key, value in terms:
                value = value.strip('"')
                if key == "is" and value in ("open", "closed"):
                    ok &= issue["state"] == value
                elif key == "label":
                    ok &= value in self.labels_of(number)
                elif key == "status":
                    ok &= MOD.status_name(issue["status"]).lower() == value.lower()
            if ok:
                hits.append(json.loads(json.dumps(issue)))
        return {"total_count": len(hits), "items": hits[(page - 1) * per_page: page * per_page]}


def run(fake, *argv):
    """Run the helper's `main` against `fake`; return (exit code, stdout, stderr)."""
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        code = MOD.main([*argv, "--repo", REPO], api=fake)
    return code, out.getvalue(), err.getvalue()


class SetStatusTest(unittest.TestCase):
    """Requirement 1: `<n> <status> [--if ...]`."""

    def test_set_success_patches_once_with_the_live_name(self):
        """R-b / req 1: a status change is one PATCH with status=<name>, checked by id."""
        fake = FakeGitHub()
        fake.add_issue(5, status_name="Todo")
        code, out, _ = run(fake, "5", "in progress")
        self.assertEqual(code, 0)
        self.assertEqual(out.strip(), "#5: Todo -> In progress")
        writes = fake.writes()
        self.assertEqual(len(writes), 1)
        self.assertEqual(writes[0][0], "PATCH")
        self.assertIn("status=In progress", writes[0][1])
        self.assertEqual(fake.issues[5]["status"]["id"], 93)

    def test_ids_resolved_at_run_time_after_rename_and_renumber(self):
        """R-b: statuses are matched by the live list, so renamed or renumbered lists still work."""
        renamed = [dict(s) for s in STATUSES]
        for entry in renamed:
            entry["id"] += 1000
        renamed[1]["name"] = "To do"
        fake = FakeGitHub(renamed)
        fake.add_issue(6, status_name="Backlog")
        code, out, _ = run(fake, "6", "TO DO", "--if", "backlog")
        self.assertEqual(code, 0, out)
        self.assertEqual(fake.issues[6]["status"]["id"], 1017)
        self.assertEqual(out.strip(), "#6: Backlog -> To do")
        # The old name is now unknown.
        code, _, err = run(fake, "6", "Todo")
        self.assertEqual(code, 2)
        self.assertIn("To do", err)

    def test_if_match_writes(self):
        """Req 1: the claim `--if Todo` moves a Todo issue."""
        fake = FakeGitHub()
        fake.add_issue(7, status_name="Todo")
        code, out, _ = run(fake, "7", "In progress", "--if", "Todo")
        self.assertEqual(code, 0)
        self.assertIn("Todo -> In progress", out)

    def test_if_non_match_skips_without_writing(self):
        """Req 1: a claim on an issue another session already moved is skipped, exit 0."""
        fake = FakeGitHub()
        fake.add_issue(8, status_name="In progress")
        code, out, _ = run(fake, "8", "In progress", "--if", "Todo")
        self.assertEqual(code, 0)
        self.assertEqual(out.strip(), "#8: skipped (status is In progress, wanted Todo)")
        self.assertEqual(fake.writes(), [])

    def test_if_several_names(self):
        """Req 1: `--if` takes several statuses."""
        fake = FakeGitHub()
        fake.add_issue(9, status_name="In review")
        code, out, _ = run(fake, "9", "Todo", "--if", "Backlog", "In progress")
        self.assertEqual(code, 0)
        self.assertIn("wanted Backlog or In progress", out)
        self.assertEqual(fake.writes(), [])

    def test_if_none_matches_null_status(self):
        """Req 1: `--if none` matches an issue that has no status (predates statuses)."""
        fake = FakeGitHub()
        fake.add_issue(10)
        code, out, _ = run(fake, "10", "Backlog", "--if", "none")
        self.assertEqual(code, 0)
        self.assertIn("#10: none -> Backlog", out)
        fake.add_issue(11, status_name="Todo")
        code, out, _ = run(fake, "11", "Backlog", "--if", "none")
        self.assertEqual(code, 0)
        self.assertIn("skipped (status is Todo, wanted none)", out)
        self.assertEqual(len(fake.writes()), 1)

    def test_null_status_issue_can_be_set(self):
        """Req 1: an issue with a null status is moved like any other."""
        fake = FakeGitHub()
        fake.add_issue(12)
        code, out, _ = run(fake, "12", "Todo")
        self.assertEqual(code, 0)
        self.assertEqual(fake.issues[12]["status"]["id"], 17)

    def test_closed_issue_refused_exit_3_no_patch(self):
        """Req 1 / R-d: a closed issue is never moved, even when `--if` matches."""
        fake = FakeGitHub()
        fake.add_issue(13, state="closed", status_name="In progress")
        for argv in (("13", "Todo"), ("13", "Todo", "--if", "In progress"), ("13", "In progress")):
            code, out, _ = run(fake, *argv)
            self.assertEqual(code, 3, argv)
            self.assertEqual(out.strip(), "#13: closed, status not changed")
        self.assertNotIn("PATCH", fake.methods())

    def test_unchanged_makes_no_patch(self):
        """Req 1: setting the current status prints unchanged and writes nothing."""
        fake = FakeGitHub()
        fake.add_issue(14, status_name="Backlog")
        code, out, _ = run(fake, "14", "Backlog")
        self.assertEqual(code, 0)
        self.assertIn("unchanged", out)
        self.assertEqual(fake.writes(), [])

    def test_unknown_name_exits_2_listing_valid_names(self):
        """Req 1: an unknown target or `--if` name exits 2 and lists the valid names."""
        fake = FakeGitHub()
        fake.add_issue(15, status_name="Todo")
        for argv in (("15", "Ready"), ("15", "Todo", "--if", "Blocked")):
            code, _, err = run(fake, *argv)
            self.assertEqual(code, 2, argv)
            for entry in STATUSES:
                self.assertIn(entry["name"], err)
        self.assertEqual(fake.writes(), [])

    def test_patch_response_mismatch_exits_1(self):
        """Req 1: when GitHub reports a different status id after PATCH, exit 1."""
        fake = FakeGitHub()
        fake.add_issue(16, status_name="Todo")
        fake.patch_reports[16] = status("Todo")
        code, _, err = run(fake, "16", "In progress")
        self.assertEqual(code, 1)
        self.assertIn("GitHub reports", err)
        fake.patch_reports[16] = None
        fake.issues[16]["status"] = status("Todo")
        code, _, _ = run(fake, "16", "In progress")
        self.assertEqual(code, 1)

    def test_github_error_exits_1(self):
        """Req 1: a GitHub error (missing issue) exits 1."""
        code, _, err = run(FakeGitHub(), "99", "Todo")
        self.assertEqual(code, 1)
        self.assertIn("404", err)

    def test_bad_arguments_exit_2(self):
        """Req 1: malformed command lines exit 2 without any call."""
        for argv in ((), ("abc", "Todo"), ("5",), ("5", "Todo", "--if"), ("get",),
                     ("list",), ("5", "Todo", "--bogus"), ("migrate", "--dry-run", "--apply"),
                     ("5", "Todo", "--apply"), ("list", "Todo", "--state", "merged")):
            fake = FakeGitHub()
            code, _, _ = run(fake, *argv)
            self.assertEqual(code, 2, argv)
            self.assertEqual(fake.calls, [], argv)


class GetListTest(unittest.TestCase):
    """Requirement 1: `get` and `list`; R-c: search by status with explicit paging."""

    def test_get_prints_status_or_none(self):
        """Req 1: `get` prints the status name, `none` for a null status."""
        fake = FakeGitHub()
        fake.add_issue(1, status_name="In review")
        fake.add_issue(2)
        self.assertEqual(run(fake, "get", "1")[1].strip(), "In review")
        self.assertEqual(run(fake, "get", "2")[1].strip(), "none")
        self.assertEqual(fake.writes(), [])

    def test_list_pages_explicitly_over_a_full_and_a_short_page(self):
        """R-c / req 2: 100 + 3 matches are read as page 1 and page 2, never with --paginate."""
        fake = FakeGitHub()
        for n in range(1, 104):
            fake.add_issue(n, labels=["work-unit"], status_name="Todo")
        fake.add_issue(200, labels=["work-unit"], status_name="Backlog")
        fake.add_issue(201, labels=["work-unit"], state="closed", status_name="Todo")
        code, out, _ = run(fake, "list", "todo", "--label", "work-unit")
        self.assertEqual(code, 0)
        self.assertEqual(out.split(), [str(n) for n in range(1, 104)])
        searches = [args for method, args, _ in fake.calls if "search/issues" in args]
        self.assertEqual(len(searches), 2)
        self.assertEqual([a for a in searches[0] if a.startswith("page=")], ["page=1"])
        self.assertEqual([a for a in searches[1] if a.startswith("page=")], ["page=2"])
        for args in searches:
            self.assertIn("per_page=100", args)
            self.assertNotIn("--paginate", args)
            q = next(a for a in args if a.startswith("q="))
            self.assertIn('status:"Todo"', q)
            self.assertIn("is:open", q)
            self.assertIn("label:work-unit", q)

    def test_list_state_all_includes_closed(self):
        """Req 1: `--state all` drops the is:open qualifier."""
        fake = FakeGitHub()
        fake.add_issue(1, status_name="In progress")
        fake.add_issue(2, state="closed", status_name="In progress")
        code, out, _ = run(fake, "list", "In progress", "--state", "all")
        self.assertEqual(code, 0)
        self.assertEqual(out.split(), ["1", "2"])


class ClosingRefsTest(unittest.TestCase):
    """Migration step 1: closing keywords in PR bodies."""

    def test_keywords_and_whole_numbers(self):
        """`Closes`, lowercase `fixes`, `Resolves` count; `#12` is not `#123`; plain refs do not."""
        body = "Closes #12\nfixes #34 and resolved: #56\nSee #78. Refs #90. closes #123x"
        self.assertEqual(MOD.closing_refs(body), {12, 34, 56})
        self.assertEqual(MOD.closing_refs("Closes #123"), {123})
        self.assertEqual(MOD.closing_refs(None), set())


def migrate(fake, *flags):
    """Run `migrate` with `flags` against `fake`."""
    return run(fake, "migrate", *flags)


def rows(out: str) -> dict[int, list[str]]:
    """Parse the table rows of the migration output, keyed by issue number."""
    result = {}
    for line in out.splitlines():
        m = re.match(r"\| #(\d+) \|", line)
        if m:
            cells = [c.strip() for c in line.strip().strip("|").split(" | ")]
            result[int(m.group(1))] = cells
    return result


class MigrationTest(unittest.TestCase):
    """Requirement 3 / R-f: the one-time label-to-status migration."""

    def setUp(self):
        fake = FakeGitHub()
        fake.add_issue(1, ["work-unit", "blocked", "phase:x"], status_name="Todo")
        fake.add_issue(2, ["work-unit", "ready"], status_name="Todo")
        fake.add_issue(3, ["work-unit", "in-progress"])
        fake.add_issue(4, ["work-unit", "in-progress"], status_name="Todo")  # PR: Closes #4
        fake.add_issue(5, ["work-unit", "in-progress"], status_name="Todo")  # draft PR only
        fake.add_issue(6, ["work-unit", "in-progress"], status_name="Todo")  # fixes #6
        fake.add_issue(7, ["work-unit", "ready", "blocked"], status_name="Backlog")  # conflict
        fake.add_issue(8, ["work-unit", "blocked", "status:blocked-failure"], status_name="Todo")
        fake.add_issue(9, ["work-unit"], status_name="In review")  # kept
        fake.add_issue(10, ["work-unit", "in-progress"], state="closed", status_name="Done")
        fake.add_issue(11, ["human", "ready"])  # not a work unit
        fake.add_issue(12, ["work-unit", "ready", "in-progress", "blocked"])  # triple conflict
        fake.add_pull(100, "Closes #4\n\nBody.")
        fake.add_pull(101, "Closes #5", draft=True)
        fake.add_pull(102, "This fixes #6 for good.")
        self.fake = fake

    def expected(self):
        return {1: "Backlog", 2: "Todo", 3: "In progress", 4: "In review", 5: "In progress",
                6: "In review", 7: "Todo", 8: "Backlog", 9: "In review", 12: "In progress"}

    def test_dry_run_plans_every_case_and_writes_nothing(self):
        """R-f steps 2 and 5: each label case maps as specified; dry-run sends only GETs."""
        code, out, _ = migrate(self.fake, "--dry-run")
        self.assertEqual(code, 0, out)
        self.assertEqual(self.fake.writes(), [])
        self.assertEqual(set(self.fake.methods()), {"GET"})
        table = rows(out)
        for number, after in self.expected().items():
            self.assertEqual(table[number][4], after, number)
        self.assertIn("conflict: ready + blocked, took ready", table[7][6])
        self.assertIn("conflict: in-progress + ready + blocked, took in-progress", table[12][6])
        self.assertIn("status:blocked-failure kept", table[8][6])
        self.assertIn("status:blocked-failure", table[8][5])
        self.assertEqual(table[9][6], "kept")
        self.assertEqual(table[1][5], "work-unit, phase:x")
        # label-only table: closed work unit and the non-work-unit issue
        self.assertEqual(table[10][1], "closed")
        self.assertEqual(table[10][4], "work-unit")
        self.assertEqual(table[11][4], "human")
        # Nothing actually changed.
        self.assertIn("blocked", self.fake.labels_of(1))
        self.assertEqual(self.fake.issues[3]["status"], None)

    def test_default_mode_is_dry_run(self):
        """R-f: `migrate` without a flag is a dry run."""
        code, out, _ = migrate(self.fake)
        self.assertEqual(code, 0)
        self.assertEqual(self.fake.writes(), [])
        self.assertIn("dry-run", out)

    def test_table_format(self):
        """R-f step 5: headers, one row per open work unit, a label-only table and counts."""
        _, out, _ = migrate(self.fake, "--dry-run")
        self.assertIn(
            "| # | title | labels before | status before | status after | labels after | note |",
            out)
        self.assertIn("| # | state | title | labels before | labels after | note |", out)
        main_rows = [line for line in out.split("Other issues")[0].splitlines()
                     if line.startswith("| #") and not line.startswith("| # |")]
        self.assertEqual(len(main_rows), 10)
        self.assertIn("Counts: 10 open work-unit issues;", out)
        self.assertIn("2 label-only issues; 0 errors.", out)
        self.assertEqual(rows(out)[3][3], "none")

    def test_apply_writes_status_then_labels_with_put_never_delete(self):
        """R-f step 4: PATCH status first, then PUT the label list; never DELETE."""
        code, out, _ = migrate(self.fake, "--apply")
        self.assertEqual(code, 0, out)
        for number, after in self.expected().items():
            self.assertEqual(self.fake.issues[number]["status"]["name"], after, number)
        for number in self.fake.issues:
            for label in ("blocked", "ready", "in-progress"):
                self.assertNotIn(label, self.fake.labels_of(number), number)
        self.assertIn("status:blocked-failure", self.fake.labels_of(8))
        self.assertEqual(self.fake.issues[10]["status"]["name"], "Done")  # closed: not moved
        self.assertIsNone(self.fake.issues[11]["status"])  # label-only: not moved
        self.assertEqual(set(self.fake.methods()), {"GET", "PATCH", "PUT"})
        # Per issue, the PATCH comes before the PUT.
        for number in (1, 3, 4, 12):
            order = [m for m, args, _ in self.fake.writes()
                     if any(a in (f"repos/{REPO}/issues/{number}",
                                  f"repos/{REPO}/issues/{number}/labels") for a in args)]
            self.assertEqual(order, ["PATCH", "PUT"], number)
        # Issue 2 was already Todo: no PATCH, labels only.
        patched = [args for m, args, _ in self.fake.writes() if m == "PATCH"]
        self.assertFalse(any(f"repos/{REPO}/issues/2" in args for args in patched))

    def test_dry_run_and_apply_tables_have_the_same_shape(self):
        """R-f step 5: the dry-run prints the same rows and values as the real run."""
        _, dry, _ = migrate(self.fake, "--dry-run")
        _, real, _ = migrate(self.fake, "--apply")
        self.assertEqual(rows(dry), rows(real))

    def test_second_apply_changes_nothing(self):
        """R-f step 6: a second `--apply` writes nothing and exits 0."""
        self.assertEqual(migrate(self.fake, "--apply")[0], 0)
        before = len(self.fake.calls)
        code, out, _ = migrate(self.fake, "--apply")
        self.assertEqual(code, 0)
        self.assertEqual([c for c in self.fake.calls[before:] if c[0] != "GET"], [])
        self.assertIn("0 status changes", out)
        self.assertIn("0 label-only issues", out)

    def test_error_on_one_issue_continues_and_exits_1(self):
        """R-f step 6: a failed PATCH is reported, keeps that issue's labels, and others proceed."""
        self.fake.fail_patch.add(3)
        code, out, _ = migrate(self.fake, "--apply")
        self.assertEqual(code, 1)
        table = rows(out)
        self.assertIn("ERROR", table[3][6])
        self.assertEqual(table[3][4], "none (not changed)")
        self.assertIn("in-progress", self.fake.labels_of(3))  # labels kept for a re-run
        self.assertEqual(self.fake.issues[4]["status"]["name"], "In review")
        self.assertNotIn("in-progress", self.fake.labels_of(4))
        self.assertIn("1 errors.", out)
        # The re-run finishes the job.
        self.fake.fail_patch.clear()
        self.assertEqual(migrate(self.fake, "--apply")[0], 0)
        self.assertEqual(self.fake.issues[3]["status"]["name"], "In progress")
        self.assertNotIn("in-progress", self.fake.labels_of(3))

    def test_closed_issue_gets_label_removal_only(self):
        """R-f step 4: closed work units and non-work-unit issues lose the labels, keep status."""
        migrate(self.fake, "--apply")
        self.assertEqual(self.fake.labels_of(10), ["work-unit"])
        self.assertEqual(self.fake.labels_of(11), ["human"])
        patched = [args for m, args, _ in self.fake.writes() if m == "PATCH"]
        for number in (10, 11):
            self.assertFalse(any(f"repos/{REPO}/issues/{number}" in args for args in patched))

    def test_plan_status_direct(self):
        """R-f step 2: the mapping function, case by case."""
        self.assertEqual(MOD.plan_status(["blocked"], False), ("Backlog", ""))
        self.assertEqual(MOD.plan_status(["ready"], True), ("Todo", ""))
        self.assertEqual(MOD.plan_status(["in-progress"], False), ("In progress", ""))
        self.assertEqual(MOD.plan_status(["in-progress"], True), ("In review", ""))
        self.assertEqual(MOD.plan_status(["work-unit"], True), (None, "kept"))
        self.assertEqual(MOD.plan_status(["blocked", "in-progress"], False)[0], "In progress")


if __name__ == "__main__":
    unittest.main()
