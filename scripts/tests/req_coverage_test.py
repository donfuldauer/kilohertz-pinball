#!/usr/bin/env python3
"""scripts/req_coverage.py: inline-test extraction and `--plan-file --milestone` validation
(CodeRabbit PR #142 round 1).

Run: ``python3 -I -m unittest discover -s scripts/tests -p '*_test.py'``. No network, no gh.
"""

import contextlib
import importlib.util
import io
import os
import pathlib
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
SCRIPT = os.path.join(os.path.dirname(HERE), "req_coverage.py")
_spec = importlib.util.spec_from_file_location("req_coverage", SCRIPT)
rc = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(rc)


class CfgTestTextTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.src = pathlib.Path(self.tmp.name) / "src"
        self.src.mkdir()

    def ids(self, text):
        p = self.src / "lib.rs"
        p.write_text(text, encoding="utf-8")
        return rc.ids_in_test_code(p)

    def test_browser_and_server_modules_count_without_production_or_dependencies(self):
        root = self.src.parent
        for path, n in (("crates/a/tests/browser/player.cjs", 1), ("crates/a/tests/browser/probe.js", 2),
                        ("crates/a/www/loader.test.mjs", 3), ("scripts/web/tests/serve.test.cjs", 4),
                        ("scripts/gate_a3/test_gate.py", 5), ("scripts/web/serve.cjs", 6),
                        ("crates/a/www/main.js", 7), ("crates/a/tests/node_modules/a/test.js", 8),
                        ("scripts/target/tests/generated.js", 9)):
            p = root / path
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_text(f"// REQ-EXAMPLE-{n:03}", encoding="utf-8")
        self.assertEqual(rc.ids_in_tree(root / folder for folder in rc.DEFAULT_TEST_ROOTS),
                         {f"REQ-EXAMPLE-{n:03}" for n in range(1, 6)})

    def test_text_after_closing_brace_is_production(self):
        text = '#[cfg(test)] mod tests { /* REQ-AAA-001 */ } const NOTE: &str = "REQ-AAA-002";\n'
        self.assertEqual(self.ids(text), {"REQ-AAA-001"})

    def test_multiline_module_counts_inside_ids(self):
        text = ("fn prod() {}\n#[cfg(test)]\nmod tests {\n    // REQ-AAA-001\n"
                "    fn t() {} // REQ-AAA-003\n    /* REQ-AAA-004 */ }\n// REQ-AAA-002\n")
        self.assertEqual(self.ids(text), {"REQ-AAA-001", "REQ-AAA-003", "REQ-AAA-004"})


class PlanFileMilestoneTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        d = pathlib.Path(self.tmp.name)
        self.spec = d / "SPEC.md"
        self.spec.write_text("REQ-AAA-001 one\nREQ-AAA-002 two\n", encoding="utf-8")
        self.plan = d / "plan.md"
        self.plan.write_text("covers REQ-AAA-001\n", encoding="utf-8")
        self.tests = d / "tests"
        self.tests.mkdir()
        (self.tests / "a_test.py").write_text("# REQ-AAA-001\n", encoding="utf-8")

    def run_main(self, *extra, milestone="M1"):
        out = io.StringIO()
        ms = ["--milestone", milestone] if milestone else []
        with contextlib.redirect_stdout(out):
            code = rc.main(["--spec", str(self.spec), "--plan-file", str(self.plan),
                            *ms, *extra])
        return code, out.getvalue()

    def test_plan_file_with_milestone_still_reports_missing_plan_ids(self):
        code, out = self.run_main()
        self.assertEqual(code, 1, out)
        self.assertIn("MISSING in plan: REQ-AAA-002", out)
        self.assertIn(f"{self.plan} (milestone 'M1'): 1/2 traced", out)

    def test_plan_file_with_milestone_still_reports_missing_test_ids(self):
        code, out = self.run_main("--tests", str(self.tests))
        self.assertEqual(code, 1, out)
        self.assertIn("MISSING in plan: REQ-AAA-002", out)
        self.assertIn("MISSING in tests: REQ-AAA-002", out)
        self.assertIn(f"{self.plan} (milestone 'M1'): 1/2 traced", out)
        self.assertIn("tests (milestone 'M1'): 1/2 referenced", out)

    def test_plan_file_without_milestone_has_no_label(self):
        code, out = self.run_main("--tests", str(self.tests), milestone=None)
        self.assertEqual(code, 1, out)
        self.assertIn(f"{self.plan}: 1/2 traced", out)
        self.assertIn("tests: 1/2 referenced", out)
        self.assertNotIn("milestone", out)


if __name__ == "__main__":
    unittest.main()
