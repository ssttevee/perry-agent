# WI-151: read_thread reads and searches all sessions of the own workspace

- Status: done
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

- Server (`api/linked_read.rs`): `ReadLinkedThread` accepts a session of the own workspace (no link and no archive check; `View` of the user of the last prompt, then the rate limit). The own search uses `workspace_files` like a linked workspace, without the asking session. `named_thread` accepts any own session. `thread.relation` is `workspace` for an own session.
- Runner: no code change. It already sends an id outside its list to the server. Only comments changed. `ReadableThreads` is unchanged (list mode, old runners).
- Tool text (`threads.ts`) and its test: list mode says that any session can be read by id and that search finds sessions.
- Docs: `docs/design.md` section 9.2.3 and `docs/design-v9.md` sections 9.5 and 9.6.
- Tests: three new server tests (own search, unrelated and archived read, user without `View`), one changed test, one changed node test. `scripts/check-all.sh` passed on macOS. I did not run Linux or Windows (the task said not to use other machines).
- Codex plan: used, except one point. Codex said that the runner must send reads of related threads to the server too. I did not do this (see the open decision in section 9.6).
- Codex review: two low findings (stale text in section 9.5 and a comment in `threads.ts`). Both fixed.

### Orchestrator checks after the merge

- `main` at `417c3cba` (WI-145 to WI-148 and WI-151 merged): `scripts/check-all.sh` on Linux (11 steps) and Windows (10 steps) ok. macOS ok on the branch.

## Follow-ups

- Open decision: a related thread of the own workspace is read live by the runner without a new `View` check. To close it, the runner must send every read to the server and lose the live read of a running thread.
- Linux and Windows runs of `scripts/check-all.sh` are open.
