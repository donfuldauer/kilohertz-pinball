---
name: pr-watch
description: "Gemini / Antigravity PR watch-and-fix workflow (standing in for Claude Code's subscribe_pr_activity / auto-fix): schedules non-blocking check-ins on an open PR, inspects CI (every PR) and, on phase/milestone gate review PRs only, CodeRabbit reviews via gh, addresses every finding (fix, verify, reply with evidence, resolve conversations yourself), requests @coderabbitai review or @coderabbitai approve when needed, and runs to completion until PR checks are green and the applicable gate conditions hold (docs/PROCESS.md P6)."
---

# pr-watch (Gemini / Antigravity)

This skill is the **Gemini / Antigravity** equivalent of Claude Code's PR auto-fix /
`subscribe_pr_activity` workflow (`docs/PROCESS.md` P6). Because Antigravity does not have a
built-in GitHub-webhook PR subscription, `pr-watch` drives an open pull request to **green CI checks**
(and, for a phase or milestone gate, the applicable P6 review outcome) through
bounded, non-blocking check-ins, resolving every review thread itself once justified. Routine
unit-of-work PRs get no CodeRabbit review (`docs/PROCESS.md` P6).

Repository: `donfuldauer/kilohertz-pinball`. Use the official `gh` CLI (or GitHub MCP tools if
configured; `docs/PROCESS.md` P1). Never sleep-poll in a foreground loop.

## Inputs

- Pull request number `<P>` (if omitted, detect the open PR for the current branch with
  `gh pr view --json number,url,headRefName,headRefOid`). A split missed gate has no `<P>`; it is
  watched from any of its area PRs (§1).
- Determine the action up front. `work-issue` §7 merges when all P6 conditions hold or closes
  out a missed gate. Standalone runs stop and report unless a merge or missed-gate close-out
  was requested. A merge only ever applies to a
  `<P>` whose base is `main` (`gh pr view <P> --json baseRefName` is `main`); a review-only PR
  (base `review-base/<gate>`: a step-2 gate review PR, a `review/<gate>-missed` backstop PR, or an
  area PR) is never merged by `pr-watch`, whatever was requested (§2).

## 1. Inspect the PR state

Run a fresh read of the PR head, labels, checks, reviews, issue comments, and **all** review
threads:

1. **PR metadata, labels, checks and reviews:**
   ```sh
   gh pr view <P> --json number,url,state,baseRefName,headRefName,headRefOid,labels,reviewDecision,statusCheckRollup,reviews,comments
   ```
   Determine whether CodeRabbit review is required (`docs/PROCESS.md` P6 "Gate reviews"; retired
   `review:skip` / `review:sanity` / `review:full` labels are ignored):
   - **Gate:** `<P>` is a gate review PR (its base branch starts with `review-base/`), or `<P>`
     closes a gate issue (labelled `review:gate`, or the last open `work-unit` issue of its
     `phase:*` label or of its tracking issue; a review fix issue of an open gate review never is,
     P6 "Gate issue"). Watch the gate issue's PR **and** every review PR of
     the gate together. The review PRs of the gate are the step-2 review PR (head branch = the
     issue PR's head branch) or, when the review was split (P6 "Review PR" step 3), each open area
     PR (base `review-base/<gate>`, head `review/<gate>-<area>`; list them with
     `gh pr list --base review-base/<gate> --state open --json number,headRefName,headRefOid,body`;
     the oversized review PR they replaced is closed and no longer counts). If the watcher was
     started on any review PR of the gate (the step-2 review PR or an area PR), first resolve the
     gate issue PR (the open PR into `main` whose head branch is the gate branch: for the step-2
     review PR, its own head branch, via
     `gh pr list --base main --head <headRefName> --state open`; for an area PR, the PR named in
     the area PR's body) and treat it as `<P>` from here on, so `<P>` is always the gate issue PR
     and its `headRefOid` is the gate head. If no such open PR exists (the step-2 review PR's head
     is `review/<gate>-missed`, or the PR an area PR's body names is merged or is a
     `review/<gate>-missed` PR), the gate was missed: use the missed-gate rules below. CI is read
     from `<P>`'s shared head commit (`headRefOid`); CodeRabbit findings, threads and approval are
     read from each review PR (`<R>` below, in turn; for a non-gate PR, `<R>` is `<P>`), and,
     on a gate, always also from the gate issue PR `<P>`'s own review threads and review bodies, all
     accounted for before completion is reported. **The current
     head of a review PR:** for the step-2 review PR it is `<P>`'s `headRefOid`; for an area PR it
     is the area PR's own `headRefOid`, and it counts only while the gate-head SHA the area PR
     records as built-from (its description or its latest rebuild comment) equals `<P>`'s
     `headRefOid`; otherwise the area PR is stale (rebuild it as `work-issue` §6 step 2 says, then
     ask for review). Pin the candidate at `<P>`'s current head for every outcome (P6 "Review PR"
     step 6). A new head needs a new review round.
     If the gate review PR is not open yet, open it as `work-issue` §6 describes.
     - **Missed-gate backstop review** (P6 "Gate issue" (3)): when the review PR has head branch
       `review/<gate>-missed` (base `review-base/<gate>`), its gate issue's PR already merged, so
       no open gate issue PR exists and the resolution above does not apply. `<P>` is the backstop
       review PR itself; CI and the current head are read from its own `headRefOid` (the merge
       commit on `main` it was pushed at, plus any later merges of `main` into it). Its CodeRabbit
       findings, threads and approval are read from it as `<R>`. Fixes land on `main` through
       ordinary PRs (watched as routine PRs) that are then merged into the review branch; push
       nothing to the review branch otherwise (§3.A step 3). Each closes a review fix issue,
       which is not a gate issue and does not wait for this review (P6 "Gate issue", "Review fix
       issues"). The backstop head is the candidate, never a later `main` tip. Apply §2 and
       P6 "Review PR" step 6 ("Missed gate") to close unmerged. Record a phase-gate result
       only after close-out and the P5 checks on `main`.
       **Split missed gate** (P6 "Review PR" step 3): when the backstop review was split into area
       PRs (heads `review/<gate>-<area>`, base `review-base/<gate>`), there is no gate issue PR
       and no single review PR, so there is no `<P>`. Its role is taken by the gate head: the
       `main` commit the backstop was cut at plus any later merges of `main`, read from the
       common built-from SHA the area PRs record (description or latest rebuild comment).
       Check it against the `main` commit last brought into the backstop. Missing or conflicting
       records block completion until stale areas are rebuilt. Wherever this skill reads `<P>`'s
       `headRefOid`, use the gate-head SHA; wherever it reads `<P>` itself, read each area PR
       `<R>` instead with
       `gh pr view <R> --json number,url,state,baseRefName,headRefName,headRefOid,labels,reviewDecision,statusCheckRollup,reviews,comments`.
       Read the gate-head CI from the commit, paging explicitly (P1):
       ```sh
       gh api -X GET "repos/donfuldauer/kilohertz-pinball/commits/<gate-head-sha>/check-runs" -F per_page=100 -F page=<n>
       gh api -X GET "repos/donfuldauer/kilohertz-pinball/commits/<gate-head-sha>/status" -F per_page=100 -F page=<n>
       ```
       (or `gh run list --commit <gate-head-sha> --json name,status,conclusion,workflowName`);
       §2 item 1 applies to these check runs (`status`, `conclusion`) and commit statuses
       (`state`) in place of `statusCheckRollup` (the REST values are lowercase: `completed`,
       `success`, `skipped`). If no completed `ci` run exists on the gate
       head (in a burst of merges to `main`, `ci.yml` concurrency skips intermediate commits),
       point `review/<gate>-missed` at the gate head and dispatch one
       (`gh workflow run ci.yml --ref review/<gate>-missed`). Every open area PR is a review PR
       `<R>`: read the findings, threads and approval of each in turn, and watch them all. An area
       PR counts only while its built-from SHA equals the gate head, otherwise it is stale and is
       rebuilt (`work-issue` §6 step 2). Apply §2 item 2 to each area's own head. Fixes still land
       through ordinary PRs to `main` (§3.A step 3), after which the area PRs are rebuilt from the
       new gate head. The
       gate-issue-PR flow above stays unchanged for every gate that has an open issue PR.
   - **Routine:** anything else. No CodeRabbit review is required or requested; findings are
     handled whenever any review or review comment exists, from any author.
2. **All review threads and comments of `<R>` (paginated via GraphQL so no thread or comment is
   missed; skip only on a routine PR whose step 1 data shows no review and no review comment from
   any author (`reviews` and `comments` both empty); on a gate, `<R>` is the review PR, and
   each review PR of the gate is read in turn; on a routine PR, `<R>` is `<P>`):**
   ```sh
   gh api graphql \
     -F owner=donfuldauer -F name=kilohertz-pinball -F pr=<R> -F after=null \
     -f query='
       query($owner: String!, $name: String!, $pr: Int!, $after: String) {
         repository(owner: $owner, name: $name) {
           pullRequest(number: $pr) {
             reviewThreads(first: 100, after: $after) {
               pageInfo { hasNextPage endCursor }
               nodes {
                 id isResolved path line
                 comments(first: 100) {
                   pageInfo { hasNextPage endCursor }
                   nodes { databaseId author { login } url body }
                 }
               }
             }
           }
         }
       }'
   ```
   Repeat with `-F after="<endCursor>"` while `reviewThreads.pageInfo.hasNextPage` is `true`.

   For any thread whose `comments.pageInfo.hasNextPage` is `true`, paginate its remaining comments
   before evaluating disposition:
   ```sh
   gh api graphql \
     -F threadId="<thread_id>" -F commentAfter="<endCursor>" \
     -f query='
       query($threadId: ID!, $commentAfter: String) {
         node(id: $threadId) {
           ... on PullRequestReviewThread {
             comments(first: 100, after: $commentAfter) {
               pageInfo { hasNextPage endCursor }
               nodes { databaseId author { login } url body }
             }
           }
         }
       }'
   ```
   Repeat with `-F commentAfter="<endCursor>"` while `comments.pageInfo.hasNextPage` is `true`.
3. Also inspect `reviews[].body` of `<R>` for additional / nitpick / outside-diff comments that do
   not have an inline thread, and its `comments` for CodeRabbit's summary and pre-merge check
   warnings (on a gate, `gh pr view <R> --json reviews,comments` for each review PR; on a routine
   PR, step 1's output).

## 2. Check completion

On every read, evaluate §3.B's availability rules for each current head **before** testing pending checks
or verification. You are **done** when all applicable conditions hold on the candidate `headRefOid`:

1. **CI green:** every required check (specifically the required `pr-checks` `CheckRun` aggregator
   and any other required check) is **present** in `statusCheckRollup` on `headRefOid` and passes
   for its entry type (`status == "COMPLETED"` and `conclusion == "SUCCESS"` for `CheckRun` entries;
   `state == "SUCCESS"` for `StatusContext` entries; an empty or incomplete `statusCheckRollup`
   never satisfies this check), and every other entry in `statusCheckRollup` passes by the same
   entry-type rules:
   - for `CheckRun` entries (excluding path-gated `SKIPPED` runs, such as `spikes`, `release`, or
     `rules-wasm` when skipped by path filters), `status == "COMPLETED"` and
     `conclusion == "SUCCESS"`;
   - for `StatusContext` entries, `state == "SUCCESS"`.

   Only exclude the nonrequired CodeRabbit review signal for a head found unavailable under
   §3.B. Never exclude a required check or an actual workflow on that account.
2. **Gate review outcome.** For a reviewed gate, require `coderabbitai`'s effective `APPROVED`
   review on each review PR's own current head (§1), without a superseding
   `CHANGES_REQUESTED` or `DISMISSED` review (a subsequent `COMMENTED` review does not retract an
   existing approval). Only §3.B unavailability waives approval for that review and makes the
   gate `unreviewed`. Other areas still follow their own review rules. The P6 round-eight
   `capped` rule is separate. On a routine PR this item is satisfied automatically.
3. **Every finding accounted for and every thread resolved (when review is required or any review
   comment exists):** every inline review thread has a disposition reply and `isResolved == true`,
   and every CodeRabbit review-body finding without an inline thread (outside-diff, additional, or
   summary items) has a recorded disposition (`docs/PROCESS.md` P6 "Gate reviews" step 4).
4. **Verification passed.** Require the last `work-verifier` result to be `pass` on the exact
   candidate for every merge, planned missed-gate close-out and fix pushed under §3.A.
   The sole fallback applies when nothing will close and the verifier has not run. In that case,
   for a standalone report-only run that pushes no fixes and does not merge, passing the
   applicable test and conformance suites suffices. For missing verification follow §3.C.
   A failed verifier always blocks and goes to §3.A.

Before **any merge or close-out**, re-read the PR states, bases, branches and head SHAs (§1).
Pin the candidate and require all applicable P6 conditions, including `main`'s latest completed full CI, branch
freshness, candidate CI, verification, automated gates, milestone criteria and no open blocker.
Reject stale area provenance and repeat the checks after any change. For a reviewed gate
capture item 2's approvals before action and record the candidate as reviewed (the common
built-from SHA for split gates). For §3.B unavailability skip the affected approval capture,
name no reviewed head and retain the last reviewed base.

When all applicable conditions hold, follow the original action:
- If invoked from `work-issue`, continue to `work-issue` §7 (step 3 for a missed gate).
- For a planned missed-gate close-out, never merge, even on an explicit request. Check
  `gh pr view <R> --json baseRefName,state` on every review PR (base `review-base/<gate>`).
  In particular, a missed-gate close-out additionally requires a passing `work-verifier` result on the candidate
  head (the common built-from SHA for a split missed gate), and test and conformance suites alone do
  not close a missed gate. Apply P6 "Review PR" step 6 ("Missed gate") to every review PR.
- If invoked standalone, `<P>`'s base is `main`, and the user explicitly asked to merge, confirm
  every `docs/PROCESS.md` P6 merge condition holds on `headRefOid` — including a passing `work-verifier` result for
  `headRefOid` (test or conformance suites alone are not a substitute), dispositions for every
  CodeRabbit review-body finding without an inline thread (if reviewed), `main`'s latest completed full CI
  green, and the branch up to date with `main` where required — and run
  `gh pr merge <P> --merge --match-head-commit <headRefOid>` (do not delete the
  branch; the repository deletes merged branches automatically). For a gate then close the
  review PRs unmerged under P6 step 7.
- Otherwise stop scheduling check-ins and report
  the PR URL (each area PR's, and the gate-head SHA, for a split missed gate), head SHA, routine
  or gate, approval state (gates only), resolved threads, and CI results to the user.

At gate close-out, close every review PR unmerged with first line
`Gate <gate> closed: reviewed <reviewed head sha>` for a reviewed gate or
`Gate <gate> closed: unreviewed (<reason>)` for unavailability. Include the review PR links,
rounds, `capped` when applicable, deferred issues and merge commit (review fix PRs for a
missed gate). Leave `review-base/<gate>` and the `review/<gate>-*` branches in place. Nothing
is committed to record the gate. Once the P5 phase gate on `main` is green, post its result
(commit SHA and CI run) as a separate comment on the review PR.

## 3. Act on findings, failures, missing approval, or missing verification

Handle the PR state in this order:

### A. Unresolved CodeRabbit findings or CI failures (one batch per round)

1. List every new or unresolved finding (inline threads, additional/nitpick items in review
   bodies, failed pre-merge checks, and failed CI jobs).
2. Route and fix under `docs/PROCESS.md` P5 "Batching", P6 "Gate reviews" step 4, and the
   `triage` skill §2 (gate fixes are committed on the shared head branch, so they land in the gate
   issue's PR too; a missed gate has no such branch, step 3):
   - Defer non-blocking refactor and polish findings to a new `work-unit` issue in a later phase
     or milestone; never defer security (R11), verified correctness, R3/R4 or contract defects.
   - Unclear validity or cause → `issue-investigator` first.
   - Obviously small T0/T1 fixes → `triage` fast path.
   - Everything else (complex, cross-module, contract, sim-output, security) → `work-classifier`
     → `task-executor`.
   - Failed pre-merge checks (such as PR description checks) → update the body of the PR that
     reported the check (on a gate, a review PR `<R>`; on a routine PR, `<P>`) with
     `gh pr edit <R> --body ...`.
3. Batch all fix commits locally (on a gate, first post the round's fix briefs' OWNED PATHS as
   one `fix paths: <paths>` comment on the review PR, PROCESS.md P5 unit gate item 8). Record any
   decision the round made in the PR description's Decisions section and as an issue comment
   (R8). Re-run `work-verifier` on that exact commit, whether or not the run will merge, so the verified commit is the PR head
   (`docs/PROCESS.md` P6 routine step 1); if `work-verifier` returns `fail`, fix the failure and
   re-verify before pushing or resolving threads. Once `work-verifier` returns `pass`, push once to
   the PR branch; on a gate, then post `@coderabbitai review` on each review PR so CodeRabbit
   reviews the fix round (auto-review is off).
   **Missed gate** (a `review/<gate>-missed` backstop review PR or a split missed gate's area
   PRs): nothing is pushed to a review-only branch. Commit the round's fixes on a fresh branch
   off `main` under a review fix issue (a `work-unit` issue whose body names the review PR and the
   findings; it is not a gate issue and does not wait for this review, P6 "Gate issue", "Review
   fix issues"), and merge it through an ordinary routine PR, watched as a routine PR: its own
   `work-verifier` pass and routine merge conditions, no CodeRabbit review of its own. Once it
   has merged, update the review branch from `main`
   (`git fetch origin main && git push origin origin/main:refs/heads/review/<gate>-missed`, a
   fast-forward because only `main` commits reach that branch) or, for a split missed gate,
   rebuild every area PR from the new gate head as `work-issue` §6 step 2 says, then post
   `@coderabbitai review` on each review PR. The gate-issue-PR flow above is unchanged.
4. **Reply to every review thread and give every finding a disposition** (reason and evidence
   first: commit SHA + test output, the issue's stated requirement, a PROCESS.md rule or a
   recorded decision (link to the PR description or comment), or a link to a new deferred
   `work-unit` issue or decision comment). Post each reply on the PR that contains the finding: on a
   gate that is the review PR `<R>` the finding came from, or the gate issue PR `<P>` when the
   finding is in `<P>`'s own threads or review body (a missed gate has no gate issue PR); on a
   routine PR, `<P>`. Below, `<F>` is that PR:
   ```sh
   gh api -X POST repos/donfuldauer/kilohertz-pinball/pulls/<F>/comments/<comment_id>/replies \
     -f body="<Fixed / Not a defect / Deferred>: <evidence and commit SHA or link>"
   ```
   Where a finding has no inline thread (e.g., an additional comment in the review body), include
   its disposition in a concise top-level comment on `<F>` (`gh pr comment <F> --body ...`).
5. **Resolve every review thread yourself** once justified (`docs/PROCESS.md` P6 "Gate reviews"
   step 4, D37) — do **not** wait for CodeRabbit to auto-resolve threads and never ask a person to resolve one:
   ```sh
   gh api graphql -f id="<thread_id>" -f query='
     mutation($id: ID!) {
       resolveReviewThread(input: {threadId: $id}) {
         thread { isResolved }
       }
     }'
   ```
   **Never resolve** a thread that reports an unfixed R11 security issue or a verified unfixed
   correctness defect; fix and verify it first.
6. After pushing fixes and resolving threads, return to §1 on the new head SHA. Apply §3.B
   before scheduling a check-in (§4).

### B. Checks or CodeRabbit are still pending or `IN_PROGRESS`

On a gate, apply P6 "Review PR" step 5 to **each** current review PR head (§1) before waiting
or letting a pending, queued or `IN_PROGRESS` signal block §3.C. Use that head's push time,
requests, notices and reviews. Start fresh on a new head.

1. A completed review covering this head supersedes earlier notices. Withheld approval is
   never unavailability. Apply §2 item 2 and §3.E, including the P6 round limit.
2. With no subsequent completed review on this head, a rate, review, usage or plan limit,
   or a paused, skipped or failed review, makes CodeRabbit unavailable immediately. Never
   re-ask after a rate-limit notice.
3. Otherwise, if this head has no completed review, apply §3.D **even while pending**.
   Once 15 minutes have elapsed since push and the one re-ask has been made, no review
   means unavailable, regardless of the pending signal. The re-ask does not restart the clock.

For an unavailable head stop review-only retries and check-ins immediately. Exclude only its
nonrequired reviewer signal as in §2 item 1. Disposition all posted findings under §3.A.
Continue with §2's checks and §3.C for the original merge, close-out or report action. Never bypass
another area's review, required CI, an actual workflow or any other applicable condition.

If a required check is missing, or a CI check or still-available review is pending, queued or
`IN_PROGRESS` with no failure, schedule a bounded check-in (§4). CI runner holds follow P6
independently of review availability.

### C. Verification is missing for `headRefOid`

Once §2 items 1 and 3 hold and §3.B leaves no pending check, obtain any missing §2 item 4
evidence on the candidate, whether or not approval has arrived.

- **Merge, missed-gate close-out or any fix pushed.** Start `work-verifier` on the exact
  candidate `headRefOid` (the common built-from SHA for a split missed gate) even if there
  were no fixes and all suites passed.
- **Standalone report only, with no push, merge or close-out.** If the verifier has not run,
  run any missing test and conformance suites on that candidate.

A failure blocks completion. Route it through §3.A and verify the fix before pushing or
resolving threads. On success re-evaluate §2 and §3 on the same candidate.

### D. CodeRabbit has not reviewed the current head commit (gates only)

Skip routine PRs, unavailable reviews and heads already reviewed. Check the requests already
posted for this review PR and SHA, including §3.A. Use `@coderabbitai full review` initially
on a new review PR and `@coderabbitai review` for a new fix head. At the first check-in after
that request with no completed review, send **one** re-ask, even while pending, only if none
has been sent on this head. Never re-ask after a rate-limit notice.

```sh
gh pr comment <R> --body "@coderabbitai review"
```

Return to §3.B's deadline check before scheduling anything.

### E. All findings resolved, checks green, and verification passed, but CodeRabbit has not approved yet (gates only)

Skip this section on a routine PR. Otherwise, if every finding is accounted for and
every thread is resolved, CI checks on `headRefOid` satisfy §2 item 1, verification has passed
(§2 item 4), CodeRabbit has finished reviewing that review PR's current head (§1) (no pending or `IN_PROGRESS` CodeRabbit
check), and the only remaining blocker is CodeRabbit's `CHANGES_REQUESTED` or withheld automatic
approval:

```sh
gh pr comment <R> --body "@coderabbitai approve"
```

Apply P6 step 6's separate `capped` rule after round 8 if all its conditions hold. Otherwise
schedule the next check-in (§4).

## 4. Schedule the next non-blocking check-in

Never run a tight foreground `while` sleep-poll loop. Apply §3.B before every retry. Bound the
interval by the earliest outstanding 15-minute no-review deadline, even during longer CI legs.
Never schedule a check-in for an unavailable review or wait out a quota reset. Keep checking
independent CI and other outstanding conditions. Choose the mechanism available in your session:

1. **Antigravity App / CLI with the built-in `schedule` tool (`/schedule`):**
   Schedule a one-shot timer (shorten these intervals to meet the deadline above,
   `DurationSeconds: 180` while waiting on CodeRabbit or fast checks;
   `300`–`600` for longer CI legs) whose prompt re-runs `pr-watch` on PR `#<P>` (for a split
   missed gate, on one of its area PRs), then end the turn
   so the conversation stays responsive.
2. **Antigravity remote-agent VM without a `schedule` tool:**
   Launch a **single** bounded asynchronous check-in command in the background via `run_command`
   (`WaitMsBeforeAsync: 500`, `NotificationTimeoutSeconds: 600`) that sleeps once for the check-in
   interval (shorten the example's 150 seconds to meet that deadline) and then prints a single `gh pr view` + review-thread count
   snapshot, and immediately stop calling tools so the runtime wakes you asynchronously when the
   background task finishes:
   ```sh
   sleep 150 && gh pr view <P> --json headRefOid,statusCheckRollup,reviews --jq '{head: .headRefOid, pending_or_failed: [.statusCheckRollup[] | select((.__typename == "StatusContext" and .state != "SUCCESS") or (.__typename != "StatusContext" and (.status != "COMPLETED" or (.conclusion != "SUCCESS" and .conclusion != "SKIPPED")))) | {name: (.name // .context), status: (.status // .state), conclusion}], coderabbit_reviews: [.reviews[] | select(.author.login == "coderabbitai") | {state, submittedAt, commit: .commit.oid}]}'
   ```
   For a split missed gate, print the same snapshot for each area PR `<R>` in place of `<P>`,
   with the gate-head check runs of §1 in place of `statusCheckRollup`.
   When the wakeup notification arrives, go back to §1 and act on the updated state. Repeat until
   §2 holds. A stalled check is never a stop: a job cancelled because no hosted runner was
   acquired is a runner hold (`docs/PROCESS.md` P6 "Merge conditions"; re-run its failed jobs at
   most once an hour and keep checking in), a running job ends at its `timeout-minutes` and is
   then handled as a failure under §3.A, and a CodeRabbit rate limit is handled by §3.B.
3. **Unattended monitoring across sessions (Antigravity App):**
   The owner can configure a persistent `/automation` job that periodically runs `pr-watch` on open
   PRs.
4. **Sessions with no scheduling mechanism:**
   Report the PR URL, head SHA, pending checks, and open findings to the user, then stop and ask
   the user to re-invoke `pr-watch` after the pending checks complete.

## Never

Sleep-poll in a foreground loop; resolve a thread without a disposition reply; resolve an unfixed
R11 security issue or a verified unfixed correctness defect; ask a person to resolve a review
thread; skip, ignore, or weaken a test to get CI green; push directly to `main`; merge a PR whose
base is not `main` (a review-only PR is closed unmerged).
