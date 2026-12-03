# WI-134: An imported session does not start

- Status: done
- Wave: 44
- Depends on: 129
- Path: `crates/perry-server/src/db/sessions.rs`, `crates/perry-server/src/api/imports.rs`, the fake runner of the route tests, `docs/import-format.md`
- Branch: `ssttevee/import-status-stopped`

## Goal

The first live import (2026-12-03) made a session with the status `idle`. No pi process runs for it, and the runner does not know it. `ensure_started` (`api/sessions.rs`) starts pi only for `stopped` and `error`. So `GET /sessions/{s}/entries` gives 502 `runner_error` with `unknown_session`, and the first prompt fails the same way. The route tests did not find this, because the fake runner answers for any session.

## Scope

1. Give an imported session the status `stopped` (archived or not). A session with a file and no pi process is `stopped` everywhere else in Perry. Check the delegates, side chats and forks of an import too.
2. Check all code that reads the status of an imported session (for example `child_count`, the sidebar, the continue logic and `interrupted_at`). An imported session must not get a continue prompt or an "interrupted" mark.
3. Make the fake runner of the route tests refuse a session that it did not start or install, like the real runner (`unknown_session`). Add a test: import a thread, then read its entries and send a prompt. Both start pi with the installed file.
4. Update `docs/import-format.md` (section 6: the status of an imported session) and the log of WI-129 if it states `idle`.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.
- With the fake runner, a read of the entries of an imported session starts it with the installed file.

## Log

### What I did

- `create_imported_session` stores the status `stopped` for each import (root, delegate, side chat, fork; archived or not). `archived_at` is independent of the status.
- I checked the readers of the status. `ensure_started` starts a `stopped` session with its stored file and sets `idle`. `claim_continue` needs `interrupted_at`, and an import has none, so an imported session gets no continue prompt and no interrupted mark. `child_count` follows the parent and the archive state, not the status.
- The `FakeRunner` has a new strict mode (`set_strict_sessions`). In this mode `rpc`, `rpc_marked` and `resync` refuse a session that `start_session` did not start (`unknown_session`). A successful stop removes the session. The mode is off by default, so other tests do not change. The harness of `tests/imports.rs` turns it on.
- New tests: a read of the entries and a prompt, each after an import. Each test checks that `StartSession` gets the installed file, that the row has no interruption and cannot claim a continue, and that the status is `idle` after the start. One test checks the strict fake itself.
- I updated `docs/import-format.md` (section 6), the log of WI-129, the module comment of `imports.rs` and `docs/research/t3-import.md`.

### What I did not do

- I did not change the UI. An imported child shows `stopped` in the sidebar and the child list, like each other stopped child.
- I did not run Linux and Windows. The orchestrator does this after the merge.
- No migration was needed. Rows of an earlier import that have the status `idle` stay as they are.

### Decisions

- The strict mode is opt-in, because many tests insert rows with a status and no runner session.
- On this Mac, the ui steps need `ghostty` from GitHub. The global git config rewrites the URL to SSH, which needs a hardware key. I ran the script with `GIT_CONFIG_GLOBAL=/dev/null` to use HTTPS. All steps passed.
- Codex review: 2 findings fixed (`resync` strictness, stop that fails kept the session started) and 1 fixed (old `idle` text in `imports.rs` and the research note).

### Orchestrator checks after the merge

- Merge commit with WI-134 and WI-135 together.
- `scripts/check-all.sh` on Linux (a dev executor): all 10 steps ok.
- `scripts/check-all.sh` on Windows: all 9 steps ok.
- `scripts/check-all.sh` on macOS: all 9 steps ok.

## Follow-ups

- Rows of imports before this change keep `idle` and have no pi process. A one-time repair (set `stopped` where `imported_from` is set and no pi process runs) can be a later item.
