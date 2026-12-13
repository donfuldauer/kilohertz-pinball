#!/usr/bin/env python3
"""Renders docs/HUMAN_ACCEPTANCE.md, the Phase 8 checklist (PLAN 7.2).

Usage::

    python3 scripts/human_acceptance.py [--repo <root>] [--out <file>] [--check] [--commit <sha>]

The three optional UTF-8 inputs are docs/RUN_LOG.md, docs/HUMAN_QUEUE.md
and docs/DECISIONS.md. For a frozen list of #79's sub-issues, supply the
result of this command as --m1-issues and write a separate review copy with --out:

    gh api --paginate repos/donfuldauer/kilohertz-pinball/issues/79/sub_issues --jq '.[]' | jq -s .

The committed copy links to the live tracker. Generation needs no network.
The output is a pure function of the input files (no date, host or commit
unless ``--commit`` is given), so ``--check`` is stable on CI: it renders in
memory and exits 1 with a diff head on stderr when the file differs or is
missing, 0 when it matches. Without ``--check`` the file is written.
Python 3 standard library only.
"""

import argparse
import difflib
import json
import re
import sys
from pathlib import Path

DEFAULT_REPO = Path(__file__).resolve().parent.parent

RUN_LOG = "docs/RUN_LOG.md"
QUEUE = "docs/HUMAN_QUEUE.md"
DECISIONS = "docs/DECISIONS.md"
ISSUES = "https://github.com/donfuldauer/kilohertz-pinball/issues"
OPEN_M1 = ISSUES + "?q=is%3Aissue+is%3Aopen+milestone%3A%22M1+%E2%80%94+Play+experience%22"

P8_RE = re.compile(r"^\s*- (~~)?\[(P8 [^\]]+)\] (~~)?\[([^\]]+)\] (\S.*)$")
DECISION_RE = re.compile(r"^## (\S.*?) — (\S.*)$")
D33_RE = re.compile(r"(?<![A-Za-z0-9])D33(?![0-9])")
GATE_RE = re.compile(r"\b[Gg]ate A[0-9]+\b|\b[Ww]ave [0-9]+ gate\b")
SEPARATOR_RE = re.compile(r"^\|(\s*:?-+:?\s*\|)+\s*$")

GENERATIONS = ("penny_fair", "bell_garden", "solar_relay", "night_post", "deep_current")
TABLES = ("greybox", "apex_circuit", "sky_deck", "feature_lab") + GENERATIONS

def read_lines(path):
    """Lines of a UTF-8 file with CRLF/CR normalised and trailing blanks
    stripped; ``None`` when the file does not exist."""
    if not path.is_file():
        return None
    text = path.read_bytes().decode("utf-8", errors="replace")
    if text.startswith("﻿"):
        text = text[1:]
    text = text.replace("\r\n", "\n").replace("\r", "\n")
    return [line.rstrip() for line in text.split("\n")]


class Inputs:
    """Every input file, read once, keyed by relative path."""

    def __init__(self, repo):
        self.lines = {}
        for rel in [RUN_LOG, QUEUE, DECISIONS]:
            lines = read_lines(repo / rel)
            if lines is not None:
                self.lines[rel] = lines


def queue_items(inputs):
    """Keep the P8 kind and id together, including indented continuations."""
    opened = []
    closed = 0
    continuing = False
    for line in inputs.lines.get(QUEUE, []):
        match = P8_RE.match(line)
        if match:
            struck, kind, inner, item, body = match.groups()
            continuing = not (struck or inner or body.startswith("~~"))
            if continuing:
                opened.append(f"[{kind}] [{item}] {body}")
            else:
                closed += 1
        elif continuing and line.startswith(("  ", "\t")) and line.strip():
            opened[-1] += " " + line.strip()
        else:
            continuing = False
    return opened, closed


def decisions(inputs):
    """Index decision headings, retaining the order in the log."""
    return [m.groups() for line in inputs.lines.get(DECISIONS, []) if (m := DECISION_RE.match(line))]


def open_m1(path):
    """Read the paginated sub-issue export of the M1 tracker, ordered by issue number."""
    data = json.loads(path.read_text(encoding="utf-8"))
    if not isinstance(data, list):
        raise ValueError("expected a JSON list of #79 sub-issues")
    numbers = set()
    for item in data:
        if not isinstance(item, dict) or item.get("state") not in ("open", "closed"):
            raise ValueError("expected a sub-issue with state open or closed")
        number = item.get("number")
        if type(number) is not int or number <= 0:
            raise ValueError("invalid sub-issue number")
        if item["state"] == "open":
            numbers.add(number)
    return sorted(numbers)


def _split_row(line):
    """Cells of a GFM table row, splitting only on unescaped ``|`` (``\\|``
    stays inside its cell)."""
    body = line.strip()
    if body.startswith("|"):
        body = body[1:]
    if body.endswith("|") and not body.endswith("\\|"):
        body = body[:-1]
    return re.split(r"(?<!\\)\|", body)


def run_log_rows(lines):
    """Data rows of every table in the run log as ``(line, status_cell)``;
    header and separator rows are skipped. The status cell comes from the
    column named ``Status`` in the latest header row (rows after a paragraph
    keep it; ``None`` before any header or when the header has none)."""
    rows = []
    status_col = None
    for i, line in enumerate(lines):
        if not line.startswith("|"):
            continue
        if SEPARATOR_RE.match(line):
            continue
        nxt = lines[i + 1] if i + 1 < len(lines) else ""
        cells = [c.strip() for c in _split_row(line)]
        if SEPARATOR_RE.match(nxt):
            lowered = [c.lower() for c in cells]
            status_col = lowered.index("status") if "status" in lowered else None
            continue
        status = cells[status_col] if status_col is not None and status_col < len(cells) else None
        rows.append((line, status))
    return rows


def render(repo, commit=None, issues=None):
    """The whole document as a string (LF, final newline)."""
    inputs = Inputs(repo)
    open_items, resolved = queue_items(inputs)
    decision_list = decisions(inputs)
    run_log = inputs.lines.get(RUN_LOG)
    rows = run_log_rows(run_log) if run_log is not None else []
    blocked = [line for line, status in rows if status is not None and "blocked" in status.lower()]

    out = ["# Human Acceptance", ""]
    out.append(
        "> Generated by `scripts/human_acceptance.py` from the run log, human queue and decision log. "
        "Do not edit this file by hand. Run the generator after updating the inputs."
    )
    if commit:
        out += ["", f"Generated from {commit}"]
    out += ["", "## 1. Review the run", "", "Inputs:", ""]
    for rel in (RUN_LOG, QUEUE, DECISIONS):
        out.append(f"- `{rel}`: {'present' if rel in inputs.lines else 'not present'}")
    out += [
        "",
        "Counts:",
        "",
        f"- Open queue lines: {len(open_items)}",
        f"- Resolved queue lines: {resolved}",
        f"- Decision entries: {len(decision_list)}",
        f"- Run-log rows: {len(rows)}",
        "",
    ]

    out += [
        "## 2. Blocked and open items", "", "### Open M1 issues", "",
        f"Review [the M1 tracker (#79)]({ISSUES}/79) and [open M1 issues]({OPEN_M1}) before sign-off.",
        "",
    ]
    if issues is not None:
        out += [f"- [ ] [#{n}]({ISSUES}/{n})" for n in issues] or ["No open sub-issues in this snapshot."]
        out.append("")
    out += ["### Open queue lines", ""]
    out += [f"- [ ] {item} ({QUEUE})" for item in open_items] or ["None."]
    out.append("")
    out += ["### Blocked run-log rows", ""]
    if run_log is None:
        out += [f"`{RUN_LOG}` not present.", ""]
    elif not blocked:
        out += ["None.", ""]
    for line in blocked:
        out += [line, ""]

    # 3. Logged decisions
    out += ["## 3. Logged decisions", ""]
    if not decision_list:
        out += ["None.", ""]
    else:
        out += [f"- {d_id}: {topic} ({DECISIONS})" for d_id, topic in decision_list] + [""]

    # 4. D33 flags
    out += [
        "## 4. D33 flags",
        "",
        "- Ray-query reflections ship off by default unless validated by a ray-tracing runner.",
        "- The DOF bridge (Windows package only) ships marked \"unverified on hardware\" "
        "(`dof_bridge/UNVERIFIED.txt`).",
        "- Release artifacts are unsigned (no Authenticode, no macOS Developer ID or notarization; "
        "macOS gets an ad-hoc signature only).",
        "",
        "Mentions of D33 in the run log, queue and decisions:",
        "",
    ]
    mentions = [
        (rel, line.strip())
        for rel in sorted(inputs.lines)
        for line in inputs.lines[rel]
        if D33_RE.search(line)
    ]
    if not mentions:
        out += ["None.", ""]
    else:
        out += [f"- {rel}: {text}" for rel, text in mentions] + [""]

    # 5. Gate reports
    out += ["## 5. Gate reports", ""]
    if run_log is None:
        out += [f"`{RUN_LOG}` not present.", ""]
    else:
        gates = [line for line in run_log if GATE_RE.search(line)]
        if not gates:
            out += ["None.", ""]
        for line in gates:
            out += [line, ""]

    # 6. Phase 8 checklist
    out += ["## 6. Phase 8 checklist", ""]
    out += [
        "- [ ] **1. Review the run.** Read sections 1 to 5, the open P8 items in `docs/HUMAN_QUEUE.md` and the "
        "decisions in `docs/DECISIONS.md`. Confirm the disposition of each outstanding issue in #79.",
        "- [ ] **2. Play each table.** Check flipper feel, ball speed, catches and nudge. Tune only data "
        "(`physics_defaults.toml` or the table TOML), rerun CI, and confirm Gates A1 and A2 revalidate.",
    ]
    out.append(
        "  - [ ] Compare physical and simulated control windows under SPEC F.5. Include missed shots, "
        "a dead bounce, catch and reflip, nudge and tilt. Attach the calibrated shot report and "
        "uncertainty (see `scripts/real_shots/README.md`)."
    )
    for name in TABLES:
        if name == "penny_fair":
            out.append("  - [ ] penny_fair: plunger strength, peg rebounds, scoring channels and mechanical tally")
        else:
            out.append(f"  - [ ] {name}: flipper feel, ball speed, catches, nudge")
        if name == "deep_current":
            out.append("  - [ ] deep_current: press Action and watch the ball descend, roll below the window and return by powered lift.")
        out.append(f"  - [ ] {name}: inspect the playfield, cabinet, backbox and moving parts from both sides.")
    out += [
        "  - [ ] Any tuning is data-only (`physics_defaults.toml` / table TOML); CI rerun; Gates A1 and A2 revalidate",
        "- [ ] **3. Check hardware.**",
        "  - [ ] On the owner’s hardware, test flipper response on both sides at launch and after prolonged play.",
        "  - [ ] X-Arcade in each mode",
        "  - [ ] Analog plunger",
        "  - [ ] Accelerometer nudge",
        "  - [ ] Rumble",
        "  - [ ] SSF channels",
        "  - [ ] Multi-monitor layout",
        "  - [ ] DOF devices (the bridge ships unverified on hardware, D33)",
        "- [ ] **4. Check visuals.**",
        "  - [ ] Cycle all twelve camera presets, then check Custom and Cabinet views for clipping and ball visibility.",
        "  - [ ] Compare Low, Medium and High quality presets on the owner’s hardware. Record frame pacing and legibility.",
        "  - [ ] Reflections, bloom, DMD and backglass on a real display",
        "  - [ ] Ray-query reflections on a capable GPU, then decide whether to enable them by default (D33)",
        "- [ ] **5. Replace placeholders.** Swap in real sounds, music, callouts and art by asset ID.",
    ]
    out += [
        "",
        "### Gate A4 · Browser hardware trials (REQ-WEB-024 item 9)",
        "",
        "Run both trials on physical devices. Record browser and OS versions, hardware, table, "
        "backend, quality and measurements in the acceptance report. These checks remain pending until played.",
        "",
    ]
    for device in ("iPhone with iOS 26 and Safari", "Snapdragon phone with Android 12+ and Chrome 121+"):
        out += [
            f"- [ ] **{device}**",
            "  - [ ] Play all three tables. Compare keyboard, gamepad and touch feel and flipper latency.",
            "  - [ ] Test multi-touch with both flippers held while launching. Rotate with picture in picture enabled.",
            "  - [ ] Check sound cues and measure audio loopback latency. Hide the page, return and check for stale cues.",
            "  - [ ] Record peak memory after repeated table changes. Load a local bundle and recover from an invalid one.",
        ]
    out.append("- [ ] On iOS use the Files picker, then Add to Home Screen and launch in standalone mode.")
    return "\n".join(out).rstrip("\n") + "\n"


def parse_args(argv):
    """Parses the fixed CLI (B)."""
    p = argparse.ArgumentParser(
        prog="human_acceptance.py",
        description="Render docs/HUMAN_ACCEPTANCE.md (the Phase 8 checklist) from the run log, "
        "queue and decision files. The output is deterministic.",
    )
    p.add_argument("--repo", type=Path, default=DEFAULT_REPO,
                   help="repository root (default: the parent of scripts/)")
    p.add_argument("--out", type=Path, help="output file (default: <repo>/docs/HUMAN_ACCEPTANCE.md)")
    p.add_argument("--m1-issues", type=Path, help="JSON list of #79 sub-issues for an offline review copy")
    p.add_argument("--check", action="store_true",
                   help="compare the rendering with --out; exit 1 with a diff head when it differs or is missing")
    p.add_argument("--commit", help="add a 'Generated from <sha>' line (default: no commit id)")
    return p.parse_args(argv)


def main(argv=None):
    """Entry point; returns the exit code."""
    args = parse_args(sys.argv[1:] if argv is None else argv)
    if args.commit is not None and (not args.commit.strip() or any(c in args.commit for c in "\r\n")):
        print("human_acceptance.py: error: --commit must be one non-empty line", file=sys.stderr)
        return 2
    repo = args.repo
    if not repo.is_dir():
        print(f"human_acceptance.py: error: {repo}: repository root not found", file=sys.stderr)
        return 2
    out = args.out if args.out is not None else repo / "docs" / "HUMAN_ACCEPTANCE.md"
    try:
        issues = open_m1(args.m1_issues) if args.m1_issues else None
    except (OSError, ValueError) as e:
        print(f"human_acceptance.py: error reading M1 issues: {e}", file=sys.stderr)
        return 2
    text = render(repo, args.commit, issues)
    if args.check:
        if not out.is_file():
            print(f"human_acceptance.py: {out}: missing; run python3 scripts/human_acceptance.py", file=sys.stderr)
            return 1
        current = out.read_bytes().decode("utf-8", errors="replace")
        if current == text:
            print(f"{out}: up to date")
            return 0
        diff = list(difflib.unified_diff(
            current.splitlines(), text.splitlines(), "committed", "rendered", lineterm="", n=1))
        print(f"human_acceptance.py: {out}: stale; run python3 scripts/human_acceptance.py", file=sys.stderr)
        for line in diff[:40]:
            print(line, file=sys.stderr)
        if len(diff) > 40:
            print(f"... ({len(diff) - 40} more diff lines)", file=sys.stderr)
        return 1
    out.parent.mkdir(parents=True, exist_ok=True)
    with open(out, "w", encoding="utf-8", newline="\n") as f:
        f.write(text)
    print(f"wrote {out}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
