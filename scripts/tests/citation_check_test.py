#!/usr/bin/env python3
"""Tests for scripts/citation_check.py (citations of the deleted documents).

Run: ``python3 -I scripts/tests/citation_check_test.py`` or
``python3 -I -m unittest discover -s scripts/tests -p '*_test.py'``.

Each case builds a throwaway git repository in a temporary directory and scans it; nothing
touches the network or the real repository except the last test, which scans the real tree.
"""

import contextlib
import importlib.util
import io
import os
import subprocess
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(os.path.dirname(HERE))
SCRIPT = os.path.join(REPO, "scripts", "citation_check.py")

spec = importlib.util.spec_from_file_location("citation_check", SCRIPT)
cc = importlib.util.module_from_spec(spec)
spec.loader.exec_module(cc)


class TempRepo:
    """A temporary git repository whose tracked files are given as a path -> bytes/str map."""

    def __init__(self, files, untracked=None):
        self._dir = tempfile.TemporaryDirectory()
        self.root = self._dir.name
        subprocess.run(["git", "-C", self.root, "init", "-q"], check=True)
        for path, content in files.items():
            self._write(path, content)
        subprocess.run(["git", "-C", self.root, "add", "-A"], check=True)
        for path, content in (untracked or {}).items():
            self._write(path, content)

    def _write(self, path, content):
        full = os.path.join(self.root, path)
        os.makedirs(os.path.dirname(full), exist_ok=True)
        data = content if isinstance(content, bytes) else content.encode("utf-8")
        with open(full, "wb") as f:
            f.write(data)

    def run(self, *args):
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = cc.main(["--root", self.root, *args])
        return code, out.getvalue(), err.getvalue()

    def close(self):
        self._dir.cleanup()


class CitationCheckTest(unittest.TestCase):
    def repo(self, files, untracked=None):
        r = TempRepo(files, untracked)
        self.addCleanup(r.close)
        return r

    def test_clean_tree_exits_zero(self):
        r = self.repo({"src/a.rs": "// A plain comment.\nfn main() {}\n", "README.md": "# Title\n"})
        code, out, err = r.run()
        self.assertEqual(code, 0, out + err)
        self.assertEqual(out, "")

    def test_every_citation_shape_is_flagged(self):
        shapes = [
            "// (SPEC §3.1) cited",
            "// see SPEC Appendix A.4",
            "// PLAN §2.2 tick order",
            "// PLAN Appendix B",
            "// in docs/SPEC.md",
            "// in SPEC.md",
            "// per PLAN.md",
            "// docs/HUMAN_QUEUE.md",
            "// HUMAN_ACCEPTANCE.md",
            "// docs/DECISIONS.md \"title\"",
            "// RUN_LOG.md",
            "// REQ-CAB-005 says",
            "// REQ-WEB-1",
            "// docs/decisions/2026-01-01-x.md",
            "// docs/queue/6.1.md",
        ]
        for shape in shapes:
            with self.subTest(shape=shape):
                r = self.repo({"crates/x/src/lib.rs": shape + "\n"})
                code, out, _ = r.run()
                self.assertEqual(code, 1, out)
                self.assertIn("crates/x/src/lib.rs:1:", out)

    def test_look_alikes_are_not_flagged(self):
        text = "\n".join(
            [
                "// SPECIFIC cases, SPECIAL values, SPEC FIXTURE",
                "// PLAN ID: KP-252 and the plan of record",
                "// req-cab-005 in lower case, REQUIRED-1, REQ_CAB_005, REQ-CAB",
                "fn req_lat_004_keeps_its_name() {}",
                "fn spec_3_1_keeps_its_name() {}",
                "// § alone, section 3.1 of RFC 3986, CR-014, KP-252, R12",
                "",
            ]
        )
        r = self.repo({"crates/x/tests/t.rs": text})
        code, out, _ = r.run()
        self.assertEqual(code, 0, out)

    def test_untracked_and_binary_files_are_not_scanned(self):
        r = self.repo(
            {"data.bin": "\x00\x01\x02 REQ-CAB-005 SPEC §3.1 \x00".encode("utf-8"), "ok.txt": "fine\n"},
            untracked={"new.rs": "// REQ-CAB-005\n"},
        )
        code, out, _ = r.run()
        self.assertEqual(code, 0, out)

    def test_reports_line_numbers_and_counts(self):
        r = self.repo({"a.md": "one\ntwo (SPEC §1)\nthree\nfour REQ-VIS-001\n"})
        code, out, err = r.run()
        self.assertEqual(code, 1)
        self.assertIn("a.md:2:", out)
        self.assertIn("a.md:4:", out)
        self.assertNotIn("a.md:1:", out)
        self.assertIn("2 citation(s)", err)

    def test_transition_note_is_the_only_allowed_part_of_process_md(self):
        process = (
            "# Process\n\n"
            "**Transition note.** `docs/SPEC.md` and `docs/RUN_LOG.md` are being removed\n"
            "(tracking issue), REQ-ABC-001 included.\n\n"
            "Later text cites docs/DECISIONS.md again.\n"
        )
        r = self.repo({"docs/PROCESS.md": process})
        code, out, _ = r.run("--list")
        self.assertEqual(code, 1, out)
        self.assertIn("docs/PROCESS.md:6: Later text", out)
        allowed = [l for l in out.splitlines() if "allowed (Transition note" in l]
        self.assertEqual(len(allowed), 2, out)

    def test_allow_listed_file_line_and_pending_path(self):
        r = self.repo(
            {
                "tests/spec_ci/tests/spec_spikes_yml.rs": '"docs/DECISIONS.md",\n',
                "crates/pin_web/tests/browser/floors.test.mjs": "test('REQ-WEB-014 floors', () => {});\n",
                "third_party/lua-src/src/lib.rs": "// REQ-WEB-011\n",
                "tables/apex_circuit/table.toml": "# REQ-TBL-002\n",
                "scripts/other.py": "# REQ-WEB-011\n",
            }
        )
        code, out, _ = r.run()
        self.assertEqual(code, 1, out)
        self.assertEqual(out.strip().splitlines(), ["scripts/other.py:1: # REQ-WEB-011"])
        code, out, _ = r.run("--list")
        self.assertIn("allowed (asserts the spikes workflow filters", out)
        self.assertIn("allowed (node test title with a requirement id)", out)
        self.assertIn("allowed (pending, outside the owned paths", out)
        self.assertIn("allowed (table source copied verbatim", out)

    def test_a_node_test_title_pattern_does_not_exempt_other_lines(self):
        r = self.repo(
            {"x/loader.test.mjs": "test('REQ-WEB-013 title', () => {});\n// REQ-WEB-013 in a comment\n"}
        )
        code, out, _ = r.run()
        self.assertEqual(code, 1)
        self.assertIn("x/loader.test.mjs:2:", out)
        self.assertNotIn("x/loader.test.mjs:1:", out)

    def test_the_checker_and_its_test_spell_the_patterns(self):
        r = self.repo(
            {
                "scripts/citation_check.py": "# SPEC § REQ-AAA-001 DECISIONS.md\n",
                "scripts/tests/citation_check_test.py": "# SPEC § REQ-AAA-001\n",
            }
        )
        code, out, _ = r.run()
        self.assertEqual(code, 0, out)

    def test_bad_arguments_exit_two(self):
        r = self.repo({"a.txt": "x\n"})
        code, _, _ = r.run("--bogus")
        self.assertEqual(code, 2)

    def test_the_real_tree_has_no_citation_outside_the_allow_list(self):
        if not os.path.isdir(os.path.join(REPO, ".git")) and not os.path.isfile(
            os.path.join(REPO, ".git")
        ):
            self.skipTest("not a git checkout")
        bad = [h for h in cc.scan_repo(REPO) if h[3] is None]
        self.assertEqual(bad, [], "\n".join("%s:%d: %s" % (p, n, l.strip()[:120]) for p, n, l, _ in bad))


if __name__ == "__main__":
    unittest.main()
