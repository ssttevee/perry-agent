# WI-147: Thread links across workspaces: server and tools

- Status: done
- Wave: 48
- Depends on: 146
- Path: `crates/perry-server` (the link checks of the prompt, new session and new chat routes, `session_links`, `Session.links`, the readable set), `crates/perry-protocol` (the optional fields), `crates/perry-runner/src/links.rs`, `docker/runner/pi/perry/links.ts` and `threads.ts`, `docs/design.md` section 9.2.3
- Branch: `ssttevee/cross-workspace-thread-links`

## Goal

Implement sections 10.1 to 10.3 of `docs/design-v9.md`: a prompt can link a thread of a linked workspace, the model gets the link message with the workspace named, and `read_thread` reads that thread through the cross-workspace read of WI-146.

## Scope

1. The checks of section 10.1 in all routes that take `links`, with the error `not_linked`.
2. `Session.links` and `perry_thread_links` get `workspace_id` and `workspace_name` for a target in another workspace (optional fields, wire compatible).
3. The readable set adds linked targets in other workspaces while the workspaces are linked (section 10.3). `read_thread` with such a target uses the WI-146 path. The rights of section 9.3 apply.
4. The link message text for the model names the workspace (`links.ts`).
5. Tests: a link to a thread in a linked workspace; no link between the workspaces (400 `not_linked`); no `View` right (404); a removed workspace link (the target becomes unreadable, the row stays); an archived workspace; the fields in `Session.links` and in the context; the read of the target.
6. Docs: `docs/design.md` section 9.2.3 and decisions in `docs/design-v9.md` section 10.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.
- On the live server, a Perry prompt links a Fabrum thread, and the agent reads it.

## Log

- Done: `check_links` takes a target in a linked workspace (400 `not_linked` without a link or with an archived workspace; the `View` right is checked first, 404). `ThreadInfo` has the optional fields `workspace_id` and `workspace_name`. `Session.links` and `perry_thread_links` set them for a target in another workspace. `links.ts` names the workspace and keeps the `read_thread` hint. The prompt, new session and new chat routes all use `check_links`.
- Done: tests in `crates/perry-server/tests/linked_read.rs` (link and read, the two other routes, no link, no `View` right, removed workspace link, archived workspace, archived target, user of the last prompt), a wire test, a `links.ts` test, and the `not_linked` code in the old test of `links.rs`. Docs: `docs/design.md` section 9.2.3 and `docs/design-v9.md` section 10.5.
- Decision: `ReadableThreads` does not list targets in other workspaces. The WI-146 read path decides each read, so a removed link or an archived workspace stops the read and the row stays.
- Review (Codex, `gpt-6.1-terra`, high): the workspace read in `begin_delivery` ran after the link rows were written. Fixed: it runs before. Not changed: `Session.links` shows the title of a target to every viewer of the session (see the open decision in `docs/design-v9.md` section 10.5). A second short review found that the doc text claimed "no new leak". The view shows current values and the transcript shows old values. The doc text is corrected.
- Checks: `scripts/check-all.sh` passed on macOS (this Mac). Linux and Windows were not run, as the task said (no `run_on`). The live test (Perry prompt links a Fabrum thread) was not run: no live server here.

### Orchestrator checks after the merge

- `main` at `417c3cba` (WI-145 to WI-148 and WI-151 merged): `scripts/check-all.sh` on Linux (11 steps) and Windows (10 steps) ok. macOS ok on the branch.

## Follow-ups

- Run the live acceptance test: a Perry prompt links a Fabrum thread and the agent reads it.
- Run `scripts/check-all.sh` on Linux and Windows.
- Decide if `Session.links` must hide the title of a target for a user without `View` in the other workspace (needs the viewer in the session view).
- List mode of `read_thread` does not show linked targets of other workspaces.
