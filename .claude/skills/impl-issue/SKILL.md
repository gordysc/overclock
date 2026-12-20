---
name: impl-issue
description: "Use when I ask to implement an issue or task, open a PR, or take over an open one. That request is my approval to drive it to a squash-merge: CI, then merge."
---

# Implement an issue

Take the work to a merged commit on the default branch. CI is the gate. Pass `--no-merge` to stop before the merge.

## Pick the track first

Size the process to the risk, before anything else. Say the track to me in one line ("Light track: …" or "Full track: …"), then go.

- **Light track** (the default for anything that doesn't ship to users): dev scripts and tooling, docs, config, CI, dependency bumps, test-only changes, small mechanical edits. Aim for about 10 minutes of work.
  1. Write the change yourself, in this session. No subagents, no Targets.
  2. Run it once against the real thing (the real API, the real container, the real command), in a dry-run or read-only mode first when it deletes or writes. When that needs a credential or my approval, ask for it then. This one real run is the verification.
  3. Open the PR with a short body: what it does, what you ran, and the result. Wait for CI as in step 2.
  4. Merge as in step 3.
  Move to the full track only when the real run shows the change is riskier than it looked, and tell me why in one line.
- **Full track:** code that ships: the API, the web apps, auth and sessions, persistence and migrations, payments, signing, anything security-relevant. Follow steps 0–3 below.

When the track is unclear, pick light and say so; I'll ask for full if I want it.

## Full track

Where the work starts decides who implements:
- **Working-tree changes** we made in this session, or an **open PR number**: you are the implementer. Follow [IMPLEMENTER.md](IMPLEMENTER.md) yourself.
- **An issue number or task text**: an Opus implementer subagent writes the code (step 2).

The scripts are in `.claude/skills/impl-issue/scripts/`, and each takes the PR number `<n>` first. IMPLEMENTER.md and TARGETS.md are briefs. Children start fresh and don't load this folder, so paste their contents into each task with the `{placeholders}` filled.

### 0. Setup

Read `.claude/impl-issue.md` at the repo root. If it is missing, fill the template in [CONFIG.md](CONFIG.md) from the environment, ask me only for what you can't find, write the file, and tell me. Done when every field holds a value or `none`.

### 1. Slice and Targets

**Slice.** Estimate the diff, tests included. If the work needs more than about 800 changed lines, split it into slices of about 800 lines or fewer, each its own PR. A slice that depends on another starts on its branch and rebases once that one merges. The last slice says `Closes #<issue>`, the others `Part of #<issue>`. Run each slice through steps 1–3. Ask me before splitting an issue into more than 4 slices.

Write the Targets with [TARGETS.md](TARGETS.md), before any code if none exists yet. Done when every budget has a number and every axis in the relevant domains is either a concrete layout or trigger, or marked `n/a: <reason>`.

### 2. Implement, open the PR, wait for CI

- **Issue or task:** start the implementer with the Agent tool: `model: "opus"`, `run_in_background: false`, prompt = IMPLEMENTER.md + the issue + Targets + config. Keep its agent ID; CI failures go back to it with SendMessage.
- **Working tree:** follow IMPLEMENTER.md yourself on the existing changes, including tests for every Targets row.
- **Open PR:** skip to the CI wait below.

Then run `wait-checks.sh <n>` in the background and wait for its notification. It exits 0 when every check on the head commit has finished, and 2 on a timeout; after a timeout, run it once more, then report the pending checks and stop. A failed check: read it with `gh run view <run-id> --job <job-id> --log-failed`. If the cause is in the code, it goes to the implementer and the wait repeats. If the cause is outside the code (runner, network, download), report the failed step and re-run only on my yes.

Done when CI is green and you hold the PR URL, head SHA and a Targets table where every row has a measured result or a test that fails when the target is missed. A row without one goes back to the implementer.

### 3. Merge

Merge when `wait-checks.sh` shows every check `pass` or `skipping`. Confirm with `gh pr checks <n>` right before merging. If the branch is behind or conflicts, rebase onto the default branch, push, and wait for CI again.

```sh
gh pr merge <n> --squash --delete-branch
```

Then check out the local default branch and make it match origin. With `--no-merge`, stop here and report.

Something found along the way that is out of scope goes in the PR body under "Not done" and in your report. Open a GitHub issue only when a real user in normal use will hit it, you confirmed the failure, its effect matters (wrong data, a security hole, a broken flow), and no open issue covers it; if unsure, put it in the report and let me decide.

## Stop and ask me

- The implementer is blocked or wants to change scope.
- A check fails outside the code (step 2).

## Done

Report: the PR link and merge commit; the result of each check; what you ran to verify it; and the "Not done" list. If you stop before the merge, report the blocker and the next step that needs me.
