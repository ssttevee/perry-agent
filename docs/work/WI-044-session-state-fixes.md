# WI-044: Session state fixes

- Status: in-progress
- Wave: 11
- Depends on: —
- Path: `crates/perry-runner`, `crates/perry-git`, `crates/perry-protocol`, `crates/perry-server`, `crates/perry-client-core`, `ui/perry-ui`, `ui/fixture`
- Branch: ssttevee/session-state-fixes

## Goal

Fix the bugs 5, 7 and 8 of `docs/design-v3.md` section 2, and do the sessions row of section 7.

## Scope

- Bug 7: a session made from the draft (create with a prompt) does not show as working until a second prompt. Likely cause: `create_session` in client core upserts the session from the HTTP answer after the call, and a newer `session_updated` (status `running`) can come first. Add `sessions.rev` (a counter that the server raises at each row change; migration `0006`), `Session.rev`, and keep the newest `rev` in client core for all upserts (answers, events, lists, cache). Check the subscribe order and the `last_prompt_at`/`activity_rev` of the first prompt too. Tests: a create answer that comes after the `running` event (it must not win), a fast run that completes before the answer, and a reconnect. This item does not change the create endpoints otherwise (WI-046 owns them).
- Bug 8: keep the pi queue of a session across a client reload. Pi sends `queue_update {steering, followUp}` with the complete queue at each change (`docs/json.md` of pi 1.7.0); `get_state` has only `pendingMessageCount`. The runner keeps the last `queue_update` of each session (the event also stays in the event stream, so a resync replays it) and returns it with the entries (`EntriesResponse.queue`). The client shows it after a reload, and later `queue_update` events replace it. After a runner restart the pi process and its queue are gone; the queue is then empty. Tests: enqueue, delivery (the queue gets shorter), clear on abort, reload, reconnect.
- Bug 5: restore of an archived worktree session makes the worktree again, then pi resumes the session file in the same `cwd`.
  - If the branch still exists: `git worktree add <path> <branch>`.
  - If the archive deleted the branch (it had no commits that the base lacks): make the branch again at the base commit that the session started from. New rows keep that commit (`worktrees.base_commit`, migration `0006`, set at create time).
  - Rows from before this change have no base commit: make the branch at the current tip of the base branch, and the answer says so (`restored_from: "base_tip"`); the UI shows a note.
  - Errors: the path exists (409 `worktree_path_exists`), the base branch is gone (409 `base_missing`), runner failure (the usual codes). A lock for each session serializes restores. `removed_at` and `archived_at` change only after the worktree exists, so a retry is safe.
- `SessionMarks` version: a counter that the server raises at each change; the client ignores an event or a load answer with an older version than it has (WI-030 follow-up).
- Worktree status in the top bar: ahead and behind counts against the base branch and the number of changed files. Runner `fs` op `status` or a git op; REST `GET /sessions/{s}/worktree-status`; the client asks again after the same tool events that reload the Files tab.
- Docs: `docs/design.md` sections 9, 11 and 14, and the protocol README.

## Acceptance criteria

- A test that fails before the bug 7 fix and passes after it.
- Runner and server tests for the queue kept across a reload, and for restore with a kept branch and with a deleted branch.
- Client core tests for the marks version.
- A server or runner test for the worktree status, and a GPUI test for the top bar.
- Root and `ui/` pass fmt, clippy and tests.

## Log
### Plan (codex/gpt-6.1-terra, high)
1. Bug 7 first. Migration `0006`: `sessions.rev`, `worktrees.base_commit`, `session_marks.version`. `Session.rev` with a serde default. Client core `upsert_session` and `set_sessions` keep the row with the higher `rev`. An equal or missing `rev` does not replace a row. A list must not delete a row that a newer event added. Tests: `running` event before the create answer, a run that ends before the answer, stale list, reconnect.
2. Bug 8. The runner keeps the last `queue_update` with its `seq` in the event buffer (same lock). It takes the snapshot with the `epoch` and `last_seq` before `get_entries`. Protocol: optional queue in the runner `rpc_result` and in `EntriesResponse`. Client core installs the snapshot at the watermark, and later events replace it. Tests: enqueue, delivery, abort, reload, reconnect, event across the entries answer.
3. `SessionMarks.version`: the server raises it in the same transaction as the write. The client accepts only a higher version.
4. Bug 5. The runner returns the base commit at worktree creation. The server stores it. A restore runs under a per-session lock: add the worktree at the kept branch, or make the branch at `base_commit` (old rows: base tip, `restored_from: "base_tip"`). `removed_at` and `archived_at` change only after the worktree exists. Errors: `worktree_path_exists`, `base_missing`.
5. Worktree status: `GET /sessions/{s}/worktree-status` from the existing `GitOp::Status`. Client refresh after the Files tab events. Top bar counts and a GPUI test.
6. Docs and log.
- Risks (from the plan): an `AFTER` trigger is not visible in `RETURNING`, so I bump `rev` in each `UPDATE` statement and not with a trigger. A failure between git and the database commit needs a safe retry. Mixed versions need serde defaults.
