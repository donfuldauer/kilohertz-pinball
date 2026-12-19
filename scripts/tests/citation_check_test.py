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

    def test_former_exemptions_are_flagged(self):
        """#554: the files and lines the allow-list exempted before are violations now."""
        files = {
            "tests/spec_ci/tests/spec_spikes_yml.rs": '"docs/DECISIONS.md",\n',
            "spikes/spec_0_1/tests/spec_log_split.rs": 'const IMPORTED: &str = "Imported docs/decisions/";\n',
            "crates/pin_web/tests/browser/floors.test.mjs": "test('REQ-WEB-014 floors', () => {});\n",
            "scripts/web/tests/serve.test.cjs": "test('REQ-WEB-010: serve', () => {});\n",
            "physics_defaults.toml": "# PLAN.md Appendix C\n",
            "tables/apex_circuit/table.toml": "# REQ-TBL-002\n",
            "tables/greybox/rules.lua": "-- REQ-TBL-002\n",
            "crates/pin_core/data/materials.toml": "# SPEC Appendix A.5\n",
            "crates/pin_input/profiles/xarcade_keyboard.toml": "# DECISIONS.md\n",
            "crates/pin_sim/tests/fixtures/replay_table/layout.toml": "# PLAN.md Appendix A.3\n",
            "crates/pin_tablegen/tests/fixtures/mech_kit/main_nodes.digests": "# REQ-VIS-006\n",
            "crates/pin_script/tests/spec_fixtures/kp073/format_a_expected.txt": "# REQ-WEB-005\n",
            "scripts/web/tests/fixtures/good.wat": ";; (REQ-WEB-011)\n",
            "scripts/web/engines/adv/nop.wat": ";; REQ-WEB-024\n",
            "scripts/web/tools.lock": "# REQ-WEB-026\n",
            ".github/workflows/web.yml": "      - name: Size report (REQ-WEB-012 brotli budgets)\n",
            "tests/spec_ci/tests/spec_web_yml.rs": '"- name: Size report (REQ-WEB-012 brotli budgets)"\n',
            "crates/pin_app/tests/windowed/verdict.rs": '("a", "key to coil (REQ-LAT-004)", &self.a),\n',
            "crates/pin_tablegen/src/parts/validate.rs": '"below the mm REQ-VIS-006 requires"\n',
            "crates/pin_tablegen/src/parts/tests.rs": 'line.contains("REQ-VIS-006")\n',
            "crates/pin_web_audio/tests/spec_kp086/page/index.html": "<title>REQ-WEB-022</title>\n",
            "third_party/lua-src/khz-wasm/spec/kp073/gen_format_fixture.sh": 'echo "# KP-073 (#167) REQ-WEB-005, D10"\n',
        }
        r = self.repo(files)
        code, out, err = r.run("--list")
        self.assertEqual(code, 1, out)
        self.assertEqual(sorted(out.strip().splitlines()), sorted(
            "%s:1: %s" % (path, text.strip()) for path, text in files.items()
        ))
        self.assertNotIn("allowed (", out)
        self.assertIn("%d citation(s)" % len(files), err)
        self.assertIn(", 0 allow-listed", err)

    def test_only_the_guard_list_of_deleted_files_is_allowed(self):
        """#554: the guard's own list (citation-guard job, its spec_ci test) is the one exception,
        and only on its own lines."""
        r = self.repo(
            {
                ".github/workflows/ci.yml": "        run: |\n"
                "          for f in docs/SPEC.md docs/HUMAN_QUEUE.md docs/HUMAN_ACCEPTANCE.md docs/DECISIONS.md docs/RUN_LOG.md; do\n"
                "      - name: Lint (REQ-WEB-013)\n",
                "tests/spec_ci/tests/spec_ci_yml.rs": '    for f in [\n        "docs/SPEC.md",\n        "docs/RUN_LOG.md",\n    ] {}\n'
                '    .find(|s| s.contains("docs/SPEC.md"))\n'
                '    // see docs/DECISIONS.md\n',
            }
        )
        code, out, _ = r.run()
        self.assertEqual(code, 1, out)
        self.assertEqual(
            out.strip().splitlines(),
            [".github/workflows/ci.yml:3: - name: Lint (REQ-WEB-013)", "tests/spec_ci/tests/spec_ci_yml.rs:6: // see docs/DECISIONS.md"],
        )
        code, out, _ = r.run("--list")
        self.assertIn(".github/workflows/ci.yml:2: allowed (the citation-guard job's list of the deleted files)", out)
        self.assertIn("tests/spec_ci/tests/spec_ci_yml.rs:2: allowed (the citation-guard test's list of the deleted files)", out)
        self.assertIn("tests/spec_ci/tests/spec_ci_yml.rs:3: allowed (the citation-guard test's list of the deleted files)", out)
        self.assertIn("tests/spec_ci/tests/spec_ci_yml.rs:5: allowed (the citation-guard test finds the file-check step)", out)

    def test_the_allow_list_is_the_guard_list_only(self):
        """#554: no whole-file or data-path exemption is left, and every line entry is the
        guard's list (the CI job's file check or its spec_ci test)."""
        self.assertFalse(hasattr(cc, "ALLOW_FILES"))
        self.assertFalse(hasattr(cc, "ALLOW_DATA_PATHS"))
        self.assertEqual(cc.SELF, {"scripts/citation_check.py", "scripts/tests/citation_check_test.py"})
        self.assertEqual(
            [(p, reason) for p, _, reason in cc.ALLOW_LINES],
            [
                (r"^\.github/workflows/ci\.yml$", "the citation-guard job's list of the deleted files"),
                (r"^tests/spec_ci/tests/spec_ci_yml\.rs$", "the citation-guard test's list of the deleted files"),
                (r"^tests/spec_ci/tests/spec_ci_yml\.rs$", "the citation-guard test finds the file-check step"),
            ],
        )

    def test_vendored_files_and_the_transition_note_are_no_longer_exempt(self):
        r = self.repo(
            {
                "third_party/lua-src/src/lib.rs": "// REQ-WEB-011\n",
                "docs/PROCESS.md": "**Transition note.** docs/SPEC.md is being removed.\n",
            }
        )
        code, out, _ = r.run()
        self.assertEqual(code, 1, out)
        self.assertIn("third_party/lua-src/src/lib.rs:1:", out)
        self.assertIn("docs/PROCESS.md:1:", out)

    def test_node_test_titles_are_not_exempt(self):
        r = self.repo(
            {"x/loader.test.mjs": "test('REQ-WEB-013 title', () => {});\n// REQ-WEB-013 in a comment\n"}
        )
        code, out, _ = r.run()
        self.assertEqual(code, 1)
        self.assertIn("x/loader.test.mjs:1:", out)
        self.assertIn("x/loader.test.mjs:2:", out)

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
        hits = cc.scan_repo(REPO)
        bad = [h for h in hits if h[3] is None]
        self.assertEqual(bad, [], "\n".join("%s:%d: %s" % (p, n, l.strip()[:120]) for p, n, l, _ in bad))
        # #554: every allowed hit is the checker, its test or the guard's list of deleted files.
        allowed_paths = {p for p, _, _, reason in hits if reason is not None}
        self.assertLessEqual(
            allowed_paths,
            cc.SELF | {".github/workflows/ci.yml", "tests/spec_ci/tests/spec_ci_yml.rs"},
        )


if __name__ == "__main__":
    unittest.main()
