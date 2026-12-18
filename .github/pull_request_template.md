Closes #<!-- issue number -->

## Work item

<!-- issue title, plan ID (KP-NNN), phase label, tracking issue (#79 M1 or #80 M2),
     whether this is a gate issue (last open issue of its phase or tracking issue, or
     `review:gate`; docs/PROCESS.md P6) with a link to its gate review PR, or "routine (no code
     review)";
     the branch, if the session could push only to an assigned branch -->

## Requirements and acceptance criteria satisfied

<!-- one row per requirement or acceptance criterion stated in the issue -->

| Requirement or acceptance criterion (from the issue) | Deliverable | Proven by (test, gate or evidence) |
|---|---|---|
|  |  |  |

## Gate results (docs/PROCESS.md P5 unit gate)

- Format / lint (`cargo fmt --all --check`; `cargo clippy --all-targets -- -D warnings`, with `--features gpu-tests` for render crates):
- Tests (run / passed / failed / ignored, per suite):
- Coverage per crate (floor: 85 % core crates, 60 % `pin_render` / `pin_audio` / `pin_app`):
- Property tests and bounded random-bytes runs (parsers touched):
- Sim thread: allocation guard; replay hash ×10:
- Gates A1 / A2 / A3 (when touched; else "not touched"):
- Owned paths (path check; `contracts/CHANGE_REQUESTS.md` appended only):
- Work-verifier: pass @ <sha>

## Visual and windowed evidence (docs/PROCESS.md R12; render, presentation, input or timing work)

- Analytic pixel assertions:
- Regression snapshots (stored after the analytic checks):
- Screenshots and the visual checklist (images attached, each item's result):
- Windowed app run (Xvfb + lavapipe):

## Decisions

<!-- every judgement call made for this work (docs/PROCESS.md R8): the agent decided; no decision
     is left for a person. One entry each, also posted as a comment on the issue. "None" if
     there were none. -->

- **Decision:**
  **Rationale:**
  **Alternatives:**

## Contract changes and new issues

- contracts/CHANGE_REQUESTS.md:
- New `work-unit` issues for discovered or deferred work:
- New `human` issues (`p8:<kind>`; actions only a person can carry out, docs/PROCESS.md P8; else "none"):

## Model routing

<!-- harness and tiers used per role and attempt; items routed by the triage fast path
     (`triage <tier>: <reason>`); every T3 / Fable 5.2 use with its P4 evidence (need, why T2 was
     not enough, allowance: the usage limits read on Claude Code or plan/quota on Gemini /
     Antigravity); [Fable wanted] / [T3 wanted] notes -->
