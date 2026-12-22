# Kilohertz Pinball — Agent Execution Process

This file is the stable operating procedure for every agent that works on Kilohertz Pinball. It
does not change when the plan changes. The **plan** is the set of **GitHub issues** labelled
`work-unit`, grouped as sub-issues of the tracking issues #79 (M1 — Play experience) and #80
(M2 — Backlog): each issue is one unit of work, and it states its own requirements, deliverables,
acceptance criteria, dependencies and owned paths. The plan is never written into the repository,
and no repository file holds requirements, decisions, human-review items or work records: the
issues and pull requests carry them (P1 "Records"). `docs/DEVELOPMENT.md` holds the layout,
commands, gates and contract owners; this file says *how* an issue becomes a merged pull request.

Section numbers below (P1–P8) and rules (R1–R12) are what agents, briefs and replies cite. The
D-numbers in some headings (D3, D28, D34 …) are plain labels kept from the earlier architecture
and process decisions; they point to no document, and this file holds the full text of every
process rule. Where older text (`contracts/CHANGE_REQUESTS.md`, code comments, git history) says
*wave* or *subphase gate*, this process says *phase* and *unit gate*.

---

## P1. Sources of truth

| Source | Role | Who writes it |
|---|---|---|
| GitHub issues (`work-unit`) | **The plan and the requirements.** One issue per reviewable PR. Title `KP-NNN: <title>`; first body line `> **Plan ID:** KP-NNN · **Phase:** … · **Milestone:** … (tracking issue #…) · **Expected tier:** …`; then Summary, **Depends on** (the only dependency record), Requirements (stated in the issue itself), Deliverables, Acceptance criteria, Owned paths, Notes (`.github/ISSUE_TEMPLATE/work-unit.md`). The issue body is the unit's whole specification: nothing is cited from another document, and requirements are not tracked anywhere else. Plan IDs are zero-padded and number the issues in topological plan order. Status: the issue's GitHub status (Backlog, Todo, In progress, In review, Done, Not planned; "Statuses" below), never a label. Labels: `status:blocked-failure` (the P7 hold); `type:feature`, `type:fix`, `type:infra`, `type:docs`, `type:content`; `area:*`; `phase:NN-name`; `tier:T1` / `tier:T2` (expected tier; T3 is never planned); `review:gate` on an issue the plan designates to carry a gate review (P6). The retired per-PR review labels (`review:skip` / `review:sanity` / `review:full`) and any review-mode notes in older issue bodies are ignored. | `plan-from-request`; new issues for discovered work by any Orchestrator, with dependencies filled in. |
| Tracking issues (`tracking`) | The milestones: #79 M1 — Play experience (must be complete before the owner repeats final acceptance) and #80 M2 — Backlog, plus any tracking issue the owner opens for a request. Their sub-issues are the work units. A tracking issue is not a work unit (no Plan ID line) and closes when its last sub-issue closes. "Milestone" in this file and in the skills means a tracking issue. | The owner, or `plan-from-request`. |
| `human` issues (`human` + `p8:<kind>`) | The P8 items: actions only a person can carry out (P8), never decisions. Not work units: no Plan ID line, never in a "Depends on" list, never a blocker. | Any agent files one (P8); a person closes it when done. |
| Pull requests | A routine PR's description records the unit's evidence, its **Decisions** (every judgement call, R8), new issues and model routing (`[Fable wanted]` / `[T3 wanted]` notes, T3 use). A gate review PR records each round's `fix paths` (a comment per round) and, in its closing comment, the gate's reviewed head (or `unreviewed`), rounds, `capped` when it applies and deferred issues. A separate comment records the phase-gate result (P6). | The Orchestrator. |
| `docs/DEVELOPMENT.md` | Toolchain and pins, agent environment, workspace and crate map, exact commands, CI workflows, coverage floors, gate scripts, owned paths, contracts and their owners, cache and fixture paths. | Any unit whose change makes it stale updates it in its own PR. |
| `docs/PROCESS.md` | This file. | The owner, or a PR for an issue the owner filed or asked for. |
| `docs/BRIEF_TEMPLATE.md` | The delegation brief every agent receives. | Changed together with this file or the agent definitions. |
| `contracts/CHANGE_REQUESTS.md` | Requests to change a contract (P3) after its owning unit merged (R2). | Any agent. Append only. |
| `docs/briefs/` | Delegation briefs worth keeping (a phase-wide `COMMON.md`, long briefs). The Wave 5 and 6 briefs stay as history. | Work-classifier output, saved by the Orchestrator. |

The issue is the requirement. When an issue disagrees with the code, another issue or a
contract, the work follows the issue where it can, and the conflict and its resolution are a
decision (R8). When the issue itself is wrong or incomplete, the Orchestrator follows
`plan-from-request` §4 step 0 for open work (a comment explains any change) or, for a closed issue, opens a follow-up
`work-unit` issue. A new file schema or protocol is documented by the unit that owns it, in the
author or protocol documentation its issue names (for example `docs/AUTHORING.md`,
`docs/TELEMETRY_PROTOCOL.md`), in its own PR.

### Records

No repository file holds requirements, judgement calls, human-review items or work records, and
nothing tracks requirements separately. Each record has one home:

- **Requirements, deliverables, acceptance criteria:** the `work-unit` issue.
- **Judgement calls (R8):** the PR description's **Decisions** section (Decision, Rationale,
  Alternatives) and one comment on the issue repeating them.
- **Person-only actions (P8):** a `human` issue labelled `p8:<kind>`.
- **Attempts, failures and blocks:** comments on the issue, and the `status:blocked-failure`
  label for a unit that failed P7.
- **Model routing:** the PR description's **Model routing** section: every T3 use with its P4
  evidence, every `[Fable wanted]` / `[T3 wanted]` note, and the items the fast path routed.
- **Gate reviews:** the gate review PR: one `fix paths: <paths>` comment per fix round, and a
  closing comment naming the reviewed head (or `unreviewed (<reason>)`), the rounds, `capped`
  when it applies, the deferred issues and the merge commit (review fix PRs for a missed gate).
  Record the phase-gate result on `main` separately (P6).
- **Contract changes:** `contracts/CHANGE_REQUESTS.md` (append only; R2).

### Working with GitHub

Claude Code sessions (and Gemini / Antigravity sessions with a GitHub MCP server) use the GitHub
MCP tools (`mcp__github__*`) for issues, comments, labels and pull requests, and use the `gh` CLI
for searches that filter by label or status:
`gh api -X GET search/issues -f q='repo:donfuldauer/kilohertz-pinball is:issue label:<label> status:"<status>" …' -F per_page=100 -F page=<N>`,
paged explicitly until a page returns fewer than 100 items (never `gh api --paginate`: a session
proxy can block the numeric-ID links it follows). Gemini / Antigravity sessions without GitHub MCP
tools use the official `gh` CLI (`gh issue`, `gh pr`, `gh run`, `gh api`) for all GitHub
operations, keeping the same explicit paging for `search/issues` when `--paginate` is blocked. The
same repository conventions apply in both harnesses:

- **Grouping.** A milestone is a parent tracking issue (label `tracking`). A new work unit is
  attached to its tracking issue as a sub-issue (`sub_issue_write`, method `add`, or
  `gh api -X POST repos/donfuldauer/kilohertz-pinball/issues/<tracking>/sub_issues -F sub_issue_id=<id>`,
  with the new issue's numeric `id`, not its number).
- **Dependencies.** The issue body's **Depends on** list is the only dependency record. A
  dependency is satisfied only under the merged-PR rule (P6 routine step 3).
- **Claims.** A session claims an issue with a comment naming its branch and session ID. A claim
  is released by editing that comment (`update_issue_comment` or
  `gh api -X PATCH repos/donfuldauer/kilohertz-pinball/issues/comments/<comment_id> -f body='Released: <reason>'`)
  to `Released: <reason>`; a released claim does not count. Claim ordering is in the `work-issue`
  skill §1 step 4.
- **Statuses.** Where a work unit stands is its GitHub issue status, never a label:
  - **Backlog:** a dependency is not merged yet (or a person holds the issue with an empty
    "Depends on" list);
  - **Todo:** every dependency is merged; the issue can be claimed;
  - **In progress:** a session claimed it;
  - **In review:** a PR that closes it is open and ready for review. GitHub sets this itself when
    the linked PR opens; the session sets it if GitHub did not;
  - **Done:** merged and closed (GitHub sets it when the issue closes as completed);
  - **Not planned:** abandoned or cancelled (GitHub sets it when the issue closes as not planned).

  GitHub also moves statuses itself (issue statuses are a public preview): linking an open, ready
  PR with a closing keyword moves an issue to In review; closing that last ready PR unmerged, or
  turning it into a draft, moves it back to In progress; closing the issue sets Done or Not
  planned; assigning a person moves Backlog to Todo. So **Todo is not proof that the dependencies
  are merged**: the "Depends on" check (merged-PR rule, P6 routine step 3) stays authoritative and
  a claim re-reads it. Statuses are read and changed with
  `python3 scripts/issue_status.py <n> <status> [--if <status> …]` (also `get <n>` and
  `list <status> [--label work-unit]`): it matches names against
  `GET repos/donfuldauer/kilohertz-pinball/planning-statuses` by id at run time (GitHub warns that
  names can change), reads the issue first, never moves a closed issue, makes the write
  conditional with `--if` (a claim is `<n> "In progress" --if Todo`; an unblock is
  `<n> Todo --if Backlog`) and writes with
  `PATCH repos/donfuldauer/kilohertz-pinball/issues/<n>` and `status=<name>`. A search by status
  uses the qualifier `status:"<name>"` (for example `status:Todo`) with the explicit paging above.
  New issues get their status when created (`status` in the create call) or right after, with
  `issue_status.py <n> <status> --if none`.
- **Labels.** In Claude Code, every add or remove goes through
  `python3 scripts/issue_labels.py <n> +<label> … -<label> … [--skip-if <label> …]`: it reads the
  current list and writes the whole new one with a single `PUT`, never a `DELETE`
  (`.claude/settings.json` denies `gh api -X DELETE *`, and the script is allowed explicitly so an
  unattended session is never refused a label change). Do not hand-build `DELETE` or `PUT`
  label calls instead. Other harnesses use `issue_write` (MCP `labels` sets the whole list, so read
  the current list first) or `gh issue edit --add-label ... --remove-label ...`. Progress is not a
  label; the one progress-adjacent label is `status:blocked-failure`, the P7 hold that only a
  person clears: it is added on top of the issue's status, which stays where it was when the hold
  was set. Every label exists before the first issue that uses it is created.

### Unattended sessions

Scheduled-task sessions run with nobody watching, so a permission prompt stalls them until a
person answers. Agents therefore never take an action that prompts: they never delete or interrupt a session, never archive one except as below,
never create, fire, update or delete a scheduled task (`send_later` check-ins and
`subscribe_pr_activity` are fine), never start another session except as below, never delete a branch (local or remote: the repository deletes
merged branches, and stale `review-base/*` and `review/*` branches are inert), and never reset,
rebase, clean, tag, force-push or otherwise rewrite git history (fix forward with new commits and
`git merge`). `.claude/settings.json` denies these outright, so an attempt fails at once instead of
waiting for approval; an agent that hits a denial continues without that step. Routine git
(`add`, `commit`, `fetch`, `merge`, `switch`, `checkout`, `worktree`, a plain `push`) and `gh` are
allowed without a prompt.

**Coordinated runs.** When the owner asks for a coordinated run (for example the
`todo-orchestrator` skill: one child session per Todo issue), the coordinator session the owner
started may create child sessions with `create_session`, one per issue, each working its issue
through `work-issue`. Child sessions never create sessions themselves, and no session creates one
to chain to the next issue after a merge (`work-issue` §8). The coordinator may archive a child
session it created with `archive_session` once that child's work is finished: the child reported
done or escalated, its issue is closed and each PR it opened is merged or closed. It never archives
any other session, and it does not unarchive. Interrupting or deleting a session and every
scheduled-task change stay denied.

## P2. Execution rules (R1–R12)

These apply to every change, by every agent. Briefs inline them in full.

### R1. Module boundaries (D3)
An agent edits only the paths its brief lists as OWNED PATHS (from the issue). Inside a shared
crate each unit owns a module directory; where two units that can run at the same time share a
crate, the earlier one pre-stubs the `mod` declarations. Anything outside the owned paths that
must change is reported as a request, never edited. Appending to `contracts/CHANGE_REQUESTS.md`
and adding new exact pins (P5 unit gate item 8) are allowed for every issue.

### R2. Contract-change protocol (D4)
All cross-crate types live in `pin_core`. A contract (P3) is written freely only by the unit that
owns it, until that unit merges (Subphase 1.1 wrote `pin_core`). Any later change is appended to
`contracts/CHANGE_REQUESTS.md` (next free `CR-NNN`, additive or breaking as defined there) and
lands as a separate contract-only PR (a `Contract: …` issue is such a PR). Additive changes merge
immediately; breaking changes merge only between phases, after the current phase gate and before
the next phase's issues start, with every crate that uses the changed item fixed in the same PR.
While a request is pending, the requesting agent continues with a local workaround that does not
edit the contract. Units are SI inside every contract (D17); files use mm, g and
degrees and are converted at load.

### R3. Determinism (D9)
The gate is same-build determinism: the same binary on the same machine replays any recording to
identical ball state, switch-hit counts and scores, plus the reference-set equality below. To stay
equal across platforms: no fast-math flags, no FMA contraction, no explicit fused or
SIMD-width-dependent float ops in the sim crates (quaternions through `pin_physics::quat_ops`,
`min`/`max` through `pin_core::fmath`), NaNs hashed as one canonical pattern, `libm` for transcendental functions (std transcendentals are a clippy
error in `pin_core`), fixed iteration order everywhere (no iteration over `HashMap` or `HashSet`
where order can affect a result), and a sim-owned seeded PCG for all randomness, recorded in
replays. Table rules logic is integer-only (the scripting parity rule), so Lua and Wasm command
streams compare bit for bit. The `replay-hash` fixture `state_hash` and the seam digests must equal the committed x86_64-linux goldens on aarch64, Windows x86_64 and wasm32 (V8, JavaScriptCore, SpiderMonkey); other cross-OS hashes are reported. A change to
simulation output for every table (P3) re-baselines the replay digests once, in its own PR, and
re-runs Gates A1 and A2.

### R4. No blocking on the sim thread (D5)
No heap allocation, mutex or file I/O in `step_1ms()` in Rust engine code. Tests wrap the tick in
a panicking-allocator guard. Two explicit exemptions: the Lua VM allocates through mlua's capped
counting allocator with logical (LP64) accounting (KHZ 33); and a hot-reload swap tick may allocate
and overrun (developer-only event). In the web build the JS glue is preallocated, and the
allocation guard runs in the Node build of the web module.
The I/O worker is the only thread that touches the filesystem at runtime, and no `String` crosses
into the sim thread (interned `u16` IDs).

### R5. GPU-free core tests (D20)
`pin_core`, `pin_physics`, `pin_input`, `pin_script`, `pin_assets`, `pin_tablegen` and `pin_sim`
pass `cargo test` with no display server and no GPU. Render tests live behind the `gpu-tests`
feature and run in their own CI job (lavapipe on pull requests; lavapipe, WARP and Metal on
`main`). `pin_web`'s host-testable modules are GPU-free too; its wasm tests run in Node.

### R6. Simulated time in tests (D8)
Headless tests never sleep and never assert on wall-clock time. Wall-clock accuracy is a
non-gating benchmark, except where an issue's acceptance criteria state a measurement in the
windowed app, which is made in the windowed harness (presented frames, dropped ticks).

### R7. No test-shaped special cases (D16)
Solver code must not branch on named behaviours ("live catch", "powerball"). Tests assert
emergent results across parameter sweeps.

### R8. The agent decides; never wait on a person (D28)
No decision is left for a person. The agent decides for the good of the game engine, acts and
continues: it never asks, never offers options and never holds work for a person's view. When
evidence is missing, it gathers what it can and decides on what it has. When a brief is
ambiguous, or a judgement call is needed, the agent chooses the option most consistent with the
issue, the existing code and contracts, and the decisions already recorded on the issue and its
earlier PRs; it reports the choice as **Decision**, **Rationale**, **Alternatives**; and it
continues. The Orchestrator copies every reported decision into the PR description's
**Decisions** section and posts it as a comment on the issue (P1 "Records"). An agent's
recommendation on a judgement call is the decision: it is recorded once, is final and needs no
confirmation. Only a later decision recorded the same way (or the repository owner) changes it.
A `human` issue (P8) is only for an action a person must carry out (settings, hardware, assets,
release, legal), never a decision. Consequently: a `[Fable wanted]` / `[T3 wanted]` note goes in
the PR description's **Model routing** section; a CodeRabbit that is rate-limited or never
reviews a gate makes an `unreviewed` gate, noted in the gate review PR's closing comment (P6); a
unit that fails P7 gets the `status:blocked-failure` label and an issue comment with the failure
history; a deferred review finding becomes a new `work-unit` issue or a decision recorded in a
comment on the review PR; an issue that is wrong or incomplete is corrected by an issue edit (open
issue) or a follow-up `work-unit` issue (closed issue), with a comment saying what changed (P1).

### R9. No self-review (D36, D37)
No agent reviews code for style or design, its own or another agent's. The work-verifier checks
objective facts only. Code review is done by CodeRabbit, and only at the completion of a phase or
milestone, on that gate's cumulative review PR (P6 "Gate reviews"); routine unit-of-work PRs are
not code-reviewed. On a gate review the Orchestrator resolves every review thread itself when
justified and never leaves one for a person.

### R10. Tests are evidence, not obstacles
Never delete, skip, `#[ignore]` or weaken a test to get green; fix the code, not the test. A test
that contradicts the brief is corrected to assert exactly what the brief requires (never less),
and the report names the brief clause and the evidence (command and output) that the old
assertion was wrong.

### R11. Untrusted tables stay untrusted (D25)
Table bundles are untrusted downloads. Lua loads only `base` (without `dofile`, `loadfile`,
`load`), `string`, `table`, `math` (with `math.random` routed to the host PCG) and `utf8`; no `io`,
`os`, `debug` or `package`. A memory cap (counted in logical LP64 sizes, with a
real-byte backstop at 2x the cap), a per-callback instruction budget and the per-tick budget
(D45: 200 000 units shared by a tick's callbacks) abort runaway scripts, and an aborted script
drops into a safe tilt state without stalling the tick. Wasm rules run from the load-time
instrumented module (fuel and weighted call-depth counter) on every platform: wasmtime
natively, wasmi on the web. Wasm runs without WASI, with a memory cap, fuel metering as the
per-callback budget (within the per-tick budget) and NaN
canonicalisation; fuel exhaustion drops the script into the same safe state. Zip extraction
rejects absolute paths, `..` components and symlinks, and caps total uncompressed size and
compression ratio; the web adds a 32 MiB `File.size` check before any copy, web `ZipLimits` (64 MiB total, 32 MiB per file, ratio 100, 10 000 entries), no folder bundles and no stored bundles. The vendored Lua patches (`third_party/lua-src/KHZ_PATCHES.md`)
are part of this boundary. Every parser (TOML manifests, zip, glTF extras, UDP packets, replay
files, input profiles, and the audio decoders, including the vendored Ogg Vorbis decoder in
`third_party/lewton`) survives a bounded random-bytes run without panicking. Accepted risks are
recorded in `docs/THREAT_MODEL.md`.

### R12. Evidence for what a player sees and touches (D30, D31)
The v5 gates all ran headless and missed a one-second flipper delay and a view that did not look
like a machine. So:
- **Image tests (D30)**, in this order: (a) analytic assertions on pixels, such as region mean
  colour, luminance ratios, symmetry and energy conservation; (b) a regression snapshot, stored
  only after (a) passes, with per-backend tolerance; (c) the work-verifier's visual checklist,
  walked on rendered images it actually opens, and reported in the PR description. A snapshot is never the sole evidence.
- **Hardware simulation (D31).** Gamepad-mode devices are SDL virtual joysticks; keyboard-encoder
  devices are synthetic key events; plunger and accelerometer inputs are recorded traces stored as
  fixtures; displays are mocked; audio renders offline to buffers; telemetry uses loopback UDP.
  Anything that needs a physical device is reported as "untestable here: needs physical
  hardware" and, when no open `human` issue covers it, filed as a `human` issue labelled
  `p8:hardware` for final acceptance. No session waits for it: the unit, its PR and any gate
  proceed on the simulated and windowed evidence (P8 "Manual and physical testing").
- **Windowed app.** Any change to input, timing or presentation is also verified in the real
  windowed app (Xvfb and lavapipe in CI and in agent sessions), never only headless. For web units,
  a real browser page with a presented canvas is the windowed evidence (the presented canvas
  equals the readback).

## P3. Contracts and blast radius

### Contracts
A *contract* is anything more than one crate, tool or file format depends on.
`docs/DEVELOPMENT.md` names the issue or subphase that owns each. At minimum:

- the `pin_core` types and contracts: IDs and units, ball profiles, the flipper contract, the
  scripting contract (`HostView`, `HostCommandQueue`, `HostCtx`, `TableScriptBackend`), the
  bundle format, and `InputEvent`, `CabinetInput`,
  `CabinetAxis`, `HapticsTelemetryEvent`, `MaterialPair`, `SimStep`, the SPSC ring and the triple
  buffer;
- the file schemas (`table.toml`, `backglass.toml`, `layout.toml`, `glass.toml`, and every
  schema a later unit adds), documented for authors in `docs/AUTHORING.md`;
- the UDP telemetry protocol (`docs/TELEMETRY_PROTOCOL.md`);
- `physics_defaults.toml` and its bounds;
- the replay file format;
- the `.pinbundle` layout;
- the asset manifest IDs of the placeholder kit (D32);
- the `FrameStateSnapshot` layout;
- the Lua `pinball` module and the Wasm `pinball` imports and guest exports;
- the guest SDK (`pin_guest_sdk`).

### Blast radius
- `local`: one module, covered by its own tests.
- `module`: several modules in one crate, or a public API used elsewhere.
- `very-high`: at least one of
  - a breaking change to a `pin_core` contract that three or more crates depend on;
  - a change to simulation output for every table: solver numerics in `pin_physics` world, ball
    or flipper, the sim tick, the triple buffer, the physics defaults, or the gravity direction
    (replay digests change);
  - a change at the untrusted-table security boundary (R11): the Lua or Wasm sandbox, budgets,
    memory caps, zip extraction, the vendored Lua patches;
  - a change one revert cannot undo: data or format migrations, release signing and packaging.

## P4. Model routing (D34, D38)

Every unit of work (an issue's Implementer or Independent Tester task, a fix task, a CodeRabbit
finding, a CI or gate failure) goes through the **work-classifier** before anyone works on it,
except items that take the fast path below. The classifier rates blast radius and difficulty and
picks the lowest tier that can do the job.

### Tiers

| Tier | Claude Code (`model` override) | Gemini / Antigravity (`Model` override) | Typical work |
|---|---|---|---|
| T0 | Haiku 5.5 (`haiku`) | Flash-Lite (`flash_lite`) | Docs-only edits, formatting, renames, a review nit whose fix the comment spells out exactly |
| T1 | Sonnet 5.5 (`sonnet`) | Flash (`flash`) | Well-specified changes in one module, adding tests, CI and workflow tweaks, most review findings, verification runs |
| T2 | Opus 5.5 (`opus`) | Pro (`pro`, or `inherit` on a Pro/reasoning session) | New feature implementations, numerics, solvers, render pipelines, concurrency, cross-module changes, ambiguous work, every investigation |
| T3 | Fable 5.2 (`fable`) | High-tier escalation (`pro` at maximum reasoning) | Only under the T3 / Fable rule below |

An issue's `tier:` label is the expected tier for its Implementer; the classifier may route lower,
and each fix or finding is classified on its own. Verification runs on T1 (`Sonnet 5.5` / `Flash`)
and investigation runs on T2 (`Opus 5.5` / `Pro`) by default; neither needs to differ from the
implementing model. In Antigravity sessions where the user has not requested switching model tiers,
`invoke_subagent` may keep `inherit` when the harness policy requires it.

### Fable / T3 escalation rule (D34)
T3 (Fable 5.2 on Claude Code; maximum-reasoning `pro` on Gemini / Antigravity) is an exception. It
is used only when all three hold:
1. **Need.** The work has a *very-high blast radius* (P3), **or** it is *extremely hard to
   troubleshoot*: two full issue-investigator passes at T2 (`Opus 5.5` / `Pro`) found no
   reproducible root cause, or T2 used up the P7 fix attempts, or the failure is non-deterministic
   below the code's control (driver, compiler, platform) and two T2 passes did not isolate it.
2. **T2 is not enough.** The classifier names the T2 attempt that failed, or says exactly why one
   would.
3. **Allowance / quota.**
   - **Claude Code:** Just before routing, the Orchestrator reads the account's current usage
     limits and finds enough Fable allowance for the task, with headroom, without going into
     overage. It is `insufficient` if the session reports a current rate limit, throttling or
     fallback on Fable. An allowance that cannot be read is `unknown`, which counts as not enough.
     The Orchestrator never asks the owner about allowance and never waits for an answer.
   - **Gemini / Antigravity:** T3 escalation requires the active plan and quota to support it (no
     rate limit, throttling or fallback). If unavailable or unconfirmed, run at T2.

If 1 and 2 hold but 3 does not, the work runs at T2 (`Opus 5.5` / `Pro`) and a `[Fable wanted]`
(Claude Code) or `[T3 wanted]` (Gemini / Antigravity) note saying what T3 would have been used for
goes in the **Model routing** section of that unit's PR description; no `human` issue is filed.
The run never waits for allowance. If a T3 session is throttled or falls back mid-task, the work
continues at T2. Every T3 use is recorded in the PR description's **Model routing** section with
the classifier's evidence for 1–3. When torn between two tiers, take the higher one, but never move up
into T3 that way.

### Fast path (D38)
The Orchestrator classifies an obviously small item inline with the `triage` skill
(`.claude/skills/triage/SKILL.md`, forwarded by `.agents/skills/triage/SKILL.md`) instead of
spawning a work-classifier. The skill applies only when all of these hold: the item is a fix, a
CodeRabbit finding, a docs edit or a CI tweak; its tier is clearly T0 or T1; it touches
one module or docs only; it needs no `pin_core` contract change, no change to simulation output and
no change at a security boundary; its validity and cause are clear; and the fix is spelled out or
obvious. If its validity or cause is unclear, the item goes to the issue-investigator first; by its
verdict, `valid-defect` is re-triaged from its report, `valid-but-deferred` or `pre-existing` takes
the "Deferred" disposition (unless it is an unfixed security issue or a verified unfixed correctness
defect: then it goes to the classifier and the thread stays unresolved, P6 "Gate reviews"
step 4) and `not-a-defect` takes "Not a defect" (P6 "Gate reviews" step 4), with no Fixer for
either; if any other check fails, or the Orchestrator is unsure, it goes to the work-classifier. The fast path never routes T2 or T3,
and the classifier still handles every issue implementation, every Independent Tester task, every
investigation, every gate failure and anything else outside the fast path. The PR description's
**Model routing** section lists each fast-path item as `triage <tier>: <one-line reason>`.

## P5. Agents and the flow of one unit of work (D35, D38, D39)

### Agents (D35)
Canonical agent prompts live in `.claude/agents/` (loaded directly by Claude Code); Antigravity
custom subagents live in `.agents/agents/` and forward to them so role instructions stay in one
place. In Antigravity environments that do not auto-load `.agents/agents/`, the Orchestrator
registers each role with `define_subagent` (using the prompt from `.claude/agents/<name>.md`, with
write tools enabled only for `task-executor`) and launches it with `invoke_subagent`. (Standalone
Gemini CLI does not discover `.agents/agents/`; see `GEMINI.md`.) Subagents never spawn subagents
(enforced by Claude Code and by policy in Gemini / Antigravity), so the Orchestrator (the main
session) does every spawn, passing the classifier's brief **verbatim** and its model tier override.
The Orchestrator writes no product code and reviews no code.

| Agent | Default tier (model) | Does | Never does |
|---|---|---|---|
| `work-classifier` | T1 (`Sonnet 5.5` / `Flash`) | Rates blast radius and difficulty, picks the tier (P4), names the agent, writes the self-contained brief (`docs/BRIEF_TEMPLATE.md`); may take a batch and return one routing block per item and one brief per executor group | Edit files, implement, review |
| `task-executor` | from the classifier | *Implementer* (deliverables and unit tests), *Independent Tester* (black-box and property tests from the brief alone, in parallel with the Implementer, never seeing the implementation) or *Fixer* (one CodeRabbit finding, verifier failure or investigator plan), strictly from the brief | Leave its owned paths, review code |
| `work-verifier` | T1 (`Sonnet 5.5` / `Flash`) | Re-runs every gate step; traces each acceptance criterion of the issue to a passing test or to its R12 evidence; checks owned paths, the sim-thread rules and the R12 evidence, opening the rendered images itself | Give style or design opinions, edit code |
| `issue-investigator` | T2 (`Opus 5.5` / `Pro`) | Reproduces and root-causes any failure whose cause is not obvious; judges CodeRabbit findings of unclear validity; returns a fix plan and a thread reply | Change repository files, fix |

### Flow
classify (inline via `triage` for eligible small items) → execute (Implementer and Independent
Tester in parallel for an issue with code) → verify → on `fail`, investigate if the cause is
unclear, then classify and execute the fix → verify again → open the PR (P6) → merge on green CI
and a passing verifier. When the issue completes a phase or milestone, the gate review (P6) runs
first and its CodeRabbit findings go through the same loop until the gate merge conditions hold.

### Batching (D38)
One gate-review round or one push is one batch: the Orchestrator lists every new finding;
sends findings of unclear validity or cause to the issue-investigator first (then re-triages
`valid-defect` ones; `valid-but-deferred` and `pre-existing` ones are deferred, except unfixed
security or verified correctness defects, which go to the classifier; `not-a-defect` ones are
answered as such, with no Fixer); takes the obviously small ones through `triage`; moves any
fast-path item that shares a file with a classifier-bound item into the classifier batch; sends
all classifier-bound items to one work-classifier call; runs one Fixer brief per (tier, module
directory) group, with docs-only items as one docs group (items of different tiers on the same
file go in one brief at the higher tier); and runs one work-verifier on the resulting head commit
covering every item whenever the round changed the head. It skips the verifier only when the
head is unchanged (for example a round answered only with replies, PR comments or new issues)
and the last documented result is a still-current full pass on that head for the applicable brief.

### Briefs
The work-classifier writes each brief from `docs/BRIEF_TEMPLATE.md` so it is self-contained: the
issue's requirements, deliverables and acceptance criteria, the rules R1–R12, the contract
excerpts it needs, the commands and environment from `docs/DEVELOPMENT.md`, and the owned
paths. Role agents never need the issue tracker or this file.

### Branches and claims (D39)
`main` is protected. Each unit of work is one GitHub issue and runs on its own branch from the
latest `main` (`issue/<N>-<slug>` in its own worktree `../kilohertz-issue-<N>`, or directly in the
checkout when a sandbox restricts sibling directories and only one issue runs in the VM) and
reaches `main` only through its own PR, which closes the issue (`Closes #<N>`). One issue, one
branch, one PR. Work found along the way that the issue cannot absorb becomes a new `work-unit`
issue with its dependencies filled in, attached to its tracking issue. The `issue/` prefix is
required when GitHub-triggered session chaining is enabled: merging an `issue/` branch starts the
next session (`work-issue` §8). If the session can push only to one assigned branch, the PR body
says so and that the chain will not continue from this merge; commit subjects name the issue as
always (`<type>(<scope>): <summary> (#<N>)`). A session claims an issue before working it and
releases the claim by editing it (P1 "Working with GitHub"). Git tags are not used (D39): a session
git proxy may refuse tag pushes, and the gate review PR records the outcome in its closing
comment and the phase-gate commit SHA and CI run separately. Release tags `v*` are pushed by the owner only (P8).

### Unit gate (definition of done)
All must hold:
1. `cargo fmt --all --check` and `cargo clippy --all-targets -- -D warnings` are clean on the
   touched crates (with `--features gpu-tests` for the render crates); commands in
   `docs/DEVELOPMENT.md`.
2. Implementer tests pass, and every acceptance criterion in the issue passes, each traced to a
   passing test or to its R12 evidence.
3. The Independent Tester's spec tests pass. A disagreement between spec tests and implementation
   is resolved against the brief, not by deleting the test (R10).
4. Line coverage (`cargo-llvm-cov`): at least 85 % for `pin_core`, `pin_physics`, `pin_input`,
   `pin_script`, `pin_assets`, `pin_tablegen`, `pin_sim`; at least 60 % for `pin_render`,
   `pin_audio`, `pin_app`; measured on the touched crates and the owned modules. A new public
   function with no test fails even when the crate total passes.
5. Property tests (`proptest`) cover every solver invariant and numeric helper; every parser
   touched (TOML manifests, zip, glTF extras, UDP packets, replay files) survives a bounded
   random-bytes run without panicking.
6. For anything on the sim thread: the allocation guard passes and a replay hash is stable over 10
   runs.
7. For render work, the D30 order and the reported visual checklist; for input, timing or
   presentation work, the windowed-app evidence (R12).
8. An automated path check confirms the diff touches only owned paths plus appended entries in
   `contracts/CHANGE_REQUESTS.md` (the only shared append-only file) and new exact pins in the
   root `Cargo.toml` `[workspace.dependencies]` under a comment naming the issue. For the
   work-verifier runs of a gate review (each fix batch, and the final run on the head that merges;
   P6 "Review PR" step 4), "owned paths" is the union of the gate issue's owned paths and the
   OWNED PATHS of every gate-review fix brief of that gate, which the Orchestrator posts on the
   gate review PR as one comment per round (`fix paths: <paths>`) before that round's verifier
   run, so the union is recomputable from the review PR's comments. A path outside that union
   (and outside `contracts/CHANGE_REQUESTS.md` and new pins) still fails the check, and no fix
   brief lists a `pin_core` contract path (contracts change only through
   `contracts/CHANGE_REQUESTS.md`, R2). A missed gate's review
   branch carries no commit of its own ("Review PR" step 6, missed gate), so its path check is
   that the review head's tree equals the tree of the `main` commit last merged into it; each fix
   passed this check in its own PR.
9. The work-verifier reports `pass`. The unit is done only when its PR merges under P6.

### Phase gate (D39, D40)
A phase is the set of issues with one `phase:NN-name` label. When every issue of the phase is
complete under the merged-PR rule (P6 routine step 3), or optional and blocked under P7, the
Orchestrator runs the phase gate on `main`: the full workspace tests on all three operating systems (the full
matrix runs on every push to `main`, D40, and the gate reads it there); replay hashes stable;
every earlier phase's tests still pass; the tick-time benchmark has not regressed by more than
10 % against the previous phase gate's commit (method in `docs/DEVELOPMENT.md`); every
automated gate the phase owns passes. A milestone gate also requires the milestone's exit
criteria at the phase gate of the tracking issue's last open sub-issue.

Green requires the applicable P6 "Review PR" step 6 outcome on the exact candidate before
the last issue merges or, for a missed gate, before the backstop closes unmerged. A reviewed
gate needs effective CodeRabbit approval on every applicable review PR. Only documented step 5
unavailability waives the reviewed-head and approval requirements for an `unreviewed` gate.
The round-eight `capped` rule remains separate. A pending review within its limits still blocks.
Every outcome requires candidate CI, a passing work-verifier, the automated gates and applicable
exit criteria, all findings dispositioned, every resolvable thread resolved and no open blocker.
The full checks on `main` above must also pass after merge. Record a green phase in a separate
comment on the review PR with the phase-gate commit SHA and CI run. This leaves the closing
line and the last reviewed base unchanged. No tag (D39). A red phase
gate turns each failure into a new issue against the owning area (P7); it never pauses for a
person.

### Automated gates
Gate A1 (physics reference suite on the grey box) and Gate A2 (table soak) are defined by their
gate scripts and thresholds in `docs/DEVELOPMENT.md`; Gate A3 (play experience in the real
windowed app) is delivered by KP-043 (#124) and runs on `main` after M1's table work. Commands are in
`docs/DEVELOPMENT.md`. A1 and A2 re-run whenever a change alters simulation output for every
table (P3), and A2 whenever table rules change. A failing gate opens fix issues against the owning
area under P7; it never pauses for a person.

## P6. Pull request, review and merge (D36, D37, D40)

Agents do not review their own code (R9). CodeRabbit is the only code reviewer, and it reviews
**only at the completion of a phase or milestone**, never on every unit of work. Routine PRs merge
on objective gates; a gate review covers, in one cumulative pass, everything merged since the
last reviewed head. The Orchestrator drives issue PRs to merge and closes review PRs unmerged.
(`.coderabbit.yaml` keeps `auto_review.enabled: false`; every CodeRabbit pass is requested
explicitly on a gate review PR.)

### Routine PRs (every unit of work)

1. **Open.** When the work-verifier passes on the head commit, the Orchestrator pushes the branch
   and opens a PR against `main` (`create_pull_request` or `gh pr create`). The body follows
   `.github/pull_request_template.md`, starts with `Closes #<issue>`, says under `## Work item`
   whether the issue is a gate issue (below), and fills every section (write "not applicable"
   with a reason rather than leaving one empty): each acceptance criterion with the test or
   evidence that proves it, gate results with numbers, visual and windowed evidence, the
   **Decisions** section (every judgement call the agents reported, as Decision, Rationale,
   Alternatives; R8), contract-change requests, new `work-unit` and `human` issues, and the
   **Model routing** section (every T3 / Fable use with its P4 evidence, `[Fable wanted]` /
   `[T3 wanted]` notes, fast-path items). Right after opening, it posts the Decisions section as
   one comment on the issue (or "No decisions."). Bot names in the body go in backticks so nobody
   is notified by accident. No `review:*` label is applied and no CodeRabbit review is requested.
   A decision made later (a fix round) is added to the PR description and posted on the issue
   the same way.
2. **PR watch / auto-fix.** Right after opening:
   - **Claude Code:** subscribe to the PR's activity (`subscribe_pr_activity`: comments, reviews,
     CI). If the session cannot subscribe, schedule `send_later` check-ins about every 3–5 minutes
     while waiting on CI until the PR merges.
   - **Gemini / Antigravity:** run the `pr-watch` skill (`.agents/skills/pr-watch/SKILL.md`),
     which schedules non-blocking check-ins (`/schedule`, a single async background check-in, or a
     persistent `/automation` job across sessions), handles CI failures and repeats until the PR
     is ready to merge.

   Every CI failure is handled as it arrives or on check-in through the P5 loop; nobody
   sleep-polls in a foreground loop. If CodeRabbit posts on a routine PR anyway (a person asked
   it to), its findings are accounted for under "Findings" below before merging.
3. **Merge conditions.** The Orchestrator merges, without waiting for a person, when all of these
   hold on the current head commit:
   - every PR check is green (D40: the Linux set), i.e. the single required status check
     `pr-checks`, which aggregates the Linux set (`changes`, `fmt`, `clippy`, `core-tests`,
     `replay-hash`, `gpu-tests`, `dof-bridge`) and fails if any of them failed or was cancelled,
     or if `changes` did not succeed; a workflow outside `ci.yml` that ran on the PR (for example
     `rules-wasm`, `spikes`, `windowed`, or the `release` dry run) is a PR check too and must be
     green;
   - the branch is up to date with `main` whenever merging `main` in would touch a file the PR
     also changes or conflicts; a clean merge that touches none of the PR's files does not require
     a re-sync;
   - `main`'s last push CI is green; if it is red, only a PR that fixes or reverts the failing
     `main` run may merge (it must still meet every other condition here), and all other merges
     stay blocked until `main` is green. **Runner hold (not red):** a job of `main`'s push run
     that ended `cancelled` with no step run because GitHub never assigned it a hosted runner
     (annotation "The job was not acquired by Runner ...") has not run, so it has not failed. If
     every non-green job of the run is such a job, `main` is not red: no fix issue is filed and
     merges are not blocked. Instead, each such job is judged by its latest attempt on an earlier
     `main` push run in which it did run, and it must have passed there. Any session that sees a
     runner hold re-runs the run's failed jobs (`gh api -X POST
     repos/{owner}/{repo}/actions/runs/{run_id}/rerun-failed-jobs`) at most once an hour, using
     `send_later` or the next §7 check and never a sleep-poll. The next `main` push run re-runs
     the job anyway. A held job that then runs and fails makes `main` red as usual.
     **Red-`main` ownership:** a session that finds `main`'s
     last push CI red checks for (i) an open PR that fixes or reverts the failing run, and (ii) a
     fix issue for the failure with a live governing claim (P1 claim rules). If neither exists,
     it takes the fix first: it claims the existing fix issue, or creates a `work-unit` fix issue
     for the failure under P7 and claims it, and works that issue to merge with priority over its
     own PR (its own PR waits, and its own claim stays live), then resumes its own work. A session
     started with no issue number that finds `main` red chooses that fix issue before any other
     candidate. A **red-`main` fix PR** is an open PR that fixes or reverts the failing `main` push
     CI run (the PR of the fix issue found or created under red-`main` ownership). It is exempt
     from "Gate issue" ordering rule (2): it never waits for another issue's PR on that rule, even
     a lower-numbered one of the same phase or tracking issue that is itself waiting for `main` to
     be green; every other merge condition and the gate test still apply to it. Its fix issue's
     claim also takes the paths it shares with an issue that waits on the fix (its PR is open and
     waiting for `main` to be green, or its session paused it to take this fix, PR possibly not
     yet open, including the fix session's own issue), without losing the overlap comparison;
     that waiting issue keeps its claim (and its PR, if open, waits), does not push changes to
     the shared paths until the fix merges, and then merges `main` into its branch and re-runs
     its checks before it resumes (`work-issue` §1 step 4.3);
   - the work-verifier's last result is `pass` for the head commit;
   - the issue is not a gate issue, or it meets the applicable gate conditions ("Review PR" step 6).

   Then the Orchestrator merges with a merge commit (`merge_pull_request`, method `merge`, or
   `gh pr merge <P> --merge --match-head-commit <sha>`), does not delete the branch (the repository
   deletes merged branches automatically), unsubscribes from the PR if subscribed, and **unblocks
   dependents**: every open `work-unit` issue at status Backlog whose **Depends on** entries are
   now all satisfied moves to Todo (`scripts/issue_status.py <n> Todo --if Backlog`, skipping an
   issue labelled `status:blocked-failure`), with a comment "Unblocked by #<N> (PR #<P>)". The **merged-PR rule:** a dependency
   is satisfied only if it is closed as completed by a merged PR (via MCP: `issue_read`
   `closed_by_pull_requests.references` + `pull_request_read` `merged` true; via `gh` CLI:
   `gh issue view <n> --json state,stateReason,closedByPullRequestsReferences` + `gh pr view <p> --json mergedAt`
   (`mergedAt` non-null); fallback for an unlinked PR body saying `Closes #<n>` or `Fixes #<n>`:
   run
   `gh api -X GET search/issues -f q='repo:donfuldauer/kilohertz-pinball is:pr is:merged base:main in:body "Closes #<n>"' -F per_page=100 -F page=<P>`,
   paged explicitly until a page returns fewer than 100 items, filter to PRs whose body contains a
   whole-number match for `Closes #<n>` (`#<n>` not followed by another digit, e.g. `#12` must not
   match `#123`), and only if no matching PR remains after paging and whole-number filtering run the
   same explicitly paged and whole-number-filtered query for `"Fixes #<n>"`), or a comment on it
   names the replacement
   issue(s) that delivered the work and those pass the same test. Nothing is pushed to `main`
   directly.
4. **Never**, to get green: skip, ignore, delete or weaken a test; force-push or rewrite history on
   a branch the agent did not create; push an empty commit; close and reopen a PR to restart CI;
   merge with a failing required check.

### Gate reviews (completion of a phase or milestone)

**Gate issue.** An issue is a gate issue when, at the time its PR is ready to merge, it is the last
open `work-unit` issue carrying its `phase:NN-name` label (a **phase gate**) or the last open
sub-issue of its tracking issue (a **milestone gate**, for example the end of M1 `#79`; it is
usually both), or when the plan labels it `review:gate` (for example the M1 cohesive review
`#153` KP-064, which runs after Gate A3 `#124`). Check with
`gh api "repos/donfuldauer/kilohertz-pinball/issues?labels=work-unit,<phase-label>&state=open&per_page=100&page=N"`
(and the tracking issue's open sub-issues), paging explicitly (P1). The gate's name is the phase
label without its prefix (for example `12-rendering`) or the milestone (`M1`). The gate test,
ordering rule (2) and backstop (3) below all count the same set of open issues: the open
`work-unit` issues of the phase (or open sub-issues of the tracking issue), excluding any labelled
`status:blocked-failure` that P7 item 4 skips (outside M1, or only adding an optional or restored
feature); a blocked core issue still counts as open, so its phase never becomes a gate while it
is blocked (P7 item 5 halts its dependents), and a blocked issue does not hold a PR waiting.

Parallel sessions can work issues of one phase, so the test is ordered, without a lock:
(1) the gate test runs again immediately before the merge call, after the last wait for CI, the
verifier or CodeRabbit, and that result decides how the PR merges; (2) an issue whose PR is ready
waits (it does not merge; the session works on other issues) while another open `work-unit` issue
of the same phase, or of the same tracking issue, has an open non-draft PR and a lower `KP-NNN`
number, except an issue that depends on the ready PR's issue, directly or through other issues
(a prerequisite, such as a blocking fix issue created under "Review PR" step 4, never waits for
the issue that waits for it); a ready PR whose issue is such a prerequisite of a lower-numbered
issue with an open non-draft PR takes the lowest such number for this rule, so it does not wait
on the PRs numbered in between (otherwise they can wait on each other in a cycle); the
rule reads only the "Depends on" lists, so a dependency found during an issue's work is added to
its "Depends on" list at once, not only named in a PR body; and
except a red-`main` fix PR ("Merge conditions", red-`main` ownership), which never waits on this
rule, even for a lower-numbered PR that is waiting for `main` to be green; when that
PR merges or closes, or its issue is marked blocked (P7), it runs the gate test again, so the
higher-numbered issue always tests last and becomes the gate issue; (3) backstop: after every
routine merge, the Orchestrator re-reads the phase's open `work-unit` issues (and the tracking
issue's open sub-issues). If either set is empty (the phase's: a phase gate; the tracking
issue's: a milestone gate; usually both at once, which is one review), a gate was missed and its
review opens now:
push `review/<gate>-missed` at that merge commit on `main` and open it against
`review-base/<gate>` (step 1) as step 2 describes; there is no gate issue PR left to merge, fixes
land on `main` through ordinary PRs (review fix issues, below) that are then merged into the
review branch. Close every review PR unmerged under "Review PR" step 6 ("Missed gate") in
place of step 7's merge. Record the phase-gate result only after that close-out and the P5
checks on `main`. Gate reviews still run one at a time (below).

**Review fix issues.** While a gate review of gate G is open (its `review/G-missed` PR or
its area PRs, or a step 2 review PR or area PRs of G), a `work-unit` issue created under "Review
PR" step 4 for a finding of that review, whose body names the review PR and the finding (a
**review fix issue**), is not a gate issue for G, even when it is the last open `work-unit` issue
of the phase or of the tracking issue. Its PR merges as a routine PR on the routine merge conditions, without waiting
for the open review to close and without opening a second review: the gate test does not make it
a gate issue, ordering rule (2) does not hold it, and the backstop (3) does not fire for G after
its merge while that review of G is open. Its merged changes reach the review when `main` is
merged into the review branch (area PRs are rebuilt from the new gate head, step 3), and the open
review reviews them in its next round, inside its cumulative diff. Every other issue, fix and
gate keeps the workflow above unchanged (when G's issue PR is still open, the fix issue is also
a prerequisite of the gate issue, which waits for it and then merges `main` into the gate
branch, step 4).

**Review PR.** A gate review is one review-only pull request whose diff is everything merged since
the last reviewed head. Git tags are not used (D39), so the outcome is recorded in the
**closing comment** of the gate's review PR(s), which the Orchestrator writes when it closes them
(step 6 "Missed gate", step 7). Its first line is machine-readable:
`Gate <gate> closed: reviewed <reviewed head sha>` or, for an `unreviewed` gate,
`Gate <gate> closed: unreviewed (<reason>)`.

1. **Base.** Fetch all closed PRs titled `Gate review: …`, including areas, with
   `gh api -X GET search/issues -f q='repo:donfuldauer/kilohertz-pinball is:pr is:closed in:title "Gate review"' -F per_page=100 -F page=<N>`.
   Page this search and each PR's comments (`issues/<PR>/comments`) explicitly from page 1
   until fewer than 100 results, splitting the search by creation date if it hits the result
   cap. Filter by title prefix and sort **all pages together locally** by `closed_at` descending,
   then PR number descending. Later comments and update times have no bearing on closure order.
   Skip superseded oversized PRs. Treat each split gate as one review of the common built-from
   SHA across its areas. Read the machine-readable first lines above in this order. Skip
   `unreviewed` gates and take the first `reviewed` SHA. If a closing comment is missing, use
   only actual effective CodeRabbit approval covering the final review head (step 6), or for
   split reviews the common built-from SHA with that evidence on **every** final area head.
   Without that evidence continue to the next older gate. Never substitute the issue PR's
   merge commit or an area snapshot. If no reviewed head qualifies, use `00f0434` (the
   `11-contracts` gate, review PR #269). Push `review-base/<gate>` at that commit.
2. **Open.** Once the gate issue's own PR passes its verifier, open a second PR with the gate
   issue's branch as head and `review-base/<gate>` as base, titled
   `Gate review: <phase or milestone> (do not merge)`, whose body links the gate issue's PR, lists
   the issues closed since the base, and states the phase or milestone exit criteria (the
   acceptance criteria of the phase's issues and of the tracking issue, and the automated
   gates). Post `@coderabbitai full review` on it. Both PRs share one head
   branch, so every fix pushed for the review also lands in the gate issue's PR.
3. **Too large.** If CodeRabbit reports the diff exceeds what it reviews in one PR, split the
   review by area: for each group of top-level paths (for example `crates/pin_physics`,
   `crates/pin_render`, `tables/`), push `review/<gate>-<area>` built fresh from the base
   (`git switch -C review/<gate>-<area> review-base/<gate>`, also on every rebuild) plus a
   committed snapshot `git restore --source=<gate head> --staged --worktree -- <paths>` (unlike
   `git checkout`, it also removes files the gate head deleted), open it against
   `review-base/<gate>` the same way, and rebuild it from the current gate head after each fix
   push. The area PR's description or latest rebuild comment records the gate-head SHA it was
   built from. Apply step 6 to each area PR on its own head. The oversized review PR they
   replace is closed without merging and no longer counts as a review PR of the gate.
4. **Findings.** Each review round is one batch (P5 "Batching"), for every CodeRabbit comment
   (inline, nitpick, outside-diff or summary item). Each ends in exactly one disposition, recorded
   as a reply on its thread (`add_reply_to_pull_request_comment` or
   `gh api -X POST repos/{owner}/{repo}/pulls/{n}/comments/{comment_id}/replies -f body='<reply text>'`):
   - **Fixed:** an executor commit on the gate branch addresses it (gate-review fixes may touch
     paths outside the gate issue's owned paths, which the owned-path check then allows through
     the `fix paths` comments on the review PR, P5 unit gate item 8; contracts still change only under
     R2), the verifier re-runs the affected checks, and the reply names the commit. The thread is then
     resolved. A missed gate has no gate branch: its fixes are commits on a fresh branch off
     `main`, merged through an ordinary PR that closes a review fix issue ("Gate issue").
   - **Not a defect:** the reply gives the evidence that the finding is not reproducible in the
     reported environment, already handled, out of scope, a documented accepted bound, or declined
     by repo convention (test output, commit SHA, a decision recorded in an earlier PR
     description or issue comment (linked), the issue's stated requirement, the PROCESS.md rule,
     the `.coderabbit.yaml` setting, the doc line). A result from a different environment
     goes to the issue-investigator, and the thread stays unresolved until it returns a verdict.
     The thread is then resolved; if CodeRabbit argues back with new technical information, the
     finding goes round again.
   - **Deferred:** real but not needed to close the gate (non-blocking refactors, polish,
     maintainability). It becomes a new `work-unit` issue in a later phase or milestone (Depends on
     filled in, attached to its tracking issue) or a decision (R8), posted as a comment on the
     review PR, that records why it is not done now; the reply links it, and the thread is
     resolved. Never a `human` issue, unless the deferral itself needs an action only a person
     can carry out (P8). Security issues (R11),
     verified correctness defects, R3/R4 violations and contract mismatches are never deferred: a
     fix too large for the gate branch becomes a new issue the gate issue depends on, and the gate
     waits for it to merge, then merges `main` into the gate branch.

   Nitpicks are fixed when cheap (T0/T1), otherwise answered as above. No thread is resolved
   without a reply.

   **Resolving (D37).** The Orchestrator resolves threads itself, on its own judgment, with the
   thread resolve action (`resolve_review_thread`, GraphQL `resolveReviewThread` via
   `gh api graphql`, or the REST route
   `POST /repos/{owner}/{repo}/pulls/{n}/ccr/comments/{comment_id}/resolve`, threads listed with
   `GET …/pulls/{n}/ccr/review_threads`), when a fix landed and the verifier passed on it, when the
   reply gives evidence that the finding is not reproducible in the reported environment, already
   handled, out of scope or a documented accepted bound, when the finding is declined by repo
   convention (a recorded decision, the issue's stated requirement, a PROCESS.md rule, a
   `.coderabbit.yaml` setting), or when it was deferred and the reply links a new issue or a
   decision comment. Every reply states
   the reason and the evidence first (test output, commit SHA, decisions section, doc line), then
   anything else. It does not wait for CodeRabbit to accept, agree or mark the finding addressed. A
   person is never asked to resolve a thread. **Never resolved:** a thread that reports an unfixed
   security issue, or a verified correctness defect not yet fixed; it blocks the merge and goes
   through classify, fix, verify. A thread whose validity is unclear goes to the
   issue-investigator first; a failed reproduction in a different environment makes validity
   unclear. Where the thread type cannot be resolved (summary or outside-diff items), the reply
   alone is the disposition.
   **Round limit.** A round is one CodeRabbit review of a new head of the review PR (the first full
   review is round 1). Rounds 1 to 5 run as above. From round 6 on, only **blocking** findings are
   fixed: security issues (R11), verified correctness defects, R3/R4 violations, contract
   mismatches, and failing required checks. Every other finding, nitpicks included, is Deferred
   without a fix attempt: one new `work-unit` issue per round collects that round's deferred
   findings (each linked from its thread reply), and the thread is resolved. The round count is
   recorded in the review PR's closing comment.
5. **Re-review.** Batch fix commits locally and push once per round (for a missed gate: once the
   round's fix PRs merged, merge `main` into the review branch or rebuild the area PRs), then
   post `@coderabbitai review` on the review PR. Do not merge `main` into the gate branch while the
   review is open unless the gate issue's PR conflicts with `main` or a required check needs a
   change from `main`: a merge brings in whatever else merged meanwhile, which CodeRabbit then
   reviews too, and that work belongs to the next gate's review. If
   CodeRabbit has not reviewed the head commit, follow "CodeRabbit unavailable" below. When every thread is resolved or meets a resolve condition above, every other condition
   holds, and CodeRabbit's approval is what is needed to clear "Automatic approval withheld",
   post a plain comment `@coderabbitai approve` on the review PR.

   **CodeRabbit unavailable.** Check each review PR's current head even while review is pending.
   A rate, review, usage or plan limit or a paused, skipped or failed review makes CodeRabbit
   unavailable unless it has since reviewed that head. Otherwise, with no review 15 minutes
   after the push and one re-ask, it is unavailable. Re-ask at most once per head
   (`@coderabbitai review`), never after a rate-limit notice. A completed review withholding
   approval goes through the approval and round rules above. Never wait out a quota reset,
   sleep-poll or schedule check-ins for an unavailable review. Apply step 4 to all posted
   findings and step 6 to merge or close out. Never stop the run or ask a person.
6. **Gate merge conditions.** Pin the candidate SHA before merge or missed-gate close-out.
   For an ordinary gate it is the issue PR head, updated from `main` where the routine conditions
   require it. Apply all routine merge conditions to that PR. In every outcome require green CI
   (including `pr-checks`), the work-verifier's last result `pass`, the phase's automated gates
   and any milestone exit criteria on the candidate itself. Account for every finding, leave
   no actionable comment unanswered and resolve every thread after disposition (reply alone for
   types that cannot be resolved). No blocking finding may remain.

   Immediately before action recheck the branches, bases, candidate and each current review
   head. The step 2 review PR must share the candidate head. For split reviews every area's
   recorded built-from SHA must equal the candidate. Rebuild stale areas and repeat the checks.
   Any new head, including a merge from `main`, requires a fresh review round on the new head.
   For a **reviewed gate**, capture effective CodeRabbit approval on every applicable review
   PR before merging or closing. The approval must cover that PR's own current head with no
   outstanding change request or later dismissal. A later comment alone does not revoke it.
   Record the candidate as the **reviewed head** (the common built-from SHA for split reviews).
   The merge commit into `main`, and everything that reached `main` through other
   PRs after the reviewed head, falls inside the next gate review's cumulative diff. Post-merge,
   the P5 phase gate on `main` (tests on all three operating systems, replay hashes, earlier
   phases' tests, the tick-time benchmark) confirms the phase; its result (commit SHA and CI run)
   is posted as a comment on the gate's review PR. A red post-merge phase gate becomes new issues
   (P7) and never reverts the merge by itself.

   **Capped gate:** if after round 8 every thread is dispositioned and resolved, no blocking
   finding is open, and CodeRabbit still withholds approval after `@coderabbitai approve`, the
   gate is recorded as `capped` in its review PR's closing comment (with the open change request
   and the deferred issues) and merges on the other conditions.

   **Unreviewed gate.** Only step 5 unavailability waives the affected review's approval and
   reviewed-head requirements. Check each area independently. An available review still pending
   or withholding approval remains subject to its own review and round rules. Keep every other
   condition above on the pinned candidate, skip approval capture for the unavailable review
   and close the whole gate as `Gate <gate> closed: unreviewed (<reason>)` on every review PR.
   Name **no** reviewed head. Step 1 keeps the last reviewed base so the next review covers
   these changes. Continue without waiting.

   **Missed gate.** This paragraph applies only to a gate opened by the backstop ("Gate issue"
   (3)), which has no gate issue PR to merge; every gate with a gate issue PR keeps the text
   above and step 7 unchanged. Pin the current `review/<gate>-missed` head or, for a split
   review, the common gate-head SHA every area records as built-from. It is the `main` commit
   last brought into the backstop, never a later `main` tip or an area snapshot. Before
   close-out require the applicable review conditions above on every review PR and green CI on
   that candidate, read from its check runs and
   statuses (if no completed `ci` run exists on it, point `review/<gate>-missed` at it and
   dispatch one with `gh workflow run ci.yml --ref review/<gate>-missed`), with `main`'s last
   push CI green as well; the work-verifier's last result `pass`; and the phase's automated
   gates (and, for a milestone, its exit criteria). Close-out, in place of step 7's merge: close
   every review PR of the gate (the `review/<gate>-missed` PR or every area PR) **without
   merging**, with the applicable first line above (`reviewed` with the captured candidate or
   `unreviewed (<reason>)` with no reviewed SHA), then the review PR links, rounds, `capped`
   when applicable, deferred issues and the review fix PRs. No commit
   and no PR records the gate, and the backstop (3) does not fire again for it. Leave the
   `review-base/<gate>` and any `review/<gate>-*` branches in place (they are inert; never delete
   a branch); then unblock dependents. Nothing is pushed to `main` directly.
7. **Close out.** (A missed gate has no gate issue PR and closes out as step 6, "Missed gate",
   says instead.) Complete step 6 **before** the merge. Merge only the gate issue's PR into
   `main`, naming the pinned candidate SHA. Close every review PR **without merging**, with
   first line `Gate <gate> closed: reviewed <reviewed head sha>` for a reviewed gate
   (`Gate <gate> closed: unreviewed (<reason>)` for step 5 unavailability),
   then the merge commit, the review PR links, the rounds, `capped` when it applies, and the
   deferred issues. Only a reviewed head advances the base of the next gate review. The merge
   commit is never named as `reviewed`: commits that reached `main` after the reviewed head were
   not covered by this review, and starting the next review at the reviewed head (an ancestor of
   the merge commit) keeps them in its diff. Leave the `review-base/<gate>` and any
   `review/<gate>-*` branches in place: they are inert, and deleting a branch would stop an
   unattended session at a permission prompt (P1 "Unattended sessions"); the owner may prune
   them in bulk. Nothing is pushed to `main` directly. Then unblock dependents.

Gate reviews never run in parallel (a missed-gate review from the backstop above included): a
second gate that becomes ready while one is open waits for the first to close out, then uses
the last reviewed commit under step 1. A review fix issue of the open review ("Gate issue") is not a
second gate and does not wait.

## P7. Failure policy (D29)

1. The executor gets up to three fix attempts, each from a classifier brief built on the
   verifier's failures, the investigator's report or the CodeRabbit findings.
2. Then the issue-investigator makes a fresh pass, and the classifier routes one more attempt one
   tier up from a fresh brief plus the failure history. This can reach T3 (Fable 5.2 on Claude Code
   or high-tier escalation on Gemini / Antigravity) only if the P4 T3 / Fable rule holds, including
   allowance/quota; otherwise it stays at T2 (`Opus 5.5` / `Pro`).
3. Then the unit is blocked: the issue gets the `status:blocked-failure` label, its status is left
   where it was, and it gets a comment with the failure history; the session releases its claim
   (`Released: blocked-failure`). A person clears the hold by removing the label; the status they
   leave stays (a person who reopens a closed issue for more work sets it to Todo).
4. A blocked issue outside M1 (#79), or one that only adds an optional or restored feature (its
   issue says so), is skipped along with its dependents; the run continues.
5. A blocked *core* issue (an M1 issue on the way to Gate A3) halts only its dependents. All
   independent work continues, and the run ends with a partial result and a precise account of
   what is missing.

## P8. What does wait for a person

No decision waits for a person (R8): the agent decides for the good of the game engine, acts and
continues. A person is needed only for an **action** an agent cannot carry out itself, of the
kinds below. Each one is filed as a `human` issue labelled `p8:<kind>` (never `work-unit`):
title `<kind>: <what a person must do>`; body naming the work item that raised it (`KP-NNN`,
`#<issue>` or `PR #<n>`), what exactly to do, and how to tell it is done
(`.github/ISSUE_TEMPLATE/human.md`). Before filing, search the open `human` issues
(`gh api -X GET search/issues -f q='repo:donfuldauer/kilohertz-pinball is:issue is:open label:human' -F per_page=100 -F page=<N>`,
paged explicitly); if one already covers it, comment there instead. A `human` issue is never a
decision, never a question with options, never a request to close a review thread, never in a
"Depends on" list, and never blocks independent work; the PR that raised it links it. A person
closes it when done.

- `p8:hardware`: physical hardware checks (X-Arcade in each mode, analog plunger, accelerometer
  nudge, rumble, SSF channels, multi-monitor layout, DOF devices, a ray-tracing-capable GPU) (D31,
  D33);
- `p8:assets`: replacing placeholder sounds, music, callouts and art with real assets by asset ID
  (D32);
- `p8:release`: publishing a release (pushing a `v*` tag, reviewing and publishing the draft
  prerelease, signing and notarizing);
- `p8:legal`: licensing and third-party assets;
- `p8:setting`: repository settings an agent cannot change: branch protection and the required
  checks (`pr-checks`), the CodeRabbit app and its settings (its `path_filters` keep binary,
  generated, vendored and recorded-data files out of review), Actions runners (including an
  optional self-hosted ray-tracing runner, D33), secrets, scheduled tasks, and pruning stale
  `review-base/*` and `review/*` branches (agents never delete branches).

**Manual and physical testing.** A session never waits for a person to test anything by hand or
on physical hardware, and never asks for it mid-run. Such checks are reserved for final human
acceptance once the plan is complete: the session automates everything it can (P2), reports what
only a person can check as "untestable here: needs physical hardware", files it as a `human`
issue labelled `p8:hardware` when no open one covers it, and carries on. A pending manual or
physical check is never a reason to hold a unit, leave a PR open, fail the work-verifier, fail a
gate, or end a run.

Final human acceptance is the person's review of the run as a whole: feel, hardware, visuals on
real displays, and real assets, worked through the open `human` issues (`p8:hardware`,
`p8:assets`) after M1 is complete. The owner reverses any decision they disagree with as a
follow-up issue.
