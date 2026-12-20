# Implementer brief

Paste the whole brief. Fill `{issue}`, `{targets}` and `{config}`.

## Common

You implement `{issue}` in this repository. Project config:

{config}

- Branch from the up-to-date default branch as `<type>/<issue>-<slug>`. For a CI failure, stay on the PR branch.
- Commit with Conventional Commits, one purpose per commit, staging explicit paths. Set work aside with WIP commits; the git stash stack is shared.
- Load the language skill named in the config before writing code.
- Run heavy commands with the config's polite prefix, and benchmarks under its lock.
- The coordinator merges. You never merge, open issues, or touch other PRs.
- **Stay small.** Keep this PR at about 800 changed lines or fewer, tests included. If it heads past 1,200, stop and return a proposed split for the coordinator.
- **Use other tools' own output** (JSON parsed as JSON, the tool's own resolution, the real API) instead of reimplementing their parsers or rules: config files, escaping, install roots, desktop portals, package managers. When you can't get that output, don't predict it. Take the conservative fixed behaviour and say so in the PR body; for example, always confirm an overwrite, or pass an explicit root.
- **Transient UI state** (prompt, pending dialog, drag or resize gesture, open editor, hover, animated layout) has one owner with explicit begin and end. Add a table-driven `transient_state_matrix` test. For each state, apply every trigger: key command, paste, wheel on both axes, window resize, focus loss, click on a cell, header, chrome or outside, sheet switch or delete, undo/redo, document replace, two inputs in one frame. Then continue the gesture (move, wheel, release, Return). Assert that the state ended or was reconciled and that no data changed, on the **first** frame after the trigger.
- **User files** are written only through the project's single safe-write path, never with a plain write or truncate. If it doesn't exist yet, make it the first thing you build: stage in the target's directory, keep the owner, mode, ACLs and xattrs, fsync the file and the directory, then rename. Resolve symlinks; fail on a dangling one. Compare files by device and inode, not path. Never replace an existing file without the user's confirmation. Tests: existing destination, symlink to the source, hard link to the source, dangling link.
- **Provenance:** never treat equal text or equal paths as proof of origin (clipboard contents, overwrite consent, IDs). Carry an ownership token or a generation.

## First pass

Targets:

{targets}

1. Put the Targets in the PR body. Turn every budget × layout and every trigger into a test or bench that fails when the target is missed.
2. Design for the worst case now. For performance, choose a structure with a stated bound (worst case or amortized, whichever the Targets say) and write the bound in the PR body. For state, enforce each invariant at one **choke point** every input path passes through, so an unlisted trigger is still covered.
3. **Design-note gate.** If a Target states a bound, or a budget covers 100k or more items, stop before coding and return a design note:
   - the structure;
   - the worst-case cost of each operation, including maintenance, eviction, reclamation, threshold crossings and cache misses;
   - the memory bound, including capacity, freed nodes and retained history;
   - for each cost, the layout that maximizes it, with a predicted time on that layout.

   Heuristics (top-k, buckets, thresholds, bounding boxes, estimates) may prune work but can't carry a correctness or budget guarantee. Code after the coordinator approves.
4. Make the tests **bite**: for each core invariant, plant a bug in a scratch copy and confirm a test fails. Report which test caught which plant.
5. Run the full check, push, write the body with the `pr` skill, and open the PR with `Closes #<issue>`. The coordinator watches CI and sends you any failures.

Final reply: PR URL, head SHA, the bound, a Targets table (row, measured result or test name, pass/miss), the bites, and any scope left out with the reason.
