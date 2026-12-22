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

**Red `main` comes first** (PROCESS.md P6 "Merge conditions", red-`main` ownership). Before
picking, and after each merge, read `main`'s latest completed full CI run (`gh run list --workflow ci --branch main --status
completed --limit 1`). If it is red and there is neither an open PR that fixes or reverts the failing
run nor a fix issue for it with a governing claim (`work-issue` §1 step 4), the fix is the first
issue this loop works: claim the existing fix issue, or create a `work-unit` fix issue for the
failure under PROCESS.md P7 and claim it, and run `work-issue` on it ahead of every other
candidate. Open PRs of other issues wait for it (their claims stay live) and resume once `main`
is green. A **runner hold** is not red: if every non-green job was cancelled before any step ran
because no hosted runner was acquired, re-run the failed jobs (at most hourly) and keep working
(PROCESS.md P6). The fix is exempt from the reservations of every issue that waits on it (an open PR
waiting for `main` to be green, or an issue a session paused to take this fix, PR possibly not
yet open) for the paths they share, and from the ordering wait behind them (`work-issue` §1 step
4.3, red-`main` fix exception, and §2 below).

The units of work are GitHub issues. An issue is **ready** when it is open, at status Todo,
every issue in its "Depends on" list is satisfied (closed as completed by a merged PR, or
explicitly replaced as `work-issue` §1 step 2 describes; GitHub can move an issue to Todo by
assignment, so the status alone is not proof and `work-issue` re-checks the list), it is not
labelled `status:blocked-failure`, and no open PR of a non-blocked issue owns any of its
paths (a red-`main` fix issue ignores, for the paths they share, the PR of an issue that waits
on the red-`main` fix, `work-issue` §1 step 4.3). List the Todo issues with
`python3 scripts/issue_status.py list Todo --label work-unit` or
`gh api -X GET search/issues -f q='repo:donfuldauer/kilohertz-pinball is:issue is:open label:work-unit status:Todo' -F per_page=100 -F page=<N>`,
paging explicitly with N = 1, 2, … until a page returns fewer than 100 items (do not use
`gh api --paginate`: this environment's proxy blocks it because it follows numeric-ID links).
Take them in plan order (ascending `KP-NNN` plan ID). If an argument named a tracking issue
(#79, #80) or a phase, restrict to its sub-issues or its `phase:` label.

Reserve the owned paths (each issue's "Owned paths" section) of every active issue, meaning one
at status In progress or In review, with an open PR, or that has a governing claim (`work-issue`
§1 step 4), until it merges or is marked blocked. Issues labelled `status:blocked-failure` or at
status Backlog reserve nothing. Overlapping claims are settled by `work-issue` §1 step 4.3; a red-`main` fix
issue is exempt from the reservations of issues that wait on the red-`main` fix (PR open and
waiting for `main` to be green, or paused under `work-issue` §1 step 5 for this fix, PR possibly
not yet open), for the shared paths, and those issues keep their claims (its red-`main` fix
exception). Go through the
candidates in plan order (ascending `KP-NNN`): start a candidate if its owned paths overlap no
reservation, and reserve its paths before considering the next candidate (so of two overlapping
ready issues the earlier one starts). Run up to four at once: the agent environment (4 cores,
15 GB RAM) is sized for four units of work with the cargo settings of `docs/DEVELOPMENT.md`
"Agent environment"; start fewer only when free disk space is short (the same section).

## 2. Per issue

Run the `work-issue` skill for it, from §1 (dependency check and claim) to §7 (merge and
unblock). Each issue works in its own git worktree (`../kilohertz-issue-<N>`), so parallel
issues never share a working tree. Keep going with other ready issues while a PR waits for CI
or a gate review. Run at most one gate review at a time (PROCESS.md P6): a second gate issue
waits, with its PR open, until the first gate closes out. Within one phase, a ready PR waits while
a lower-numbered issue of the phase has an open PR (unless that issue depends on the ready PR's
issue, directly or through other issues, as a gate issue waiting for its blocking fix does, in
which case the ready PR takes that issue's lower number and does not wait on the PRs in between, or the ready PR is a red-`main` fix
PR, which never waits on this ordering, PROCESS.md P6 "Merge conditions"; a `status:blocked-failure` issue never holds a PR waiting, P6 "Gate issue"; a blocked core issue still counts as open for gate detection, since P7 item 5 halts its dependents, while an optional one that P7 item 4 skips does not count), and the gate test is re-run immediately
before each merge (PROCESS.md P6 "Gate issue"), so the phase's last issue always gets its gate review.

## 3. Discovered work

Deferred findings, requests outside owned paths and gaps found on the way become new `work-unit`
issues with their dependencies, labels and tracking issue (sub-issue of #79 when M1 needs them,
else #80); nothing is added to the repository for them. A judgement call made on the way is a
decision (R8) in the PR description and an issue comment. Only an action a person must carry out
(PROCESS.md P8) becomes a `human` issue labelled `p8:<kind>`.

## 4. After each merge

Merges make new issues ready (`work-issue` §7 step 3): go back to §1.

## 5. Phase gate

The phase's last open issue (an optional `status:blocked-failure` issue that P7 item 4 skips does
not count; a review fix issue of an open gate review never is a gate issue, PROCESS.md P6 "Gate
issue") is its gate issue: `work-issue` §6 runs its CodeRabbit gate review (cumulative since
the last reviewed head under P6 "Review PR" step 1) before it merges, and the same review closes the
milestone when it is also the tracking issue's last open sub-issue; a blocking finding too large
for the gate branch becomes a new issue the gate issue depends on.

When every issue with a phase's `phase:` label is complete under the merged-PR rule (closed by a
merged PR, checked via `issue_read` `closed_by_pull_requests` and `pull_request_read` with the gh search fallback in `work-issue` §1 step 2, or replaced as `work-issue` §1 step 2 describes; or optional and blocked under P7),
run the phase gate from PROCESS.md P5 on `main`: the full three-OS CI matrix of the gate commit on
`main` (dispatch `ci.yml` if the nightly run predates it), replay hashes, earlier phases' tests,
the tick-time benchmark (method in
`docs/DEVELOPMENT.md`), any automated gate the phase owns (A1, A2, A3) and applicable milestone
exit criteria. Require the P6 step 6 outcome for the issue or missed gate first. Only step 5
unavailability permits `Gate <gate> closed: unreviewed (<reason>)`, with no reviewed SHA and
no change to the last reviewed base. Reviewed gates retain `Gate <gate> closed: reviewed <reviewed head sha>`.
The round-eight `capped` rule is separate. On green, post the phase-gate result (commit SHA
and CI run) in a separate comment on the review PR. Leave the closing line intact. No git tag
(D39). On red, each failure becomes a new issue against the owning area. Never pause for a person.

## 6. When to stop

Stop when no issue is ready, no open issue is at status In progress or In review, and no PR is
open, or when every
remaining issue is blocked. End with a short account: phases completed, PRs merged, blocked
issues and why, `[Fable wanted]` / `[T3 wanted]` notes from the merged PRs' descriptions, the
state of Gates A1, A2 and A3, and the open `human` issues a person should look at first. If M1
(#79) is complete, say that final human acceptance (the open `p8:hardware` and `p8:assets`
`human` issues, PROCESS.md P8) can be repeated.
