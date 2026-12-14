#!/usr/bin/env python3
"""Tests for scripts/human_acceptance.py (PLAN 7.2, B).

Run: ``python3 -I -m unittest discover -s scripts/tests -p '*_test.py'`` from
the repository root. Each case builds a fixture repository in a temp dir and
runs the script on it with ``--repo``.
"""

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
SCRIPT = REPO / "scripts" / "human_acceptance.py"

HEADINGS = [
    "## 1. Review the run",
    "## 2. Blocked and open items",
    "## 3. Logged decisions",
    "## 4. D33 flags",
    "## 5. Gate reports",
    "## 6. Phase 8 checklist",
]

RUN_LOG = """# Run Log

| Wave | Subphase | Role | Model | Attempt | Status | Gate results | Notes |
|---|---|---|---|---|---|---|---|
| 0 | 0.1 | Implementer | Opus | 1 | done | all pass | commit a |
| 3 | 2.1 | Orchestrator | — | — | **blocked** (D29) | perf missed | see queue |

**Wave 0 gate: green** (single subphase; CI green on all three OSes).
| 6 | Gate A1 | Verifier | Sonnet | 1 | **pass** | every row PASS | gate cleared |
| 7 | 7.1 | Implementer | Opus | 1 | done | soak ok | DOF bridge stays D33-unverified |
| 8 | Gate A2 | Verifier | Sonnet | 1 | blocked | stuck | needs a person |
Paragraph naming gate A1 in lower case.
A line about D330 and xD33 only.
"""

QUEUE = """# Human Queue

- [P8 hardware] [a-1] first open item
  with more detail
- ~~[P8 release] [a-2] resolved item~~ Published.
- [P8 spec] [a-3] mentions D33 flags
not a queue line
- [P8 setting] missing id
- [P8 setting] [b-1] setting item
- [0.1] old style history
- ~~[P8 hardware] [0.2] struck through item~~ Resolved.
- [P8 hardware] [0.3] ~~struck text~~ resolved too
- [P8 spec] ~~[0.4] withdrawn~~
  no leaked continuation
"""

DECISIONS_A = """# Decisions: a

## a — first topic

**Decision:** x

## not a decision heading
## a2 —missing space
## a — second topic, with D33 in it
"""

DECISIONS = """# Decisions

## Orchestrator — Branching
## 0.1 — Spike results
"""


def write(path, text, crlf=False):
    path.parent.mkdir(parents=True, exist_ok=True)
    data = text.replace("\n", "\r\n") if crlf else text
    path.write_bytes(data.encode("utf-8"))


def fixture(root, crlf=False, skip=()):
    files = {
        "docs/RUN_LOG.md": RUN_LOG,
        "docs/HUMAN_QUEUE.md": QUEUE,
        "docs/DECISIONS.md": DECISIONS + DECISIONS_A,
    }
    for rel, text in files.items():
        if not any(rel.startswith(s) for s in skip):
            write(root / rel, text, crlf)
    return root


class HumanAcceptanceTest(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory(prefix="hatest-")
        self.root = Path(self._tmp.name) / "repo"
        self.root.mkdir()

    def tearDown(self):
        self._tmp.cleanup()

    def run_ha(self, *args):
        return subprocess.run([sys.executable, "-I", str(SCRIPT), "--repo", str(self.root), *map(str, args)],
                              capture_output=True, text=True, timeout=60)

    def render(self, **kw):
        fixture(self.root, **kw)
        p = self.run_ha()
        self.assertEqual(p.returncode, 0, p.stderr)
        return (self.root / "docs" / "HUMAN_ACCEPTANCE.md").read_bytes().decode("utf-8")

    def section(self, text, n):
        start = text.index(HEADINGS[n - 1])
        end = text.index(HEADINGS[n]) if n < len(HEADINGS) else len(text)
        return text[start:end]

    def test_header_and_section_order(self):
        text = self.render()
        lines = text.splitlines()
        self.assertTrue(text.startswith("# Human Acceptance\n"))
        self.assertEqual(lines[0], "# Human Acceptance")
        self.assertNotIn("<!--", text)
        self.assertIn("scripts/human_acceptance.py", lines[2])
        self.assertIn("not edit", lines[2].lower())
        self.assertTrue(lines[2].startswith("> "))
        self.assertEqual([l for l in lines if l.startswith("# ")], ["# Human Acceptance"])
        self.assertEqual([l for l in lines if l.startswith("## ")], HEADINGS)
        self.assertTrue(text.endswith("\n") and not text.endswith("\n\n"))
        self.assertNotIn("\r", text)
        self.assertNotIn("Generated from", text)

    def test_counts(self):
        s1 = self.section(self.render(), 1)
        self.assertIn("- Open queue lines: 3", s1)
        self.assertIn("- Resolved queue lines: 4", s1)
        self.assertIn("- Decision entries: 4", s1)
        self.assertIn("- Run-log rows: 5", s1)
        self.assertNotIn("docs/queue/", s1)
        self.assertNotIn("docs/decisions/", s1)

    def test_open_p8_items_and_continuations(self):
        s2 = self.section(self.render(), 2)
        self.assertIn("- [ ] [P8 hardware] [a-1] first open item with more detail (docs/HUMAN_QUEUE.md)", s2)
        self.assertIn("- [ ] [P8 spec] [a-3] mentions D33 flags", s2)
        self.assertIn("- [ ] [P8 setting] [b-1] setting item", s2)
        for gone in ("a-2", "0.1", "0.2", "0.3", "0.4", "leaked", "missing id"):
            self.assertNotIn(gone, s2)
        self.assertLess(s2.index("[a-1]"), s2.index("[a-3]"))

    def test_open_sub_issues_sorted_filtered_and_checked(self):
        fixture(self.root)
        source = self.root / "issues.json"
        write(source, '[{"state":"open","number":125},{"state":"closed","number":99},{"state":"open","number":124}]')
        opts = ("--m1-issues", source)
        self.assertEqual(self.run_ha(*opts).returncode, 0)
        s = (self.root / "docs/HUMAN_ACCEPTANCE.md").read_text()
        self.assertLess(s.index("[#124]"), s.index("[#125]"))
        self.assertNotIn("[#99]", s)
        self.assertIn("/issues/79", s)
        self.assertEqual(self.run_ha(*opts, "--check").returncode, 0)
        write(source, "[]")
        self.assertEqual(self.run_ha(*opts, "--check").returncode, 1)
        write(source, '[{"state":"open","number":"invalid"}]')
        self.assertEqual(self.run_ha(*opts).returncode, 2)

    def test_blocked_rows(self):
        s2 = self.section(self.render(), 2)
        self.assertIn("| 3 | 2.1 | Orchestrator | — | — | **blocked** (D29) | perf missed | see queue |", s2)
        self.assertIn("| 8 | Gate A2 | Verifier | Sonnet | 1 | blocked | stuck | needs a person |", s2)
        self.assertNotIn("| 0 | 0.1 |", s2)

    def test_escaped_pipe_stays_in_its_cell(self):
        fixture(self.root)
        write(self.root / "docs" / "RUN_LOG.md",
              "| Unit | Status | Notes |\n|---|---|---|\n"
              "| Lua \\| Wasm | blocked | waiting |\n"
              "| plain | done | ok |\n"
              "| other | done | trailing escaped pipe \\|\n")
        self.assertEqual(self.run_ha().returncode, 0)
        text = (self.root / "docs" / "HUMAN_ACCEPTANCE.md").read_bytes().decode("utf-8")
        s2 = self.section(text, 2)
        self.assertIn("| Lua \\| Wasm | blocked | waiting |", s2)
        self.assertNotIn("| plain |", s2)
        self.assertNotIn("| other |", s2)
        self.assertIn("- Run-log rows: 3", self.section(text, 1))

    def test_decision_headings(self):
        s3 = self.section(self.render(), 3)
        items = [l for l in s3.splitlines() if l.startswith("- ")]
        self.assertEqual(items, [
            "- Orchestrator: Branching (docs/DECISIONS.md)",
            "- 0.1: Spike results (docs/DECISIONS.md)",
            "- a: first topic (docs/DECISIONS.md)",
            "- a: second topic, with D33 in it (docs/DECISIONS.md)",
        ])

    def test_d33_flags(self):
        s4 = self.section(self.render(), 4)
        self.assertIn("Ray-query reflections ship off by default", s4)
        self.assertIn("unverified on hardware", s4)
        self.assertIn("unsigned", s4)
        self.assertIn("- docs/HUMAN_QUEUE.md: - [P8 spec] [a-3] mentions D33 flags", s4)
        self.assertIn("- docs/DECISIONS.md: ## a — second topic, with D33 in it", s4)
        self.assertIn("- docs/RUN_LOG.md: | 7 | 7.1 |", s4)
        self.assertNotIn("D330", s4)

    def test_gate_rows_verbatim_in_order(self):
        s5 = self.section(self.render(), 5)
        want = [
            "**Wave 0 gate: green** (single subphase; CI green on all three OSes).",
            "| 6 | Gate A1 | Verifier | Sonnet | 1 | **pass** | every row PASS | gate cleared |",
            "| 8 | Gate A2 | Verifier | Sonnet | 1 | blocked | stuck | needs a person |",
            "Paragraph naming gate A1 in lower case.",
        ]
        got = [l for l in s5.splitlines()[1:] if l.strip()]
        self.assertEqual(got, want)
        self.assertNotIn("...", s5)
        self.assertNotIn("…", s5)

    def test_checklist(self):
        s6 = self.section(self.render(), 6)
        top = [l for l in s6.splitlines() if l.startswith("- [ ] ")]
        self.assertEqual(len(top), 8)
        for word in ("Review the run", "Play each table", "Check hardware", "Check visuals", "Replace placeholders"):
            self.assertTrue(any(word in l for l in top), word)
        self.assertIn("deep_current: press Action", s6)
        self.assertIn("penny_fair: plunger strength, peg rebounds, scoring channels and mechanical tally", s6)
        for table in ("greybox", "apex_circuit", "sky_deck", "feature_lab",
                      "bell_garden", "solar_relay", "night_post", "deep_current"):
            self.assertIn(f"  - [ ] {table}: flipper feel, ball speed, catches, nudge", s6)
        for item in ("X-Arcade", "plunger", "Accelerometer nudge", "Rumble", "SSF", "Multi-monitor", "DOF devices",
                     "physics_defaults.toml", "Gates A1 and A2", "bloom", "DMD", "backglass", "Ray-query",
                     "sounds, music, callouts and art by asset ID"):
            self.assertIn(item, s6)

    def test_hardware_review_remains_pending(self):
        # REQ-GATE-002: the owner records the results after hands-on trials.
        lines = self.section(self.render(), 6).splitlines()
        for label in ("all twelve camera presets", "flipper response on both sides",
                      "Low, Medium and High quality presets", "frame pacing and legibility"):
            self.assertTrue(any(label in s and s.startswith("  - [ ] ") for s in lines), label)
        for table in ("greybox", "apex_circuit", "sky_deck", "feature_lab"):
            self.assertIn(f"  - [ ] {table}: inspect the playfield, cabinet, backbox and moving parts from both sides.", lines)

    def test_unchecked_device_trials(self):
        body = self.section(self.render(), 6).split("### Gate A4")[1]
        self.assertNotIn("[x]", body.lower())
        for requirement in ("iOS 26", "Snapdragon", "Android 12+", "Chrome 121+", "Files picker", "Add to Home Screen"):
            self.assertIn(requirement, body)
        for check in ("keyboard, gamepad and touch", "multi-touch", "audio loopback latency", "peak memory"):
            self.assertEqual(body.count(check), 2)

    def test_idempotent(self):
        first = self.render()
        p = self.run_ha()
        self.assertEqual(p.returncode, 0)
        self.assertEqual((self.root / "docs" / "HUMAN_ACCEPTANCE.md").read_bytes().decode("utf-8"), first)

    def test_crlf_input_renders_the_same(self):
        lf = self.render()
        other = Path(self._tmp.name) / "crlf"
        other.mkdir()
        fixture(other, crlf=True)
        out = Path(self._tmp.name) / "crlf.md"
        p = subprocess.run([sys.executable, "-I", str(SCRIPT), "--repo", str(other), "--out", str(out)],
                           capture_output=True, text=True)
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertEqual(out.read_bytes().decode("utf-8"), lf)

    def test_check_exit_codes(self):
        fixture(self.root)
        p = self.run_ha("--check")
        self.assertEqual(p.returncode, 1)
        self.assertIn("HUMAN_ACCEPTANCE.md", p.stderr)
        self.assertEqual(self.run_ha().returncode, 0)
        self.assertEqual(self.run_ha("--check").returncode, 0)
        write(self.root / "docs" / "HUMAN_QUEUE.md", QUEUE + "- [P8 setting] [c-1] new item\n")
        p = self.run_ha("--check")
        self.assertEqual(p.returncode, 1)
        self.assertIn("+- [ ] [P8 setting] [c-1] new item (docs/HUMAN_QUEUE.md)", p.stderr)
        self.assertFalse("c-1" in (self.root / "docs" / "HUMAN_ACCEPTANCE.md").read_text(), "--check must not write")

    def test_out_and_commit(self):
        fixture(self.root)
        out = Path(self._tmp.name) / "x" / "ha.md"
        p = self.run_ha("--out", out, "--commit", "abc1234")
        self.assertEqual(p.returncode, 0, p.stderr)
        text = out.read_text()
        self.assertEqual(text.count("Generated from abc1234"), 1)
        self.assertEqual(self.run_ha("--out", out, "--commit", "abc1234", "--check").returncode, 0)
        self.assertEqual(self.run_ha("--out", out, "--check").returncode, 1)
        self.assertFalse((self.root / "docs" / "HUMAN_ACCEPTANCE.md").exists())

    def test_missing_inputs_tolerated(self):
        p = self.run_ha("--out", Path(self._tmp.name) / "empty.md")
        self.assertEqual(p.returncode, 0, p.stderr)
        text = (Path(self._tmp.name) / "empty.md").read_text()
        self.assertEqual([l for l in text.splitlines() if l.startswith("## ")], HEADINGS)
        self.assertGreaterEqual(text.count("not present"), 3)
        self.assertIn("- Open queue lines: 0", text)

    def test_partial_inputs(self):
        text = self.render(skip=("docs/RUN_LOG.md", "docs/HUMAN_QUEUE.md"))
        self.assertIn("`docs/RUN_LOG.md`: not present", text)
        self.assertIn("`docs/HUMAN_QUEUE.md`: not present", text)
        self.assertIn("- Decision entries: 4", text)
        self.assertIn("- Open queue lines: 0", text)

    def test_real_repo_renders(self):
        """The real repository renders without error; a stale committed file is
        reported as a warning, not a failure (B5)."""
        p = subprocess.run([sys.executable, "-I", str(SCRIPT), "--check"], capture_output=True, text=True)
        if p.returncode != 0:
            # Stale is a warning on PRs, not a failure (decision 2026-11-20-7.2); report it.
            print(f"\nwarning: docs/HUMAN_ACCEPTANCE.md is stale:\n{p.stderr}", file=sys.stderr)
        self.assertIn(p.returncode, (0, 1))
        self.assertNotIn("Traceback", p.stderr)


if __name__ == "__main__":
    unittest.main()
