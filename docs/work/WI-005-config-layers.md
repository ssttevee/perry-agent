# WI-005: Config layer generator

- Status: in-progress
- Wave: 1
- Depends on: WI-001
- Path: `crates/perry-layers`
- Branch: ssttevee/config-layer-generator

## Goal

Build the generated pi agent dir from the global and workspace layers (design section 10). Verify how pi reads the layers.

## Scope

- Input: two in-memory file sets (global, workspace) of `(relative path, bytes)`, plus secrets for `auth.json`.
- Output: a plan of files to write under `/ws/.agent`, `/ws/.config/global`, `/ws/.config/workspace` and `/ws/AGENTS.md`, and a function that applies the plan to a directory. Keep files that Perry does not own (for example `trust.json`, `sessions/`).
- `settings.json` merge: deep merge for objects, workspace scalar wins, resource arrays (`extensions`, `skills`, `prompts`, `themes`, `packages`) are the union of both layers with absolute paths. Set `defaultProjectTrust: "always"`.
- Single-file items (`models.json`, `SYSTEM.md`, `APPEND_SYSTEM.md`): workspace wins, else global.
- Verification task: install pi into a local temp prefix (`npm install --prefix <tmp> @earendil-works/pi-coding-agent`). Find out from the pi source or a real run:
  1. where the AGENTS.md parent walk stops,
  2. the order in which pi joins context files,
  3. how project `.agents/skills` and `.pi/` act in a git worktree.
  Write the results in the `## Log` section. Change the generator if the results need it.

## Out of scope

- The API to edit layers (WI-018).

## Acceptance criteria

- Unit tests for the merge rules and the apply step on a temp dir.
- The log answers the three verification questions with evidence (file and line of the pi source, or command output).

## Log

## Follow-ups
