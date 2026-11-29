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

### Pi facts (checked with pi 1.7.0 in `perry-runner:dev`, a mock OpenAI-compatible model, offline)

- `get_fork_messages` returns `{messages: [{entryId, text}]}` for the user messages of the active branch. `fork {entryId}` answers `{text, cancelled: false}`. An assistant entry id or an unknown id gives `success: false`, error `Invalid entry ID for forking`. A cancel by an extension gives `{cancelled: true}` with no `text` (from the pi docs; no extension was tried).
- `fork` makes a NEW session in the same process. The new file is `<dir>/<timestamp>_<new uuid>.jsonl`. The pi session id is new: it is not the id of `--session-id`. The header has `parentSession` = the file that the process had open. `get_state` then gives the new `sessionFile` and `sessionId`.
- The new file holds the entries up to the parent of the chosen user message (the chosen message is not in it). The entry ids and `parentId` values are the same as in the source. `messageCount` of the state goes down.
- Short comparison of the two starts:
  - `--fork <parent file> --session-id <id>`, then `fork`: this makes an intermediate full copy of the parent (`<ts>_<id>.jsonl`) that stays on disk and is not used. `parentSession` of the result points to this copy.
  - `--session <parent file>`, then `fork`: no copy. The parent file is byte-equal after the fork (md5 checked). `parentSession` is the parent file. The new process is already the process of the new session.
- Fork from the first user message: the new file does not exist on disk until the first assistant message (pi writes it late). `get_state` still gives its path. `--session <that path>` of a missing file starts an empty session at that path (checked), so a restart before the first prompt does not fail.
- Decision: use the direct path (`--session <parent file>` in the runner, then `fork {entryId}`), not the two-step `--fork` path and not a separate short process. The same long process is the process of the new session. No file is left over. The runner reads the new file with `get_state` and reports it.
- Limits: the Perry session id cannot be the pi session id of a fork (pi makes the id). A retry that finds no stored file forks again and leaves an unused small file. A restart after the fork resumes with the stored `pi_session_file`.

### Plan (codex gpt-6.1-terra, high, role design)

- Commits: (1) protocol: a new runner request `fork_session` (an old runner answers `unsupported`, so the server gives 501 `runner_outdated`) and the REST types; (2) runner: handler with `--session <parent file>`, then `fork {entryId}`, then `get_state`; stop and clean up on a cancel, an invalid entry or a bad state; (3) server: migration `0012` (`sessions.forked_from`), route, new module; (4) client core: keep the entry id on user messages; store call that returns the session and the text; (5) ui: ids in `Row::User`, two buttons in `hover_row`, fixture endpoint, GPUI tests; (6) docs.
- Server rules: `UseSessions` right. Take the parent lock, read the row again, refuse an archived parent. Keep the lock through the source choice and the runner call. Take the new session lock after it. No DB transaction across runner calls. The new session is top-level (no `parent_session_id`, no child count change).
- Failure: stop the new process, remove the new row, the new worktree or chat directory and the worktree record. Never touch the parent resources. Remove the forked file when its path is known.
- The text is sent in the HTTP response only (not stored). A lost response loses the text; the user can fork again.
- Risk: pi picks the new session id, so a retry cannot find an earlier forked file by the Perry id.

## Follow-ups
