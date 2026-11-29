# WI-064: Fork from a message

- Status: in-progress
- Wave: 17
- Depends on: WI-060, WI-061
- Path: `crates/perry-runner`, `crates/perry-protocol`, `crates/perry-server`, `crates/perry-client-core`, `ui/perry-ui`, `ui/fixture`
- Branch: ssttevee/fork-from-message

## Goal

Let users fork a session from a user message, and edit and resend a message in a new session. See `docs/design-v4.md` section 7.4.

## Scope

- pi forks only from a user message on the active branch; an extension can cancel (`cancelled: true`); the answer has no file path (use `get_state`). First check the pi 1.7.0 `fork` RPC (shape, the new session file, the returned text) in the image with an offline pi. Write the result in the log and pick the two-step or the short-process path.
- `POST /sessions/{s}/fork {entry_id}` → a new top-level session in the same project (worktree from the parent worktree HEAD commit, or a new chat directory). Migration `0011` if a column is needed (for example `forked_from`).
- Runner start mode for a fork from an entry; the new session file is reported as for a side chat.
- UI: "Fork from here" and "Edit and resend" in the user message hover row. "Edit and resend" opens the new session with the text in the prompt box. A note that uncommitted changes do not go with a worktree fork.

## Acceptance criteria

- Runner tests with the fake pi. Server API tests (rights, worktree base, chat). GPUI tests for both actions.
- A check on the local stack with `strata`.
- Root and `ui/` pass fmt, clippy and tests.

## Log

## Follow-ups
