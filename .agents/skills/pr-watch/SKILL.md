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
  `gh pr view --json number,url,headRefName,headRefOid`). For a missed gate use its single
  backstop review PR.
- Determine the action up front. `work-issue` §7 merges when all P6 conditions hold or closes
  out a missed gate. Standalone runs stop and report unless a merge or missed-gate close-out
  was requested. A merge only ever applies to a
  `<P>` whose base is `main` (`gh pr view <P> --json baseRefName` is `main`); a review-only PR
  (base `review-base/<gate>`, including a `review/<gate>-missed` backstop) always closes unmerged.
- Scheduled nightly and manual full runs on `main` are advisory, including in standalone mode.
  Their status or absence never blocks or changes work, order, merge, gate or phase close-out.
  Do not start or claim a fix, retry, dispatch or schedule check-ins for them.

## 1. Inspect the PR state

Run a fresh read of the PR head, labels, checks, reviews, issue comments, and **all** review
threads:

1. **PR metadata, labels, checks and reviews:**
   ```sh
   gh pr view <P> --json number,url,state,baseRefName,baseRefOid,headRefName,headRefOid,labels,reviewDecision,statusCheckRollup,reviews,comments
   ```
   Determine whether CodeRabbit review is required (`docs/PROCESS.md` P6 "Gate reviews"; retired
   `review:skip` / `review:sanity` / `review:full` labels are ignored):
   - **Gate:** `<P>` is a gate review PR (its base branch starts with `review-base/`), or `<P>`
     closes a gate issue (labelled `review:gate`, or the last open `work-unit` issue of its
     `phase:*` label or of its tracking issue; a review fix issue of an open gate review never is,
     P6 "Gate issue"). For an ordinary gate watch the issue PR `<P>` and its single cumulative review-only
     PR `<R>` together. When starting on `<R>`, find the open issue PR into `main` with the
     same head branch (`gh pr list --base main --head <headRefName> --state open`). When
     starting on `<P>`, find `<R>` with `gh pr list --base review-base/<gate> --head <headRefName> --state open`.
     If the review PR is not open yet, follow `work-issue` §6 and P6's one-gate-at-a-time rule.
     Read both PRs as above. Pin `<P>`'s current `headRefOid` and require `<R>` to share that
     candidate. Check each PR's own applicable checks and account for findings, threads and
     review bodies on both. For a reviewed gate capture CodeRabbit approval on `<R>`. A changed
     head requires a fresh review round.
     - **Missed gate** (P6 "Gate issue" (3)). Only the backstop with head `review/<gate>-missed`
       and base `review-base/<gate>` takes this path. The gate issue PR has merged. Both `<P>`
       and `<R>` denote the backstop PR. Pin its current head, the `main` commit last brought
       into it, never a later `main` tip. Read this PR's own checks, findings, threads and
       approval. Fixes land through routine review fix PRs into `main` (§3.A step 3). They
       neither wait for this review nor start another gate for it (P6 "Review fix issues").
       Close the backstop unmerged under §2 and P6 "Review PR" step 6 ("Missed gate").
   - **Routine:** anything else. No CodeRabbit review is required or requested; findings are
     handled whenever any review or review comment exists, from any author.
2. **All review threads and comments of `<R>` (paginated via GraphQL so no thread or comment is
   missed; skip only on a routine PR whose step 1 data shows no review and no review comment from
   any author (`reviews` and `comments` both empty). For an ordinary gate repeat for `<P>` as
   well as `<R>`. On a routine PR, `<R>` is `<P>`):**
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
   warnings. For an ordinary gate include `<P>` as well as `<R>`.

## 2. Check completion

On every read, evaluate §3.B's availability rules for each current head **before** testing pending checks
or verification. You are **done** when all applicable conditions hold on the candidate `headRefOid`:

1. **PR checks green.** On the current head of each applicable PR require `pr-checks`,
   `fmt`, `citation-guard`, any other required checks and all applicable PR workflows.
   An empty or incomplete `statusCheckRollup` never suffices. Missing, pending, cancelled,
   failed or skipped required checks block. Require `status == "COMPLETED"` and
   `conclusion == "SUCCESS"` for `CheckRun` entries and `state == "SUCCESS"` for
   `StatusContext` entries.

   A rollup can mix PRs and full runs on one SHA, especially on the backstop. Inspect
   the underlying run's event, ref and PR association (for Actions, follow the check's
   details link and inspect `gh api repos/donfuldauer/kilohertz-pinball/actions/runs/<run-id>`).
   Separate `schedule` and `workflow_dispatch` full runs from this PR's `pull_request` checks.
   Full runs neither satisfy nor block those checks. Never discard a required or ambiguous check
   by name or SHA. Resolve ambiguity before declaring success. Ignore only intentionally
   inapplicable nonrequired skipped jobs, such as the full matrix on `pull_request`, and
   the nonrequired CodeRabbit review signal for a head found unavailable under §3.B.
   Unavailability never excuses a required check or applicable PR workflow.
2. **Gate review outcome.** For a reviewed gate, require `coderabbitai`'s effective `APPROVED`
   review on the review PR's current head (§1), without a superseding
   `CHANGES_REQUESTED` or `DISMISSED` review (a subsequent `COMMENTED` review does not retract an
   existing approval). Only §3.B unavailability waives approval for that review and makes the
   gate `unreviewed`. The P6 round-eight `capped` rule is separate. On a routine PR this item
   is satisfied automatically.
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
Pin the candidate and require all applicable P6 conditions including branch currency, current
PR checks, verification, automated gates, milestone criteria and no open blocker. Repeat affected
checks after any change. For a reviewed gate capture item 2's approval before action and record
the candidate as reviewed. For §3.B unavailability skip approval capture, name no reviewed head
and retain the last reviewed base. No full matrix or dispatch on either branch is needed.

When all applicable conditions hold, follow the original action:
- If invoked from `work-issue`, continue to `work-issue` §7 (step 3 for a missed gate).
- For a planned missed-gate close-out, never merge, even on an explicit request.
  Check `gh pr view <R> --json baseRefName,state` (base `review-base/<gate>`).
  In particular, a missed-gate close-out additionally requires a passing `work-verifier` result on the candidate
  head, and test and conformance suites alone do not close a missed gate. Apply P6 "Review PR"
  step 6 ("Missed gate") to the backstop PR.
- If invoked standalone, `<P>`'s base is `main`, and the user explicitly asked to merge, confirm
  every `docs/PROCESS.md` P6 merge condition holds on `headRefOid` — including a passing `work-verifier` result for
  `headRefOid` (test or conformance suites alone are not a substitute), dispositions for every
  CodeRabbit review-body finding without an inline thread (if reviewed) and branch currency
  with `main` where required — and run
  `gh pr merge <P> --merge --match-head-commit <headRefOid>` (do not delete the
  branch; the repository deletes merged branches automatically). For a gate then close the
  review PR unmerged under P6 step 7. After a routine merge apply P6's missed-gate backstop.
- Otherwise stop scheduling check-ins and report the PR URL, head SHA, routine or gate,
  approval state (gates only), resolved threads and PR check results to the user.

At gate close-out, close the review PR unmerged with first line
`Gate <gate> closed: reviewed <reviewed head sha>` for a reviewed gate or
`Gate <gate> closed: unreviewed (<reason>)` for unavailability. Include the review PR link,
rounds, `capped` when applicable, deferred issues and merge commit (review fix PRs for a
missed gate). Leave `review-base/<gate>` and any `review/<gate>-missed` branch in place.
Nothing is committed to record the gate. After merge or missed-gate close-out confirm the P5
phase gate on `main` and post its result separately with commit SHA and applicable evidence
(`run-plan` §5). No full CI run is required.

## 3. Act on findings, failures, missing approval, or missing verification

Handle the PR state in this order:

### A. Unresolved CodeRabbit findings or CI failures (one batch per round)

1. List every new or unresolved finding (inline threads, additional/nitpick items in review
   bodies, failed pre-merge checks and failed PR jobs under §2 item 1).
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
   the PR branch. On a gate, then post `@coderabbitai review` on the review PR so CodeRabbit
   reviews the fix round (auto-review is off).
   **Missed gate.** Never commit fixes on the backstop. Commit the round's fixes on a fresh branch
   off `main` under a review fix issue (a `work-unit` issue whose body names the review PR and the
   findings; it is not a gate issue and does not wait for this review, P6 "Gate issue", "Review
   fix issues"), and merge it through an ordinary routine PR, watched as a routine PR: its own
   `work-verifier` pass and routine merge conditions, no CodeRabbit review of its own. Once it
   has merged, update the review branch from `main`
   (`git fetch origin main && git push origin origin/main:refs/heads/review/<gate>-missed`, a
   fast-forward because only `main` commits reach that branch), then post `@coderabbitai review`
   on the backstop PR. Repeat §2 on the new candidate.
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

On a gate, apply P6 "Review PR" step 5 to the current review PR head (§1) before waiting
or letting a pending, queued or `IN_PROGRESS` signal block §3.C. Use that head's push time,
requests, notices and reviews. Start fresh on a new head.

1. A completed review covering this head supersedes earlier notices. Withheld approval is
   never unavailability. Apply §2 item 2 and §3.E, including the P6 round limit.
2. With no subsequent completed review on this head, an explicit refusal of the whole diff
   because of size or file count, a rate, review, usage or plan limit, or a paused, skipped
   or failed review makes CodeRabbit unavailable immediately. Document the reason. Never
   split the implementation or review PR, force resubmission, work around the limit or treat
   refusal as approval. Never re-ask after a refusal or rate-limit notice.
3. Otherwise, if this head has no completed review, apply §3.D **even while pending**.
   Once 15 minutes have elapsed since push and the one re-ask has been made, no review
   means unavailable, regardless of the pending signal. The re-ask does not restart the clock.

For an unavailable head stop review-only retries and check-ins immediately. Exclude only its
nonrequired reviewer signal as in §2 item 1. Disposition all posted findings under §3.A.
Continue with §2's checks and §3.C for the original merge, close-out or report action. Never bypass
required PR checks, applicable PR workflows or any other applicable condition.

If a required check is missing, or a PR check or still-available review is pending, queued or
`IN_PROGRESS` with no failure, schedule a bounded check-in (§4).

### C. Verification is missing for `headRefOid`

Once §2 items 1 and 3 hold and §3.B leaves no pending check, obtain any missing §2 item 4
evidence on the candidate, whether or not approval has arrived.

- **Merge, missed-gate close-out or any fix pushed.** Start `work-verifier` on the exact
  candidate `headRefOid` even if there were no fixes and all suites passed.
- **Standalone report only, with no push, merge or close-out.** If the verifier has not run,
  run any missing test and conformance suites on that candidate.

A failure blocks completion. Route it through §3.A and verify the fix before pushing or
resolving threads. On success re-evaluate §2 and §3 on the same candidate.

### D. CodeRabbit has not reviewed the current head commit (gates only)

Skip routine PRs, unavailable reviews and heads already reviewed. Check the requests already
posted for this review PR and SHA, including §3.A. Use `@coderabbitai full review` initially
on a new review PR and `@coderabbitai review` for a new fix head. At the first check-in after
that request with no completed review, send **one** re-ask, even while pending, only if none
has been sent on this head. Never re-ask after a refusal or rate-limit notice.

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
Never schedule a check-in for an unavailable review or wait out a quota reset. Keep monitoring
PR checks and other outstanding conditions. Choose the mechanism available in your session:

1. **Antigravity App / CLI with the built-in `schedule` tool (`/schedule`):**
   Schedule a one-shot timer (shorten these intervals to meet the deadline above,
   `DurationSeconds: 180` while waiting on CodeRabbit or fast checks;
   `300`–`600` for longer PR checks) whose prompt re-runs `pr-watch` on PR `#<P>`. End the turn
   so the conversation stays responsive.
2. **Antigravity remote-agent VM without a `schedule` tool:**
   Launch a **single** bounded asynchronous check-in command in the background via `run_command`
   (`WaitMsBeforeAsync: 500`, `NotificationTimeoutSeconds: 600`) that sleeps once for the check-in
   interval (shorten the example's 150 seconds to meet that deadline) and then prints a PR
   snapshot. Immediately stop calling tools so the runtime wakes you when the task finishes.
   ```sh
   sleep 150 && gh pr view <P> --json baseRefName,baseRefOid,headRefName,headRefOid,statusCheckRollup,reviews
   ```
   This snapshot is a wakeup only. Return to §1 for a fresh read, including the review PR
   when applicable. Classify mixed rollups and skipped jobs under §2 item 1 on every read.
   Handle cancelled or timed-out required PR jobs under §3.A and reviewer limits under §3.B.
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
