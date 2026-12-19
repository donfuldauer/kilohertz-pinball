---
name: Work unit
about: One reviewable unit of Kilohertz Pinball work (one PR). Use for new work found during a unit.
title: "KP-NNN: <title>"
labels: ["work-unit"]
---

> **Plan ID:** KP-NNN · **Phase:** `<NN-name>` · **Milestone:** <M1 — Play experience | M2 — Backlog> (tracking issue #<79 | 80>) · **Expected tier:** <T1 (Sonnet 5.5 / Flash) | T2 (Opus 5.5 / Pro)>

<!-- After creating the issue: attach it as a sub-issue of its tracking issue, add the labels
     type:<feature|fix|infra|docs|content>, area:<…>, phase:<NN-name>, tier:<T1|T2>,
     review:gate only if this issue must carry a phase/milestone gate review (docs/PROCESS.md P6),
     and set the issue's status: Backlog while any dependency is open, Todo if every dependency
     is already satisfied (docs/PROCESS.md P1 "Statuses", P6 routine step 3), for example
     python3 scripts/issue_status.py <n> Todo --if none.
     No third-party pinball names anywhere in this issue. -->

## Summary

<what this unit delivers and why, in two or three sentences>

## Depends on

- #<n> KP-NNN <title>   <!-- or "None: can start immediately" (then status Todo) -->

## Requirements

<!-- Stated here in full: each a testable statement of what this unit must make true, with the
     values, limits and tolerances it needs. Never a citation of another document; this issue is
     the unit's whole specification. -->

- …

## Deliverables

- [ ] …

## Acceptance criteria

- [ ] …
- [ ] The unit gate in `docs/PROCESS.md` P5 passes.

## Owned paths

- `…`

## Notes

<constraints, decisions taken while planning (Decision / Rationale / Alternatives) or links to
decisions recorded on earlier issues and PRs, out of scope>

---
To work this issue, start a Claude Code or Gemini / Antigravity session on this repository and say **"Start work on issue #<n>"** (`work-issue` skill).
