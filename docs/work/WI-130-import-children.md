# WI-130: Child threads in the session import

- Status: in-progress
- Wave: 43
- Depends on: 129
- Path: `crates/perry-server/src/api/`, `crates/perry-runner/`
- Branch: `ssttevee/import-children`

## Goal

Item I3 of `docs/research/t3-import.md` section 9.2. The import also makes the child threads of a bundle: delegates, side chats and forks, with the links of the Perry thread tree (`parent_session_id`, `delegate_key`, `fork_entry_id`, `forked_from`). Deeper trees are flattened to depth 1, and the title holds the old parent (research section 9, decision 3).

## Log

## Follow-ups
