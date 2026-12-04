# WI-143: Workspace links: server, runner and tools

- Status: in-progress
- Wave: 47
- Depends on: –
- Path: `crates/perry-server` (migration `0143_workspace_links.sql`, the db code, `api/` routes, the runner request handlers), `crates/perry-protocol` (`RunnerRequest`, REST types), `crates/perry-runner` (loopback routes), `docker/runner/pi/perry/workspaces.ts` and `index.ts`, `docs/design.md`
- Branch: `ssttevee/workspace-links-server`

## Goal

Implement sections 2 to 5 and 7 of `docs/design-v9.md`: two workspaces can be linked (both ways, until removed), and a session in one workspace can list the sessions of the linked workspaces and send a message to one of them.

## Scope

1. Migration `0143_workspace_links.sql` and the db functions (section 2).
2. The routes of section 3, with the rights and the errors. An event so that open clients update.
3. `RunnerRequest::LinkedSessions` and `RunnerRequest::MessageSession` (protocol), the server handlers (section 5: the checks in order, the user, the rate limit, the delivery as a prompt with the `perry-workspace-message` custom message, `ensure_started` for a stopped target, the record in `workspace_messages`).
4. Runner loopback routes for the extension, with the sender session from the token of the pi process (look at how `ReadableThreads` and the delegate routes do it).
5. The extension part `workspaces.ts` with `list_linked_sessions` and `message_session` (section 4), registered in `index.ts`, with `.test.mjs` tests (fake loopback server).
6. Tests: the routes and rights, each check of section 5, the rate limit, the delivery to an idle, a running and a stopped target, the text and the details of the message, a removed link, an archived workspace.
7. Docs: `docs/design.md` (a short section that points to `docs/design-v9.md`) and the API list.

## Acceptance criteria

- `scripts/check-all.sh` passes on Linux, macOS and Windows.

## Log
