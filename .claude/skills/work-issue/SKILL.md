---
name: work-issue
description: "Takes one Kilohertz Pinball GitHub issue from start to merge: checks its dependencies are merged, claims it, branches, routes the work through the work-classifier and agents, verifies, opens a PR that closes the issue, runs the CodeRabbit gate review when the issue completes a phase or milestone, merges, and unblocks dependent issues. Use when the user says 'Start work on issue X', 'work on #X', 'pick up issue X', 'start work on the next ready issue', 'Work on the next issue', or similar. Merging an issue/ branch starts a fresh session for the next issue (§8) when a GitHub-triggered automation is configured."
---

# work-issue

You are the **Orchestrator** (PROCESS.md P5) for exactly one GitHub issue. The issue is the unit
of work and its own spec; the plan is the set of `work-unit` issues (sub-issues of the tracking
issues #79 M1 and #80 M2, or another tracking issue), never a repository file. The issue states
its own requirements, deliverables and acceptance criteria; nothing else holds them. You route,
spawn, commit, open the PR, drive review, merge and record (PR description, issue comments, gate
review PR comments). You write no product code and review no code (R9).

Repository: `donfuldauer/kilohertz-pinball`. In Claude Code (and Gemini / Antigravity sessions with
a GitHub MCP server), use the GitHub MCP tools (`mcp__github__*`) for issues, comments, labels and
pull requests, and use the `gh` CLI for searches that filter by label or status:
`gh api -X GET search/issues -f q='repo:donfuldauer/kilohertz-pinball is:issue label:<label> status:"<status>" …' -F per_page=100 -F page=<N>`,
paged explicitly until a page returns fewer than 100 items (never `--paginate`). In Gemini /
Antigravity sessions without GitHub MCP tools, use the official `gh` CLI (`gh issue`, `gh pr`,
`gh run`, `gh api`) for every GitHub step below, keeping explicit paging on `search/issues` when
`--paginate` is blocked (PROCESS.md P1 "Working with GitHub").

**Statuses.** Where a work unit stands is its GitHub issue status (PROCESS.md P1 "Statuses"):
**Backlog** (a dependency is not merged), **Todo** (every dependency merged), **In progress**
(claimed by a session), **In review** (a PR that closes it is open and ready for review), **Done**
(merged and closed) and **Not planned** (abandoned or cancelled). Read and change it with
`python3 scripts/issue_status.py <n> <status> [--if <status> …]` (set; `--if` makes the write
conditional on the current status, and the script never moves a closed issue),
`python3 scripts/issue_status.py get <n>` and
`python3 scripts/issue_status.py list <status> --label work-unit` (a status search with explicit
paging), in every harness that has `gh`. Without the script, the equivalent is
`gh api -X PATCH repos/donfuldauer/kilohertz-pinball/issues/<n> -f status='<status>'` after reading
the issue's current `status`. GitHub moves an issue to In review itself when a ready PR that closes
it opens, back to In progress when that PR is closed unmerged or turned into a draft, to Done or Not
planned when the issue closes, and from Backlog to Todo when a person is assigned. So **Todo is not
proof that the dependencies are merged**: the "Depends on" check (§1 step 2) stays authoritative.

**Labels (Claude Code).** Scheduled cloud sessions have no GitHub MCP tools, so `issue_write` is
not available there. Every label change below (now only the `status:blocked-failure` hold and
classification labels), adding or removing, is one call to
`python3 scripts/issue_labels.py <n> +<label> … -<label> … [--skip-if <label> …]`. It reads the
current list and writes the whole new one with a single `PUT`, never a `DELETE` (settings deny
`gh api -X DELETE *`). Do not hand-build label `DELETE` or `PUT` calls instead. Where a step below
says `issue_write` or `gh issue edit`, that is the other harnesses' equivalent. If either script is
refused anyway, skip that step, note it in a comment on the issue (and in the PR description once
it is open) and carry on; never retry it another way.

## 1. Load and check the issue

0. **No issue number** ("the next ready issue", "the next issue", "Work on the next issue"):
   - **Finish unblocking first.** A merge starts this session (§8), sometimes before the merging
     session reaches §7 step 3, and a session can end before finishing it. So run §7 step 3's
     sweep, with its exceptions, over every open `work-unit` issue with status Backlog
     (`scripts/issue_status.py list Backlog --label work-unit`, or the status search with explicit
     paging) before choosing. The comment is "Unblocked by #<N> (PR #<P>)"
     (PROCESS.md P6), naming the dependency whose merged PR satisfied it last (a replacement issue
     counts, §1 step 2). If no such issue and PR can be identified (for example the last open
     entry was a "None" condition), change the status without a comment and say so in this
     session's PR description (or its final message if it opens none).
   - **Red `main` comes first.** Read `main`'s latest completed full CI run (`gh run list --workflow ci --branch main
     --status completed --limit 1`). If it is red, apply §1 step 5's check; when it says to take the
     fix, the fix issue is this session's candidate before any other (claim it with step 4).
   - **Resume abandoned work next.** Candidates are open issues with status In progress, open
     issues with status In review that no open PR closes, and your open PRs (a closed issue is
     skipped whatever its status). Neither may belong to an issue labelled `status:blocked-failure`
     or with status Backlog; those wait for a person or for their dependencies. One is abandoned only if it has no governing claim (step 4): no unreleased
     claim comment on it names a live session. Never resume work a live session owns.
   - **Otherwise** list Todo issues as `run-plan` §1 does and take the lowest `KP-NNN` whose
     owned paths overlap no active issue.
   - Claim it with step 4. If the claim loses, pick the next candidate.
   - If none qualifies, tell the user why and stop.
1. Read the issue (`issue_read`, method `get`, or `gh issue view`; `scripts/issue_status.py get
   <n>` for the status): title, body, labels, status, state, sub-issue parent.
   Stop if it is closed, if it is not a work unit (no `Plan ID` line; tracking issues are not work
   units), or if it is labelled `status:blocked-failure`: a person must clear that label before it
   is claimed. If its status is Backlog and its "Depends on" section has no entries at all, a
   person set that hold: stop and say so (§7 step 3). Otherwise run the dependency check of step
   2 whatever the status says (Todo is not proof, see "Statuses"): if the status is Backlog and
   every dependency is satisfied, the status is stale, so move it to Todo
   (`scripts/issue_status.py <n> Todo --if Backlog`) and comment as step 0 says ("Unblocked
   by #<N> (PR #<P>)", or no comment when none can be identified); otherwise stop as step 2 says.
   Without an issue number, exclude this candidate instead and continue with the next one under
   step 0.
2. **Dependencies.** The body's "Depends on" section lists `#numbers`; it is the only dependency
   record. Every one must be **satisfied** under the merged-PR rule (PROCESS.md P6 routine step 3): closed
   as completed, and closed by a merged PR (via MCP: read the blocker with `issue_read`, method
   `get` — `closed_by_pull_requests.references` lists the PRs that closed it — and confirm each
   candidate with `pull_request_read`, method `get`, `merged` true; via `gh` CLI: run
   `gh issue view <n> --json state,stateReason,closedByPullRequestsReferences` — its
   `closedByPullRequestsReferences` array lists the closing PRs — and confirm each with
   `gh pr view <p> --json mergedAt` (`mergedAt` non-null). Fallback for an unlinked PR body that
   uses `Closes #<n>` or `Fixes #<n>`: run
   `gh api -X GET search/issues -f q='repo:donfuldauer/kilohertz-pinball is:pr is:merged base:main in:body "Closes #<n>"' -F per_page=100 -F page=<P>`,
   paged explicitly until a page returns fewer than 100 items, filter to PRs whose body contains a
   whole-number match for `Closes #<n>` (`#<n>` not followed by another digit, e.g. `#12` must not
   match `#123`), and only if no matching PR remains after paging and whole-number filtering run the
   same explicitly paged and whole-number-filtered query for `"Fixes #<n>"`). A blocker closed
   without a merged PR counts
   only if a comment on it names the replacement issue(s) that delivered the work and those
   replacements pass the same test. A "None" entry is satisfied once any condition it states in
   words holds on `origin/main` (for example "once the process migration (docs/PROCESS.md) is on
   `main`": the file exists on `origin/main`). If any is unsatisfied, stop and tell the user which
   ones, and which of them are themselves ready to start. Do not start blocked work. Without an
   issue number, exclude this candidate instead and continue with the next one under step 0
   (abandoned candidates first, then Todo issues).
3. Read the issues it depends on (bodies, and the decision comments on them and on their merged
   PRs), `docs/DEVELOPMENT.md`, and the code the issue's owned paths and deliverables name. The
   issue's Requirements, Deliverables and Acceptance criteria are the whole specification; no
   other document is read for requirements.
4. **Claim, then verify.** This applies whether or not the prompt named the issue. GitHub has
   no atomic lock, so the earliest claim wins, ordered by **comment ID**. Comment IDs are unique
   and increase over time, so there are no ties. A claim posted after yours always has a higher
   ID and can never supersede a claim that has already passed its check: that claim's session
   saw every lower-ID claim when it checked. Because the repository is public, ignore any
   claim-shaped comment from an untrusted account before applying lowest-ID and liveness rules:
   a claim comment is eligible to govern **only** when its GitHub REST `author_association` is
   `OWNER`, `MEMBER`, or `COLLABORATOR` (write/maintain/admin collaborator), or its `user.login`
   matches the authenticated harness account (`gh api user --jq .login`). An issue's **governing
   claim** is the lowest-ID eligible claim comment on it that is not released and names a live
   session: when `get_session` is available **and** resolves the claim's session ID, treat it as
   live if `get_session` reports `working` or `blocked` (and ended otherwise); when `get_session` is
   unavailable (for example in Gemini / Antigravity) **or** cannot resolve the claim's session ID
   (for example when Claude Code inspects a claim posted by a Gemini / Antigravity session), treat
   any unreleased claim from another session by a trusted author as live unless the owner confirms
   it is abandoned. A claim is **released** when its comment has been edited to start with
   `Released:` (MCP tools cannot delete comments, and editing keeps an audit trail). There is no
   time cutoff: status or label changes (including a person moving the issue back to Todo) never
   invalidate a live claim. A claim stops counting only when its session ends or releases it, and a session releases
   its own claim (`update_issue_comment`, body `Released: <reason>`, or
   `gh api -X PATCH repos/donfuldauer/kilohertz-pinball/issues/comments/<id> -f body='Released: <reason>'`)
   whenever it loses (step 4), marks the issue blocked (§4) or finishes (§7). Resuming abandoned
   work writes no separate record: claims from ended sessions are never live, so they cannot
   govern, and the lowest-ID live claim still wins among sessions resuming at the same time.
   Compare governing claims, never an issue's latest claim. This relies on GitHub comment IDs being
   allocated in creation order and listed as soon as they are created: observed behaviour that
   GitHub does not document. If it fails, two sessions can rarely start overlapping work; the P6
   merge conditions often, but not always, surface that as a conflict or a red check.
   1. Post the claim comment (`add_issue_comment` or `gh issue comment`): work has started, with
      the branch name and this session's ID (`get_session` with no argument in Claude Code, or the
      conversation/session ID and UTC timestamp in Gemini / Antigravity). Keep the returned comment
      ID.
   2. Re-read **all** the issue's comments (`issue_read`, method `get_comments`, every page, or
      `gh api -X GET repos/donfuldauer/kilohertz-pinball/issues/<N>/comments -F per_page=100 -F page=<P>`
      paged explicitly with `P = 1, 2, …` until a page returns fewer than 100 items, never relying
      on the default 30-item page), its labels, its status and its state. Filter out claim-shaped comments from
      untrusted authors (requiring `author_association` in `OWNER`, `MEMBER`, `COLLABORATOR`, or
      `user.login` matching `gh api user --jq .login`), and compare only eligible claim IDs after
      the full comment set has been fetched. Your claim loses, and you release it, if the issue is
      now closed, labelled `status:blocked-failure` or at status Backlog, if the governing claim is
      not yours, or (without an issue number) if the issue no longer qualifies as the candidate step
      0 chose it as: a Todo candidate must still be at Todo and must not have been moved to In
      progress by another session; an abandoned candidate must still have no other governing
      claim. With an issue number, tell the user which session owns the issue and stop. Without
      one, return to step 0 and pick the next candidate.
   3. **Path overlap.** A live claim reserves the issue's owned paths from the moment it is
      posted until the issue merges or is marked blocked. After posting yours, check this
      issue's owned paths against every other reservation: open issues with status In progress or
      In review, issues with an open PR, and open issues that have a governing claim. Issues
      labelled `status:blocked-failure` or at status Backlog reserve nothing. If one overlaps,
      compare your claim's ID with that issue's governing claim's ID: the lower ID wins (an In
      progress or In review issue or open PR with no governing claim wins outright, unless your issue also has no
      other governing claim because you are resuming it as abandoned work: then the issue with
      the lower `KP-NNN` plan ID wins, so two abandoned overlapping issues never block each
      other). **Red-`main` fix exception** (PROCESS.md P6 "Merge conditions", red-`main`
      ownership). An issue **waits on the red-`main` fix** when its PR is open and waiting for
      `main` to be green, or when its session paused it under step 5 to take that fix (its claim
      is live; its PR may not be open yet). A claim for a red-`main` fix issue (claimed or
      created under step 5 or under step 0 "Red `main` comes first") does not lose this
      comparison to the claim or reservation of an issue that waits on the red-`main` fix, for
      the paths they share. This includes the session's own paused issue: a fix that needs paths
      of the issue its own session paused proceeds. Every other overlap, including one with an
      issue that has no open PR and was not paused for this fix, or whose PR is not waiting on
      red `main`, is settled by the rule above. The waiting issue keeps its claim: it is not
      released, keeps its status, and its PR, if open, stays open and waiting until the fix
      merges. Right after its claim wins under this exception, the fix session posts one comment
      on the waiting issue, `Red-main fix #<F> holds <shared paths> until it merges (PR #<P>)`
      (PR #<P> once it is open), and notes the same on its own claim comment; it never edits the
      waiting issue's status, labels, body or claim. The waiting session honours that comment on its
      next step 5 or §7 read and when it resumes a paused issue: it pushes nothing that touches
      the shared paths to the issue's branch until the fix PR has merged; after the merge it
      merges `main` into its branch (resolving conflicts on the shared paths by keeping the
      fix's changes unless its own brief requires otherwise), re-runs its checks, and only then
      resumes where it stopped (§2–§7). The reservation of the shared paths returns to the
      waiting issue alone when the fix PR merges or closes, or the fix issue is marked blocked.
      **Re-verify a loss once.** Two sessions can each lose at the same moment: one to the
      plan-ID tie-break against an abandoned issue, the other to the first one's claim before it
      is released. So before releasing a losing claim, wait about 30 seconds, then repeat with
      fresh reads the dependency check of §1 step 2 (every dependency still satisfied), the
      checks of step 4.2 (issue still open, not at Backlog and not labelled
      `status:blocked-failure`, governing claim still yours and, without an issue number, the
      candidate still qualifies) and this overlap check. If all of
      them pass and you now win against every live overlapping claim, continue. Otherwise
      release your claim; if the dependency check failed, act as in §1 step 2 (report the
      unsatisfied dependencies and which of them are ready, or, without an issue number, move on
      to the next candidate), and for any other failure act as in step 4.2. This cannot let two
      overlapping sessions both proceed: a session only proceeds after a check in which its
      claim beats every live overlapping claim, and the lower comment ID always beats the
      higher.
   4. Only after the claim holds, run the §1 step 2 dependency check once more with fresh reads.
      If a dependency is no longer satisfied, release your claim and act as in §1 step 2.
      Otherwise move the status to In progress
      (`scripts/issue_status.py <N> "In progress" --if Todo`; when resuming abandoned work, add
      `"In progress"` and `"In review"` to the `--if` list; an issue with no status yet adds
      `none`). If the script prints `skipped`, another session moved the issue first: release your
      claim and act as in step 4.2. Then re-read the issue once more: if it is now closed,
      labelled `status:blocked-failure` or at status Backlog, put an open issue's status back to
      what it was before your write (`scripts/issue_status.py <N> <previous> --if "In progress"`;
      a Backlog issue is left at Backlog), release your claim and act as in step 4.2. Checking
      after the status change closes the window between the last check and the change; a block
      or close after this point is handled like any other blocked or closed issue. The person who
      clears `status:blocked-failure` leaves the status at what it was, which keeps the issue
      selectable (Todo) or resumable (In progress with no live claim), and the person who reopens
      a closed issue for more work sets its status to Todo when reopening it.
5. **Red `main` (PROCESS.md P6 "Merge conditions", red-`main` ownership).** After the claim
   holds, and again whenever §7 finds `main`'s latest completed full CI red, read `main`'s latest completed full CI run.
   If its only non-green jobs were cancelled before any step ran because no hosted runner was
   acquired, it is a **runner hold**, not red (PROCESS.md P6). Do not file a fix issue and do not
   wait. Re-run the failed jobs (at most once an hour, through `send_later`, never a sleep-poll)
   and carry on, judging each held job by its last `main` full CI run that actually ran it.
   If it is red, check for (i) an open PR that fixes or reverts the failing run, and (ii) a fix
   issue for the failure with a governing claim (step 4's rules). If either exists, continue; your
   PR waits at §7 until `main` is green. If neither exists, take the fix first: claim the existing
   fix issue with step 4, or create a `work-unit` fix issue for the failure under PROCESS.md P7
   (failing run, job and first error in the body; labels, phase and tracking issue as for
   discovered work) and claim it. Work that fix issue through §2–§7 to merge with priority over
   this issue: this issue's claim stays live (do not release it) and its PR waits. Then resume
   this issue where it stopped. The fix never deadlocks against this issue, whether this
   issue's PR is open or not yet opened: its PR is a red-`main` fix PR, exempt from the ordering
   wait (§5 step 2, §7 step 0), and its claim may take paths this issue shares with it, since
   this issue waits on the red-`main` fix (step 4.3, red-`main` fix exception). This issue then
   pushes nothing touching the shared paths until the fix merges, and merges `main` and re-runs
   its checks before it resumes.

## 2. Branch

Each issue gets its own git worktree, so issues running in parallel never share a working tree
(if a sandbox restricts sibling directories and only one issue runs in the VM, use the
single-checkout fallback below). One branch, one PR, one issue.

0. **Select `<branch>`.** Normally `<branch>` is `issue/<N>-<short-slug>`: when GitHub-triggered
   session chaining is enabled, the next session starts only when an `issue/` branch merges (§8).
   If the session's environment can only push to an assigned branch, set `<branch>` to that
   assigned branch, retain its existing local/remote history (never reset it to `origin/main`),
   and note in the PR body that the chain will not continue from this merge: the owner restarts it
   with the scheduled task's "Run now".
1. `git fetch --prune origin`. Look for an existing branch and worktree for the issue:
   - for normal `issue/<N>-<short-slug>` branches, run `git branch -a --list "*issue/<N>-*"` and
     `git worktree list`;
   - for an assigned `<branch>`, check exact local and remote refs with
     `git show-ref --verify --quiet "refs/heads/<branch>"`,
     `git show-ref --verify --quiet "refs/remotes/origin/<branch>"`, and `git worktree list` (so a
     prefix-matching branch such as `<branch>-old` does not match `<branch>`).
2. **Found (a restart, or an existing assigned `<branch>`).** If step 1 discovered an existing
   `issue/<N>-*` branch, set `<branch>` to that discovered branch name before running the commands
   below. Resume it; never reset it to `origin/main`.
   - *Worktree:* reuse the worktree if it exists, otherwise
     `git worktree add ../kilohertz-issue-<N> <branch>` (for a remote-only branch,
     `git worktree add -b <branch> ../kilohertz-issue-<N> origin/<branch>`). In the worktree, if the
     remote branch exists, `git merge --ff-only origin/<branch>`.
   - *Single-checkout fallback:* if the local branch exists, `git checkout <branch>`; for a
     remote-only branch, `git checkout -b <branch> origin/<branch>`. If the remote branch exists,
     `git merge --ff-only origin/<branch>`.
   Read the issue comments and the branch's commits, and continue from the step they show was
   reached.
3. **Not found.**
   - *Worktree:* `git worktree add -B <branch> ../kilohertz-issue-<N> origin/main`.
   - *Single-checkout fallback:* `git checkout -B <branch> origin/main`.
4. Every later step for this issue (agents' working directory, commits, pushes, checks) runs
   inside that worktree (or directly in the checkout for the single-checkout fallback). Cargo
   builds use `CARGO_TARGET_DIR=<repo-root>/target/<N>` (`docs/DEVELOPMENT.md` "Agent
   environment"). If a worktree was created, it is removed in §7.

## 3. Route and execute

1. Set `FABLE_ALLOWANCE` (Claude Code) or T3 availability (Gemini / Antigravity) (PROCESS.md P4):
   `insufficient` if the session reports a current rate limit, throttling or fallback at T3;
   otherwise `unknown`. In Claude Code, it is `sufficient` only when the session can read the
   account's usage limits and they leave enough Fable allowance (unknown means no Fable; never ask
   the owner or wait). On Gemini / Antigravity, it is `sufficient` when the active plan and quota support T3
   and no rate limit, throttling or fallback is reported.
2. Spawn `work-classifier` (via Claude Code's `Agent` tool or Antigravity's `invoke_subagent` /
   `define_subagent`, PROCESS.md P5) with: the full issue body, its number and URL, the full bodies
   of the issues it depends on (read via MCP `issue_read` or `gh issue view`; the classifier does
   not fetch issues itself), the tracking issue, the branch, and `FABLE_ALLOWANCE` / T3
   availability. For a `type:feature` or `type:fix` issue whose deliverables include code, ask for
   **two** briefs: Implementer and Independent Tester (owned paths disjoint). For `type:infra`,
   `type:docs` and `type:content`, ask for one Implementer brief whose TESTS REQUIRED include the
   issue's acceptance tests.
3. If the classifier wanted T3 but the allowance was not `sufficient`, use its T2 brief and put
   the `[Fable wanted]` (Claude Code) or `[T3 wanted]` (Gemini / Antigravity) note in the PR
   description's **Model routing** section. Never ask the owner about allowance or wait for one.
4. Spawn the agents the classifier names with the briefs verbatim and its model tier overrides
   (keeping `inherit` in Antigravity if the harness policy requires it); Implementer and
   Independent Tester in parallel.
5. `requests outside owned paths` or discovered work that this issue cannot absorb become a
   **new `work-unit` issue** (`issue_write`, method `create`, or `gh issue create`; body from
   `.github/ISSUE_TEMPLATE/work-unit.md` with the next free `KP-NNN`, "Depends on" filled in,
   labels like this one, status Backlog when a dependency is open and Todo when none is: `status`
   in the create call (`gh api -X POST repos/donfuldauer/kilohertz-pinball/issues -f status=…`) or
   `scripts/issue_status.py <n> <status> --if none` right after creating it), attached to its tracking issue
   (`sub_issue_write`, method `add`, or `gh api` sub-issues endpoint, with the new issue's numeric
   `id`: #79 when M1 needs it, else #80), and linked from the PR. When this issue cannot merge
   without the new one, add the new issue to this issue's "Depends on" list at once (the §5
   step 2 ordering check reads only those lists, never PR bodies). An action only a person can
   carry out (an executor's "suggested human issue", PROCESS.md P8) becomes a `human` issue
   labelled `p8:<kind>` (search the open ones first; P8), linked from the PR; a judgement call
   never does. No third-party pinball names in any issue.
6. Commit the work (one commit per role or deliverable, subject `<type>(<scope>): <summary> (#<N>)`:
   Conventional Commits type `feat`, `fix`, `docs`, `test`, `refactor`, `perf`, `ci`, `build`,
   `style` or `chore`; scope the crate or area, e.g. `fix(pin_core): … (#<N>)`), unless the brief
   said the executor commits.
   Run `./scripts/install-git-hooks.sh` first (idempotent) so the `commit-msg` hook credits the
   contributor; after committing, `git log -1 --format=%B | grep -iF "Co-authored-by: $(git config
   kilohertz.coauthor)"` must match on every agent-authored commit. Never use `--no-verify`.

## 4. Verify

Collect the executors' reported decisions (Decision / Rationale / Alternatives), suggested
`human` issues and model-routing notes for the PR description (§5 step 3); nothing is written to
a repository file for them.

Spawn `work-verifier` with every brief and report, the branch and the base `origin/main`. On
`fail`: investigator if the cause is unclear, then classifier → Fixer → verify again, under the
P7 failure policy. Three failed attempts plus one tier-up attempt → mark the issue blocked
(add the label `status:blocked-failure` with `scripts/issue_labels.py <N> +status:blocked-failure`,
leave its status where it is, release this session's claim with `Released: blocked-failure`), comment the failure history on the issue (each attempt: tier,
brief summary, verifier or investigator result), and stop.

## 5. Open the PR

1. Check the head is the commit the work-verifier last passed. Push:
   `git -c push.negotiate=true push -u origin <branch>`.
2. Decide whether `#<N>` is a **gate issue** (`docs/PROCESS.md` P6 "Gate reviews"): it carries
   `review:gate`, or it is the only open `work-unit` issue left with its `phase:*` label or among
   its tracking issue's sub-issues (not counting a `status:blocked-failure` issue that P7 item 4
   skips; a blocked core issue still counts). A review fix issue of an open gate review (its body
   names the review PR and the finding) is never a gate issue (P6 "Gate issue", "Review fix
   issues"). Check with the label search (explicit paging) and
   the tracking issue's sub-issues. Re-check just before merging (§7): an issue that was not a
   gate when the PR opened becomes one if every other issue of its phase merged meanwhile. Ordering (P6 "Gate
   issue"): while another open `work-unit` issue of the same phase or tracking issue has an open
   non-draft PR and a lower `KP-NNN` number (other than an issue that depends on `#<N>`, directly
   or through other issues, such as a gate issue waiting for this blocking fix; when `#<N>` is
   such a prerequisite of a lower-numbered issue with an open non-draft PR, it takes the lowest
   such number for this check and does not wait on the PRs numbered in between; a `status:blocked-failure` issue never holds a PR
   waiting, P6 "Gate issue"; a blocked core issue still counts as open for gate detection, since P7 item 5 halts its dependents, while an optional one that P7 item 4 skips does not count), this PR waits instead of merging, and the gate test
   runs again when that PR merges or closes or its issue is marked blocked. A red-`main` fix PR
   (PROCESS.md P6 "Merge conditions", red-`main` ownership) is exempt from this ordering: it never
   waits for another issue's PR on it, even a lower-numbered one that is waiting for `main` to be
   green; the gate test and every other merge condition still apply. Ignore any retired
   `review:skip` / `review:sanity` / `review:full` label or review-mode note on the issue.
3. Create the PR (`create_pull_request`, or `gh pr create --base main --head <branch>`). No
   `review:*` label. The body follows `.github/pull_request_template.md`, starts with
   `Closes #<N>`, says under `## Work item` whether this is a gate issue (and links its gate review
   PR once open) or "routine (no code review)", and fills every section (write "not applicable"
   with a reason rather than leaving one empty): each acceptance criterion with its evidence,
   the **Decisions** section (every reported judgement call, or "none"), new `work-unit` and
   `human` issues, and **Model routing** (T3 use with its P4 evidence, `[Fable wanted]` /
   `[T3 wanted]`, fast-path items). Bot names go in backticks. Then post the Decisions section as
   one comment on issue `#<N>` (or "No decisions."); a decision made in a later fix round is added
   to the PR description and posted on the issue the same way. GitHub moves the issue to In
   review when the ready PR opens; read its status (`scripts/issue_status.py get <N>`) and, if
   GitHub did not, set it (`scripts/issue_status.py <N> "In review" --if "In progress" Todo none`).
4. Watch the PR:
   - **Claude Code:** subscribe to its activity (`subscribe_pr_activity`), and to the gate review
     PR too. If the session cannot subscribe, schedule a check-in with `send_later` (3–5 minutes
     while waiting on CI, about 10 minutes while waiting on CodeRabbit) and end the turn with a
     one-line status; repeat check-ins until the PR merges.
   - **Gemini / Antigravity:** run the `pr-watch` skill (`.agents/skills/pr-watch/SKILL.md`), which
     schedules non-blocking check-ins (`/schedule` or a single async background check-in), handles
     CI failures and, on a gate review PR, CodeRabbit findings, and drives the PR to completion.
   Never sleep-poll in a foreground loop.

## 6. CI and gate review

- **Routine PRs (not a gate issue):** no CodeRabbit review; never request `@coderabbitai review`.
  Handle CI failures through the investigator / classifier / Fixer / `work-verifier` loop, and
  proceed to §7 as soon as CI checks (`pr-checks` + any other PR workflows), `main` CI, and
  `work-verifier` are green. If CodeRabbit posted findings anyway (a person asked it to), account
  for them as below first.
- **Gate issues:** run the gate review of PROCESS.md P6 before merging:
  1. **Base** (PROCESS.md P6 "Review PR" step 1). Fetch all closed `Gate review: …` PRs with
     `gh api -X GET search/issues -f q='repo:donfuldauer/kilohertz-pinball is:pr is:closed in:title "Gate review"' -F per_page=100 -F page=<N>`.
     Page explicitly from 1 until fewer than 100 results (split by creation date at the search
     cap). Filter by title prefix and sort the combined results locally by `closed_at` descending,
     then PR number descending, independent of later updates. Page each PR's comments the same
     way (`gh api -X GET repos/donfuldauer/kilohertz-pinball/issues/<R>/comments -F per_page=100 -F page=<N>`).
     Skip superseded oversized PRs and `Gate <gate> closed: unreviewed (<reason>)` gates.
     Read the first line `Gate <gate> closed: reviewed <sha>` of the newest qualifying closing
     comment. Group split areas by gate and use their common built-from SHA. For a missing
     closing comment require effective CodeRabbit approval on the final review head, or on
     every area's own final head for that common SHA (§7 step 0). Without evidence continue
     to the next older gate. Never use the issue PR's merge commit or an area snapshot. If no
     reviewed head qualifies, use `00f0434` (the `11-contracts` gate, review PR #269). Push
     `review-base/<gate>` at it
     (`git push origin <sha>:refs/heads/review-base/<gate>`), where `<gate>` is the phase label
     without `phase:` (for example `12-rendering`) or the milestone (`M1`). No git tags (D39).
  2. Open the review-only PR: head `<branch>` (this issue's branch), base `review-base/<gate>`,
     title `Gate review: <phase or milestone> (do not merge)` (area PRs use the same title prefix),
     body linking this issue's PR, the issues closed since the base, and the phase or milestone
     exit criteria (the acceptance criteria of the phase's issues and of the tracking issue, and
     the automated gates). Post
     `@coderabbitai full review` on it. If CodeRabbit says the diff is too large, split it into
     area review PRs as P6 "Gate reviews" step 3 describes: rebuild each area PR from the
     current head after every fix push, record the head SHA it was built from in its description
     or a comment, and close the oversized review PR without merging.
  3. Each CodeRabbit round (or push) is one batch, handled with the `triage` skill's §2 procedure
     and PROCESS.md P6:
     - Read with `pull_request_read` (or `gh pr view` / `gh pr checks` / `gh api`): the review
       PR's reviews, review comments and threads, issue comments (CodeRabbit's summary), and the
       head commit's status and check runs.
     - Fixes are committed on `<branch>`, so they land in both PRs; gate-review Fixer briefs may
       own paths outside the issue's owned paths (contracts still change only under R2); post
       each round's fix-brief OWNED PATHS as one comment on the review PR
       (`fix paths: <paths>`) before that round's verifier run, so the owned-path check of every
       verifier run of the gate allows them (P5 unit gate item 8). A
       missed gate has no `<branch>`: its fixes go through review fix issues merged to `main` as
       routine PRs, never to the review branch (P6 "Gate issue", "Review fix issues").
     - Every finding gets exactly one disposition (Fixed / Not a defect / Deferred) recorded as a
       reply (`add_reply_to_pull_request_comment` or `gh api` review-comment reply), reason and
       evidence first. Deferred items become new `work-unit` issues in a later phase or milestone
       (or a decision posted as a comment on the review PR);
       security (R11), verified correctness, R3/R4 and contract defects are never deferred.
     - Resolve with `resolve_review_thread`, GraphQL `resolveReviewThread` via `gh api graphql`,
       or the REST route
       `POST /repos/donfuldauer/kilohertz-pinball/pulls/<R>/ccr/comments/<comment_id>/resolve`.
       Never resolve an unfixed security issue (R11 boundary) or a verified unfixed correctness
       defect.
     - CI failures go through the same loop (investigator if the cause is unclear).
     - **Round limit (P6 step 4):** from round 6 on, fix only blocking findings (R11 security,
       verified correctness, R3/R4, contract mismatches, failing required checks); defer every
       other finding without a fix attempt into one new `work-unit` issue per round, link it from
       each thread reply, and resolve. After round 8, a gate with every thread resolved, no
       blocking finding open and approval still withheld after `@coderabbitai approve` is
       recorded as `capped` in the review PR's closing comment and merges on the other
       conditions (P6 step 6).
     - Do not merge `main` into the gate branch while the review is open unless the PR conflicts
       with `main` or a required check needs it; later work belongs to the next gate.
     - Batch fix commits, push once per round, re-run `work-verifier`, then post
       `@coderabbitai review` on the review PR (`add_issue_comment` or `gh pr comment`); at most
       one re-ask per head if it does not review it.
     - **CodeRabbit unavailable** (P6 step 5). On each current review head, even while pending,
       check for a rate, review, usage or plan limit or paused, skipped or failed review without
       a subsequent completed review, or no review 15 minutes after the push and one re-ask.
       Never re-ask after a rate-limit notice. Do not wait out quota, schedule check-ins for
       an unavailable review or ask a person. Disposition every posted finding, resolve each
       thread when justified and apply §7's `unreviewed` path. Withheld approval on a completed
       review remains subject to the approval and round rules.
     - When CodeRabbit's approval is all that is missing, post `@coderabbitai approve`.
  4. Nothing is committed to record the gate: the round's `fix paths` comments are on the review
     PR, and the closing comment (§7 steps 3–4) records the outcome, rounds and deferred
     issues. The final verifier run is on the candidate itself.

## 7. Merge

Require every P6 merge condition on the candidate head. This includes `pr-checks` and all other
PR checks green, the branch up to date with `main` where required, `main`'s latest completed full CI
green and the last work-verifier result `pass` for that SHA. For a gate, also require the phase's
automated gates and any milestone exit criteria on that SHA, every finding dispositioned, all
threads replied to and resolved where possible, and no open blocker (P6 "Review PR" step 6).
Confirm the P5 phase gate on `main` after merge.

If `main`'s latest completed full CI is red, only a PR that fixes or reverts the failing run may merge
(PROCESS.md P6). When this PR is not that fix, run §1 step 5 now: unless an open fix or revert PR
or a fix issue with a governing claim exists, take the fix issue first and come back to this PR
once `main` is green. When this PR is that fix (a red-`main` fix PR), it skips step 0's ordering
wait; step 0's gate test still applies.

0. Immediately before the merge call, after the last wait for CI, the verifier or CodeRabbit,
   run §5 step 2's gate test and ordering check again. If a lower-numbered issue of the phase
   or tracking issue now has an open non-draft PR (other than one that depends on `#<N>`, directly
   or through other issues; `#<N>` takes the lowest number of such a dependent with an open
   non-draft PR, §5 step 2; a `status:blocked-failure` issue never holds a PR
   waiting, P6 "Gate issue"; a blocked core issue still counts as open for gate detection, since P7 item 5 halts its dependents, while an optional one that P7 item 4 skips does not count), wait;
   if `#<N>` has become a gate issue, run §6's gate review first instead of merging. A red-`main`
   fix PR skips this ordering wait (§5 step 2), even for a lower-numbered PR waiting for `main` to
   be green, but still runs the gate test.
   **Pin the candidate** immediately before merging or closing a missed gate (step 3).
   Recheck base and head branches and SHAs. Use the issue PR's current head, or the backstop
   candidate in step 3. The unsplit review PR must share that head. For a split gate verify
   every current area head's built-from record matches the candidate. Rebuild stale areas and
   repeat the checks on any change. For a reviewed gate capture approval **before** action
   on each applicable review PR `<R>` (`gh pr view <R> --json headRefOid,reviews`). Require an
   effective `coderabbitai` `APPROVED` whose `commit.oid` equals that PR's own `headRefOid`,
   with no superseding `CHANGES_REQUESTED` or `DISMISSED` review. Record the candidate as reviewed, using the common
   built-from SHA for split gates. Only P6 step 5 unavailability skips the affected approval
   capture and makes the gate `unreviewed`. Keep all other checks, including review of other
   areas. Apply the distinct round-eight `capped` rule in §6 separately.
1. Merge with a merge commit: `merge_pull_request` (method `merge`) or
   `gh pr merge <P> --merge --match-head-commit <sha>`, naming the head SHA. Merge only a PR
   whose base is `main` (`gh pr view <P> --json baseRefName` is `main`); a review-only PR (base
   `review-base/<gate>`) is never merged, it is closed as step 4 says.
2. Do not delete the branch or check that it was deleted: the repository deletes merged branches automatically.
3. **Missed-gate backstop** (routine merges): re-read the open `work-unit` issues of `#<N>`'s
   phase label and its tracking issue's open sub-issues, counted as in §5 step 2. If either set is empty
   (the phase's: a phase gate; the tracking issue's: a milestone gate; usually both at once, which
   is one review), a gate was missed (unless a review of that gate G is already open: then the
   backstop does not fire for G, and a review fix issue of that review is never a gate issue; P6
   "Gate issue", "Review fix issues"): open its review now as P6 "Gate issue" (3) describes (`review/<gate>-missed` at the merge commit,
   against `review-base/<gate>`), one gate review at a time. The candidate is the current
   backstop head, or the common built-from SHA for split areas, matching the `main` commit
   last brought into the backstop. Apply step 0's candidate and review checks before close-out.
   Require green candidate CI, the last work-verifier `pass`, automated gates and milestone
   criteria on that SHA, `main`'s latest completed full CI green and all dispositions
   (P6 step 6 "Missed gate").
   Close every review PR **unmerged** with step 4's applicable first line and records, listing
   review fix PRs in place of a merge commit. Keep the review branches and confirm the phase
   on `main` after close-out. Nothing is committed for it.
   Then **unblock dependents.** List the open `work-unit` issues with status Backlog
   (`scripts/issue_status.py list Backlog --label work-unit`, or the status search with explicit
   paging) and re-check each one's "Depends on" list, whether or not it names `#<N>`
   (a dependency on a cancelled issue can be covered by a replacement issue). For each whose
   dependencies are now all satisfied (§1 step 2, replacements included), move its status from
   Backlog to Todo and comment "Unblocked by #<N> (PR #<P>)", naming the dependency whose merged
   PR satisfied it last (`#<N>` itself, a replacement, or another dependency); if none can be
   identified, change the status without a comment, as §1 step 0 says. The status change is one
   conditional `scripts/issue_status.py <n> Todo --if Backlog` call, so a status another session
   or a person changed in the meantime is never overwritten (the script prints `skipped`). Re-read
   the issue's labels (`issue_read`, method `get`, or `gh issue view`) immediately before that
   call; if `status:blocked-failure` is now present, skip the write.
   Exceptions:
   - skip an issue whose status is no longer Backlog: the next session may already have unblocked
     it (§1 step 0);
   - skip one that carries `status:blocked-failure`: a person must clear that hold
     (PROCESS.md P7);
   - leave at Backlog an issue whose "Depends on" section has no entries at all: a person set
     that hold. Conditional entries (a "None" entry that states a condition in words) are
     evaluated with §1 step 2's check and unblock the issue once they hold;
   - do not post an "Unblocked" comment if one is already there.
4. Release this session's claim (`Released: merged in PR #<P>`). The issue closes through
   `Closes #<N>`, and GitHub sets its status to Done; there is nothing to clear. If a closed issue
   still reads In progress or In review, leave it: a closed issue is never moved
   (`scripts/issue_status.py` refuses it).
   For a gate issue, also close every gate review PR without merging, with the closing comment:
   first line `Gate <gate> closed: reviewed <reviewed head sha>` (or
   `Gate <gate> closed: unreviewed (<reason>)`), then the merge commit, the review PR links, the
   rounds, `capped` when it applies, and the deferred issues (P6 "Gate reviews" steps 6 and 7);
   only a reviewed head advances the next gate's base. Leave `review-base/<gate>` and any `review/<gate>-*`
   branches in place (they are inert; never delete a branch). The phase-gate result on `main`
   (commit SHA and CI run) is posted separately on the same review PR (`run-plan` §5). For a
   reviewed gate use the SHA captured in step 0, never the merge commit or an area snapshot.
   For `unreviewed` give the reason and name no reviewed SHA.
5. Remove the issue's worktree from the main checkout (if a worktree was used):
   `git worktree remove ../kilohertz-issue-<N>`.
6. Tell the user: what merged, the PR link, the issues it unblocked, and the next Todo issues
   in plan order.
7. Do nothing to start the next session (§8).

## 8. Next session

In **Claude Code**, a scheduled task with a GitHub trigger on pull requests merged into `main` from
`issue/` branches starts a fresh session with the prompt "Work on the next issue". This session
does nothing to hand off: never call `create_session`, `fire_trigger` or `update_trigger` to chain.
(A coordinator session the owner started for a coordinated run may start child sessions, one per
issue, PROCESS.md P1 "Coordinated runs"; that is not chaining, and a child never starts one.)
A session started by another session asks a person to approve every remote-session tool call, and a
session can neither fire nor edit a task it did not create. The chain runs until no issue is at Todo,
or until a session ends without merging an `issue/` branch; the owner then restarts it with the
task's "Run now". In **Gemini / Antigravity**, there is no native GitHub-merge webhook trigger;
start the next session manually (or use a persistent polling `/automation` job or `/run-plan`). If
no scheduled task exists yet, nothing starts automatically: creating it is a person's action
(PROCESS.md P8, `p8:setting`); if no open `human` issue covers it, file one, and carry on.

## Never

Start a session to chain to the next issue (a coordinator's child sessions, PROCESS.md P1
"Coordinated runs", are allowed); archive a session (a coordinator archiving its own finished
child sessions, PROCESS.md P1 "Coordinated runs", is allowed), delete or interrupt one, or create,
fire, update or delete a scheduled task (PROCESS.md P1 "Unattended sessions"); delete a branch,
local or remote, or rewrite git history (reset, rebase, force-push); start an issue whose dependencies are not
satisfied; push to `main`; merge with a failing required check or an unresolved thread; skip,
ignore or weaken a test; leave a decision for a person (a judgement call is decided, recorded
in the PR description's Decisions section and an issue comment, never filed as a `human` issue
or asked; R8); ask a person to resolve a review thread; wait for, or ask, a person to test
anything by hand or on physical hardware (file it as a `p8:hardware` `human` issue for final
acceptance and carry on, PROCESS.md P8 "Manual and physical testing").
