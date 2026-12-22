# Kilohertz Pinball — agent instructions

Kilohertz Pinball is a cross-platform pinball simulation engine in Rust with a 1 kHz fixed-step
simulation. These instructions apply to both **Claude Code** (`CLAUDE.md`, `.claude/`) and
**Gemini / Antigravity** (`GEMINI.md`, `.agents/`). What the engine must do is stated in the
GitHub issues: each `work-unit` issue carries its own requirements, deliverables and acceptance
criteria, and no repository document holds requirements, decisions or work records. How work is
done is `docs/PROCESS.md` (cite it as P1–P8, rules R1–R12). Layout, commands, the agent environment, CI, gates and contract owners are
in `docs/DEVELOPMENT.md`; delegation briefs follow `docs/BRIEF_TEMPLATE.md`. The plan is the set of
GitHub issues labelled `work-unit`, grouped as sub-issues of the tracking issues #79 (M1 — Play
experience) and #80 (M2 — Backlog); it is never written into the repository.

**Starting work:** each issue is one unit of work with its dependencies. When the user says
"Start work on issue X", use the `work-issue` skill (`.claude/skills/work-issue/SKILL.md`,
forwarded by `.agents/skills/work-issue/SKILL.md`): it checks the issue's dependencies are merged,
drives the work through the agents below, opens a PR that closes the issue, runs the CodeRabbit
gate review when the issue completes a phase or milestone, and merges. "Start work on the next ready issue" (or "Work on the next issue") picks one;
in Claude Code, a GitHub-triggered scheduled task can start a fresh session when an `issue/` branch
merges (`work-issue` §8), whereas in Gemini / Antigravity the next session is started manually or
by a polling `/automation` job. The `run-plan` skill loops over every ready issue in plan order
(`KP-NNN`). The `plan-from-request` skill turns the owner's request into `work-unit` issues.

- **Model routing (P4).** Every unit of work goes through the `work-classifier` agent first,
  except items that pass the `triage` skill's fast-path checks; each review round or push is one
  batch (P5). Tiers (details in `docs/PROCESS.md` P4):
  - **Claude Code:** T0 Haiku 5.5 (`haiku`), T1 Sonnet 5.5 (`sonnet`), T2 Opus 5.5 (`opus`), and
    **T3 Fable 5.2 (`fable`) only** for very-high-blast-radius (P3) or extremely
    hard-to-troubleshoot work, with evidence, **and** only when the account's current usage limits
    leave enough Fable allowance. An allowance the agent cannot read counts as not enough: it
    never asks the owner or waits, but runs at T2 and notes `[Fable wanted]` in the PR description.
  - **Gemini / Antigravity:** T0 Flash-Lite (`flash_lite`), T1 Flash (`flash`), T2 Pro (`pro`, or
    `inherit` when the session already runs on a Pro/reasoning model), and **T3 escalation**
    (`pro` at maximum reasoning) only under the same P4 need and T2-exhaustion rules when plan and
    quota allow (otherwise run at T2 and note `[T3 wanted]` in the PR description). Keep `inherit`
    on Antigravity subagent calls unless a tier override is requested or needed by the harness
    policy.
- **Agents (P5).** Four subagent roles: `work-classifier`, `task-executor`, `work-verifier`,
  `issue-investigator`. Canonical role prompts live in `.claude/agents/` (loaded directly by Claude
  Code); Antigravity custom subagent definitions live in `.agents/agents/` and forward to them. In
  Antigravity environments that do not auto-load `.agents/agents/`, register each role with
  `define_subagent` and run it with `invoke_subagent`. (Standalone Gemini CLI does not load
  `.agents/agents/`; see `GEMINI.md`.) Pass the classifier's brief verbatim and its model tier
  override. Subagents never spawn subagents; the Orchestrator (main session) does every spawn.
- **No self-review (R9) and review rhythm (P6).** Do not review code yourself or with a sibling
  agent. CodeRabbit reviews **only at the completion of a phase or milestone**, never on every
  unit of work. Routine PRs (against `main`, body from `.github/pull_request_template.md`,
  starting `Closes #<N>`, no `review:*` label) merge without CodeRabbit when P5/P6 hold.
  Require successful `pr-checks` (`fmt` and `citation-guard`), other required checks and
  applicable PR workflows, and a `work-verifier` pass on the exact current head. Nightly and
  manual full runs on `main` are advisory throughout selection, work, merge, gate review,
  missed-gate close-out and phase confirmation. They never block, reorder or trigger work.
  Keep each requested PR intact regardless of size, file count or reviewer limits.
  When an issue is the last open `work-unit` issue of its `phase:*` label or tracking issue
  (or is labelled `review:gate`, such as `#153` / KP-064 after Gate A3), apply P6's gate test
  and exceptions. Open one cumulative review-only PR (gate branch → `review-base/<gate>`,
  covering everything since the last reviewed head),
  request `@coderabbitai full review`, give every finding a disposition reply, resolve every
  thread yourself when justified (never leave one for a person; never resolve an unfixed security
  issue or a verified unfixed correctness defect), and merge only the issue PR under P6.
  A whole-diff size refusal without a subsequent review of that head counts as CodeRabbit
  unavailability (P6 step 5). Record `unreviewed` with the reason and no reviewed SHA, retaining
  the previous base and all other checks. Close the review PR unmerged, including when it is
  the sole missed-gate backstop. Watch
  every PR (Claude Code: `subscribe_pr_activity` or `send_later`; Gemini / Antigravity: `pr-watch`
  in `.agents/skills/pr-watch/SKILL.md`; never sleep-poll) and merge without waiting for a person.
- **GitHub (P1).** In Claude Code (and Gemini/Antigravity sessions with a GitHub MCP server), use
  the GitHub MCP tools (`mcp__github__*`) for issues, comments, labels and PRs, and
  `gh api -X GET search/issues` (explicit paging) for searches by label or status. In Gemini / Antigravity
  sessions without GitHub MCP tools, use the official `gh` CLI (`gh issue`, `gh pr`, `gh run`,
  `gh api`, with explicit paging on `search/issues` when a proxy blocks `--paginate`). Claude Code
  sessions without GitHub MCP tools (scheduled cloud sessions) use REST `gh api`, and Claude Code
  label changes use `python3 scripts/issue_labels.py` (P1 "Labels"). Work-unit progress is the
  issue's GitHub status (Backlog, Todo, In progress, In review, Done, Not planned), never a label,
  read and changed with `python3 scripts/issue_status.py` in every harness (P1 "Statuses").
  Dependencies are the issue body's "Depends on" list; a claim is released by editing it to `Released: <reason>`.
- **Commit attribution (all harnesses).** Agent-made commits credit the human contributor the
  agent works for as well as the agent. `scripts/install-git-hooks.sh` (run by the Claude Code
  `SessionStart` hook in `.claude/settings.json` and by `.agents/setup-env.sh`; otherwise run it
  once per clone) enables `.githooks/commit-msg` and records the contributor in
  `git config kilohertz.coauthor` (from `$KILOHERTZ_COAUTHOR`, an existing `kilohertz.coauthor`, a
  non-agent `user.name`/`user.email`, or the GitHub account `gh` is signed in to, via its
  no-reply address). The hook appends `Co-authored-by: <contributor>` to every commit authored by an
  agent identity (`noreply@anthropic.com`, `[bot]` accounts). Keep the agent as author; never
  rewrite authorship to hide it, and never bypass the hook with `--no-verify`.
- **Non-negotiables:** determinism (R3); no allocation, mutex or file I/O on the sim thread (R4);
  untrusted tables stay untrusted (R11); evidence for what a player sees and touches: the
  image-test order and the real windowed app, never headless only (R12). `pin_core` contracts
  change only through `contracts/CHANGE_REQUESTS.md` (R2).
- The agent decides (R8): no decision is left for a person. Decide for the good of the game
  engine, act and continue; never ask, never offer options, never hold work for a person's view;
  when evidence is missing, gather what you can and decide on what you have. Report each
  judgement call (Decision / Rationale / Alternatives) for the PR description's Decisions section
  and an issue comment. Only an action a person must carry out (settings, hardware, assets,
  release, legal) becomes a `human` issue labelled `p8:<kind>` (P8).
- No third-party pinball names (manufacturers, machines, games, products, websites) in planning
  text: issues, PR descriptions, comments, briefs. Technical dependencies (SDL3, wgpu, mlua, wasmtime, parry3d, DOF, X-Arcade)
  are integrations and may be named.
