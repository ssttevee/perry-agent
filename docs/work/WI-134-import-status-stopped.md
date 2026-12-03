# WI-134: An imported session does not start

- Status: in-progress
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
