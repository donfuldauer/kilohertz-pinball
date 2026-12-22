---
name: plan-from-request
description: "Turns the owner's request (a tracking issue, an issue comment or a chat message) into Kilohertz Pinball's plan: a set of GitHub work-unit issues (one reviewable PR each) grouped under tracking issues, each stating its own requirements, deliverables and acceptance criteria, with 'Depends on' lists and labels. Use when the owner asks for new work, when a tracking issue needs its work units, or when there are no ready work-unit issues left."
---

# plan-from-request

The plan turns the owner's request into units of work the agents in `.claude/agents/` (forwarded
by `.agents/agents/` for Gemini / Antigravity) can execute under `docs/PROCESS.md`. **The plan is
GitHub issues, never a repository file**: each `work-unit` issue is one coherent change with one
PR, and its body is the unit's whole specification. No repository document holds
requirements and nothing tracks them separately, so every issue states its own requirements,
deliverables and acceptance criteria in full. Every later brief is built from an issue, so issues
must be concrete: owned paths, deliverables, acceptance criteria.

Repository: `donfuldauer/kilohertz-pinball`. GitHub through MCP tools (with `gh api -X GET
search/issues` paged explicitly for label searches) or through the `gh` CLI when MCP tools are not
configured (PROCESS.md P1 "Working with GitHub").

## 1. Read the request and decide

The input is the owner's request: a tracking issue's body (for example a milestone or a request
such as #545), a comment, or the user's message. Read it, the open and closed `work-unit` issues
of its area (label search, explicit paging), the issues and PRs it mentions, the code it touches
and `docs/DEVELOPMENT.md`.

The agent decides (PROCESS.md R8): there is no questionnaire and no question to the owner. Every
open point in the request (scope, order, sizing, an interpretation) is decided for the good of
the game engine, from what the request says, the existing code and contracts and the decisions
recorded on earlier issues and PRs; when evidence is missing, gather what you can and decide on
what you have. State each such decision in the Notes of the issue it shapes (Decision,
Rationale, Alternatives), or, when it shapes the whole plan, in a comment on the tracking issue.

An action the planned work needs that only a person can carry out (PROCESS.md P8: a repository
setting such as a new required check, a physical device, real assets, publishing, licensing) is
filed as a `human` issue labelled `p8:<kind>` (search the open `human` issues first; P8). Plan
everything else: a `human` issue never blocks independent work and is never a "Depends on"
entry.

## 2. Design the work units

Before creating anything, write the breakdown out (in the session's scratch space, not the
repository) and check it.

**Scope.** Plan one coherent outcome per work unit, with its own acceptance criteria. Keep
each requested implementation and cumulative review PR intact regardless of line count, file
count, change size or reviewer limits. Plan genuinely independent work and real prerequisites
as distinct issues.

**Dependencies.** Only real prerequisites (code the unit calls, a contract it implements against,
a tool it runs), so independent units can run in parallel. The graph must be acyclic, and units
are numbered `KP-NNN` (zero-padded, next free number) in a topological order (that is the plan
order).

**Contracts first (R2).** A change to `pin_core` or another contract (PROCESS.md P3) is its own
`Contract: …` unit that appends its `CR-NNN` to `contracts/CHANGE_REQUESTS.md` and comes before
its first consumer; a new file schema's owning unit documents it in the author or protocol
documentation (for example `docs/AUTHORING.md`, `docs/TELEMETRY_PROTOCOL.md`) in its own PR. A
unit that changes simulation output for every table (very-high blast radius) says so, and its
acceptance criteria re-baseline the replay digests and re-run Gates A1 and A2. Units that change
input, timing or presentation carry windowed-app acceptance criteria; render units carry analytic
pixel assertions and a visual checklist (R12).

**Issue body** (`.github/ISSUE_TEMPLATE/work-unit.md`): the Plan ID line (`KP-NNN`, phase,
milestone with its tracking issue, expected tier); Summary; **Depends on** (issue numbers with
plan ID and title, or "None: can start immediately"); **Requirements** (stated in full in the
issue: each a testable statement of what the unit must make true, with the values, limits and
tolerances it needs; never a citation of another document); **Deliverables** (checkboxes);
**Acceptance criteria** (testable, checkboxes, ending with "The unit gate in `docs/PROCESS.md` P5
passes."); **Owned paths**; **Notes** (out of scope, decisions taken while planning); the closing
line "Start work on issue #<n>". A unit that changes the layout, commands or contracts lists
`docs/DEVELOPMENT.md` among its owned paths. No third-party pinball names (manufacturers,
machines, games, products, websites) anywhere in an issue: state values and generic names, never
the source.

**Status** (GitHub's issue status, PROCESS.md P1 "Statuses"): Backlog when a dependency is not
yet complete, Todo when every dependency is; sessions later move it to In progress, GitHub to In
review and Done. Progress is never a label.

**Labels:** `work-unit`; `status:blocked-failure` (only ever added later, by P7); `type:feature`, `type:fix`, `type:infra`, `type:docs`, `type:content` (tables, rules, art data);
`area:` app, render, physics, sim, input, audio, assets, tablegen, assetgen, script, tables, ci,
release, process, web; `phase:NN-name`; `tier:T1` / `tier:T2` (expected; T3 is never planned); and
`review:gate` only on an issue that should carry a gate review although it may not be the last of
its phase (for example a cohesive end-of-milestone review such as `#153` KP-064). Units get no
per-PR review label: CodeRabbit reviews only at the completion of each phase and milestone
(`docs/PROCESS.md` P6 "Gate reviews") on one cumulative review-only PR. Choose phase boundaries
by their exit criteria.

**Milestones** are tracking issues (label `tracking`): #79 M1 — Play experience, #80 M2 — Backlog,
or a new one whose body states the goal and scope (no Plan ID line) and which closes with its
last sub-issue. An owner request that arrives as a tracking issue is that milestone.

**Suggested phase order** (adapt to the request): responsiveness and wiring fixes → contracts
(`pin_core` CRs, new schemas) → rendering capabilities → the machine (scene, cameras, parts,
cabinet, art) → tables → automated gates → cohesive gate review → acceptance material → backlog.

## 3. Check the breakdown

1. Every part of the request is covered: list each thing the request asks for in the scratch
   breakdown and map it to the unit (or units) whose Requirements and Acceptance criteria deliver
   it. A part left out on purpose is a planning decision stated in the tracking issue comment.
2. Every unit's Requirements and Acceptance criteria are self-contained: an agent reading only
   the issue (and the issues it depends on) knows what to build and how it is checked.
3. The dependency graph is acyclic and every dependency comes earlier in plan order.
4. Owned paths of units that can run at the same time do not overlap.
5. Every contract in PROCESS.md P3 that a unit changes or adds has an owning unit that comes
   before its first consumer.

## 4. Create the issues

0. List the existing `work-unit` issues, open and closed (label search, explicit paging), and
   match each drafted unit to one by its `Plan ID`. Leave unaffected units alone. Immediately
   before changing scope, dependencies, acceptance criteria or owned paths, or dropping a unit,
   re-read its state, status, labels, linked PRs and all pages of claim comments. Apply
   `work-issue` §1 step 4 to identify the governing claim. Preserve any `status:blocked-failure`
   hold (P7).
   - An open unit is active if it has a live governing claim (even at Todo), status In progress
     or In review, or an open linked PR. Coordinate through the governing session. It rechecks
     dependencies and path reservations (`work-issue` §1 steps 2 and 4.3), updates the open
     issue with an explanatory comment, reissues affected executor and verifier briefs and
     verifies the revised scope under P5 before completion. If coordination is unavailable,
     leave the active unit intact and plan a follow-up for the new work as below.
   - Correct an inactive open unit in place (`issue_write`, method `update`, body and labels),
     commenting what changed and why. Close dropped units as "not planned" (`issue_write`,
     `state_reason` `not_planned`) with a comment naming what replaced them.
   - Never edit a closed unit to carry new work. For completed units and the follow-ups
     above, create a new unit that references and depends on the original. Create only unmatched
     units, including these follow-ups, with the next free `KP-NNN` numbers.
1. Ensure every label and tracking issue exists before the first unit that uses it is created
   (a missing label the session cannot create is a `human` issue labelled `p8:setting`).
2. Open the new issues in plan order (`issue_write`, method `create`), so every "Depends on" entry
   names an existing issue number. Pace the calls (about one per second) to stay under GitHub's
   content-creation limits. Attach each one to its tracking issue (`sub_issue_write`, method
   `add`, with the new issue's numeric `id`, not its number).
3. The body's "Depends on" list is the only dependency record (no "blocked by" links). Give a
   unit status Todo only when every dependency is complete under the merged-PR rule (PROCESS.md P6
   routine step 3, `work-issue` §1 step 2); give the rest status Backlog. Set it in the create
   call (`status` in `gh api -X POST repos/donfuldauer/kilohertz-pinball/issues`) or right after
   it with `python3 scripts/issue_status.py <n> <Todo|Backlog> --if none`. An open dependency, or
   one closed as not planned without a qualifying replacement, is not complete.
4. Re-read the created issues against §3. Apply step 0 again before correcting any gap.
5. Nothing is committed for the plan itself. Then: "Start work on issue X" (`work-issue`) or
   `run-plan`.
