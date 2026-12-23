---
name: run-plan
description: "The Orchestrator's loop over the Kilohertz Pinball plan's GitHub issues: finds every ready work-unit issue (all dependencies merged), works each one with the work-issue skill (in parallel where owned paths do not overlap), drives PRs to merge, runs phase gates, and records each gate on its review PR. Use to start or resume unattended work across many issues (/run-plan, optionally with a tracking issue or phase)."
---

# run-plan

You are the **Orchestrator** (PROCESS.md P5). You route, spawn, open PRs, merge and record (PR
descriptions, issue comments, gate review PR comments). You write no product code and review no
code.

Repository: `donfuldauer/kilohertz-pinball`. GitHub through MCP tools (with `gh api -X GET
search/issues` paged explicitly for label and status searches, and `scripts/issue_status.py` for
issue statuses, PROCESS.md P1 "Statuses") or through the `gh` CLI when MCP tools are not
configured (PROCESS.md P1 "Working with GitHub"). If there are no `work-unit` issues, stop and use
the `plan-from-request` skill instead.

## 0. Resume

1. `git fetch origin` and check out the latest `main`.
2. Read the open `work-unit` issues' phases, dependencies and latest comments (attempt and
   failure history), the gate review closing comments to find the last reviewed head (PROCESS.md
   P6 "Review PR" step 1), and the `human` issues closed since the last run
   (actions a person has completed).
3. List open PRs you created (`list_pull_requests` or `gh pr list`). Drive each issue PR to
   merge (step 4) and review PR to unmerged close-out (P6) before new work on the same paths
   starts, except the PR of an issue labelled
   `status:blocked-failure`: it waits for a person and reserves no paths (§1).
4. Set `FABLE_ALLOWANCE` (Claude Code) or T3 availability (Gemini / Antigravity) for this session's
   classifier calls (PROCESS.md P4): `insufficient` if the session reports a current rate limit,
   throttling or fallback at T3; otherwise `unknown`. Re-check it before any call that could route
   T3. In Claude Code, it is `sufficient` only when the session can read the account's usage
   limits and they leave enough Fable allowance; unknown means no Fable, and the run never asks
   the owner or waits. On Gemini / Antigravity, it is `sufficient` when the active plan and quota support
   T3 and no rate limit, throttling or fallback is reported.

## 1. Pick ready work

Nightly and manual full CI on `main` is advisory throughout this loop (PROCESS.md P6).
No result or missing run changes selection, claims, reservations, ordering, merges or gates.
Never pause work, retry jobs, dispatch a run or create or claim a fix issue on that basis.

The units of work are GitHub issues. An issue is **ready** when it is open, at status Todo,
every issue in its "Depends on" list is satisfied (closed as completed by a merged PR, or
explicitly replaced as `work-issue` §1 step 2 describes; GitHub can move an issue to Todo by
assignment, so the status alone is not proof and `work-issue` re-checks the list), it is not
labelled `status:blocked-failure`, and no open PR of a non-blocked issue owns any of its
paths. List the Todo issues with
`python3 scripts/issue_status.py list Todo --label work-unit` or
`gh api -X GET search/issues -f q='repo:donfuldauer/kilohertz-pinball is:issue is:open label:work-unit status:Todo' -F per_page=100 -F page=<N>`,
paging explicitly with N = 1, 2, … until a page returns fewer than 100 items (do not use
`gh api --paginate`: this environment's proxy blocks it because it follows numeric-ID links).
Take them in plan order (ascending `KP-NNN` plan ID). If an argument named a tracking issue
(#79, #80) or a phase, restrict to its sub-issues or its `phase:` label.

Reserve the owned paths (each issue's "Owned paths" section) of every active issue, meaning one
at status In progress or In review, with an open PR, or that has a governing claim (`work-issue`
§1 step 4), until it merges or is marked blocked. Issues labelled `status:blocked-failure` or at
status Backlog reserve nothing. Overlapping claims are settled by `work-issue` §1 step 4.3.
Go through the candidates in plan order (ascending `KP-NNN`). Start a candidate if its owned paths overlap no
reservation, and reserve its paths before considering the next candidate (so of two overlapping
ready issues the earlier one starts). Run up to four at once: the agent environment (4 cores,
15 GB RAM) is sized for four units of work with the cargo settings of `docs/DEVELOPMENT.md`
"Agent environment"; start fewer only when free disk space is short (the same section).

## 2. Per issue

Run the `work-issue` skill for it, from §1 (dependency check and claim) to §7 (merge and
unblock). Each issue works in its own git worktree (`../kilohertz-issue-<N>`), so parallel
issues never share a working tree. Keep going with other ready issues while a PR waits for its
checks or gate review. Require successful current-head `pr-checks` (`fmt` and `citation-guard`),
other required checks and applicable PR workflows, branch currency where required and an exact-head
`work-verifier` pass (P6 routine step 3).
Run one gate review at a time. A second gate waits until the first closes out. Apply P6 "Gate
issue" ordering within each phase or tracking issue. Wait for open non-draft PRs of issues
with lower `KP-NNN` numbers except direct and transitive dependents. A prerequisite takes the lowest such dependent's number
so it can merge ahead of intervening PRs. Review fix issues keep P6's exception for their open
gate. A `status:blocked-failure` issue never holds a PR waiting. A blocked core issue still counts
for gate detection, while issues skipped under P7 item 4 do not. Recheck the gate test and
ordering immediately before each merge.

## 3. Discovered work

Deferred findings, requests outside owned paths and gaps found on the way become new `work-unit`
issues with their dependencies, labels and tracking issue (sub-issue of #79 when M1 needs them,
else #80); nothing is added to the repository for them. A judgement call made on the way is a
decision (R8) in the PR description and an issue comment. Only an action a person must carry out
(PROCESS.md P8) becomes a `human` issue labelled `p8:<kind>`.

## 4. After each merge

Apply `work-issue` §7 step 3's missed-gate backstop and conditional unblocking, then return to §1.

## 5. Phase gate

The phase's last open issue (an optional `status:blocked-failure` issue that P7 item 4 skips does
not count; a review fix issue of an open gate review never is a gate issue, PROCESS.md P6 "Gate
issue") is its gate issue: `work-issue` §6 runs its CodeRabbit gate review (cumulative since
the last reviewed head under P6 "Review PR" step 1) before it merges, and the same review closes the
milestone when it is also the tracking issue's last open sub-issue. Keep the issue PR and one
cumulative review-only PR intact regardless of size. Fix blockers under P6 step 4. A genuinely
distinct prerequisite must merge first. A whole-diff size or file-count refusal invokes P6
step 5 unless superseded by an actual review of this head. Never split or force resubmission.

When every issue with a phase's `phase:` label is complete under the merged-PR rule (closed by a
merged PR, checked via `issue_read` `closed_by_pull_requests` and `pull_request_read` with the gh search fallback in `work-issue` §1 step 2, or replaced as `work-issue` §1 step 2 describes; or optional and blocked under P7),
confirm the P5 phase gate on `main`. Require stable replay hashes, passing earlier phases' tests,
no tick-time regression over 10 % against the previous phase gate (method in
`docs/DEVELOPMENT.md`), any automated gate the phase owns (A1, A2, A3) and applicable milestone
exit criteria. First require the P6 step 6 outcome on the exact issue or missed-gate candidate,
including its PR checks, verifier pass, automated gates, milestone criteria, dispositions,
resolved threads and no open blocker. The single backstop review PR closes unmerged.
Only step 5 unavailability permits `Gate <gate> closed: unreviewed (<reason>)`, with no reviewed
SHA and no change to the last reviewed base. Reviewed gates retain
`Gate <gate> closed: reviewed <reviewed head sha>`. The round-eight `capped` rule is separate.
Post the phase result with commit SHA and applicable evidence in a separate review PR comment.
Leave the closing line intact. No tag, full matrix, dispatch or CI run link is required.
Independently established phase failures become issues against the owning area under P5.
An advisory run alone never triggers this. Never pause for a person.

## 6. When to stop

Stop when no issue is ready, no open issue is at status In progress or In review, and no PR is
open, or when every
remaining issue is blocked. End with a short account: phases completed, PRs merged, blocked
issues and why, `[Fable wanted]` / `[T3 wanted]` notes from the merged PRs' descriptions, the
state of Gates A1, A2 and A3, and the open `human` issues a person should look at first. If M1
(#79) is complete, say that final human acceptance (the open `p8:hardware` and `p8:assets`
`human` issues, PROCESS.md P8) can be repeated.
