# WI-151: read_thread reads and searches all sessions of the own workspace

- Status: in-progress
- Wave: 48
- Depends on: 146, 147
- Path: `crates/perry-server` (the readable set and the checks of `read_thread`, `api/linked_read.rs`, `RunnerRequest::ReadableThreads`), `crates/perry-runner` (the read checks of the thread routes), `docker/runner/pi/perry/threads.ts` (the tool text), `docs/design.md` section 9.2.3
- Branch: `ssttevee/own-workspace-read`

## Goal

Implement section 9.6 of `docs/design-v9.md`. Today the own-workspace reads and searches of `read_thread` are limited to the readable set (the parent chain, the children, the linked threads), while a linked workspace is read and searched in full (WI-146). The user decided that `read_thread` reads and searches every session of the own workspace that the user can view.

## Scope

1. The read of an own-workspace session: allowed when the user of section 9.3 (the user of the last prompt of the asking session) has the `View` right in the workspace. The readable set no longer limits it. Archived sessions stay readable as before.
2. The search of the own workspace: all sessions that are not archived, with the same rules as a linked workspace (section 9.2). With `thread`, it searches that one thread, also when it is archived.
3. List mode of `read_thread` (no `thread`, no `query`): keep its answer, but say in the tool text that the model can read any session of the workspace by its id, and that the search finds sessions.
4. Keep `RunnerRequest::ReadableThreads` working for an old runner (wire compatible). Remove the runner-side refusal of a thread outside the set only where the server now decides.
5. Tests: a session with no relation to the asking session can be read and found; a user without `View` (for example after a member is removed) gets 403; archived sessions; the list mode text.
6. Docs: `docs/design.md` section 9.2.3 (the readable set is replaced for reads) and the log in `docs/design-v9.md` section 9.6.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.

## Log
