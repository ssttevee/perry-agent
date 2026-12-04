# WI-147: Thread links across workspaces: server and tools

- Status: in-progress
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
