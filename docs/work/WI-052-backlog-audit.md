# WI-052: Backlog audit

- Status: in-progress
- Wave: 11
- Depends on: —
- Path: `docs/work/README.md`
- Branch: `ssttevee/audit-work-backlog`

## Goal

The backlog in `docs/work/README.md` has entries that later items already did (for example the epochs, `last_seq`, gaps and `remove_session` of WI-024). Check each entry against the code and the work item logs, and keep only real gaps.

## Scope

- For each backlog entry and sub-entry: find the code or the work item that did it, or confirm the gap. Mark done entries with the item that did them, or remove them. Keep open entries, with a short note where the plan of iteration 3 covers them (`docs/design-v3.md` section 7).
- Docs only. No code change.

## Acceptance criteria

- Each remaining backlog entry is a real gap; each removed entry names the item or the code that did it (in this item's Log).

## Log
