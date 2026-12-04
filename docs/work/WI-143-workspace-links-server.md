# WI-143: Workspace links: server, runner and tools

- Status: done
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

### What was done

- Merged `main` (WI-144). The REST types and `WorkspaceMessageDetails` are those of `perry-protocol/src/workspace_links.rs`; my own copies are gone. The link id is a `String`. The event is `ServerMsg::WorkspaceLinksChanged`, sent to both workspaces (no `workspace_updated`). `details.sent_by` is `{id, name}` and `details.from_title` is "Untitled" for a sender without a title.
- Migration `0143_workspace_links.sql` (two tables, additive) and `db/workspace_links.rs`: sorted pair, list, find, delete, the sessions list, the last prompt user, and `reserve_workspace_message` (one `BEGIN IMMEDIATE` transaction for the check and the record).
- Routes in `api/workspace_links.rs`: `GET`, `POST` and `DELETE` of `/workspaces/{ws}/links`, with the rights and the errors of the design. A change sends `workspace_links_changed` to both workspaces.
- `RunnerRequest::LinkedSessions` and `RunnerRequest::MessageSession` (and the responses `linked_sessions` and `message_delivered`) with the handlers, the checks in the order of section 5, the user rule, the rate limit, the lock order of `send_system_prompt`, `ensure_started` for a stopped target, and the record in `workspace_messages`.
- Runner: the loopback routes `GET /workspaces/linked-sessions`, `POST /workspaces/message` (the body has no sender field) and `GET /context/workspace-message`, and the slots in `workspace_messages.rs`.
- Extension: `workspaces.ts` with the two tools and the command `perry-workspace-message`, registered in `index.ts`.
- Tests: 15 server tests (`tests/workspace_links.rs`), 1 websocket test (`tests/api.rs`), 5 db tests, 2 wire tests, 4 runner tests (`tests/workspaces.rs`), 5 runner unit tests, 11 extension tests. The two migration version lists got `143`.
- Docs: `docs/design.md` (section 9.3.1 and the API list) and `docs/design-v9.md` (how the message reaches pi, and section 5.1 with the decisions).

### Decisions and changes of the design

- Delivery: pi has no RPC command for a custom message, and `before_agent_start` does not run for a follow-up or a steer. The server sends a prompt `/perry-workspace-message <id>` with the key `perry_workspace_message`. The extension command makes the custom message with `pi.sendMessage` (`deliverAs` steer or followUp). Design-v9 section 5 now says this. This path is tested up to the extension (fake loopback, fake `pi`). It was not run against a real pi: check it with a live test.
- A failed send removes the record of the message. See design-v9 section 5.1.
- Review of Codex (gpt-6.1-terra, high), four findings:
  - Link removal or workspace archive during the send (high): not fixed. The window is the time of the runner call. The sender workspace and the link are read again under the target locks, which makes the window small. A shared lock needs a change in the archive code; see the follow-ups.
  - Sender workspace was not read again (medium): fixed.
  - Deferred SQLite transaction in the rate limit (medium): fixed with `BEGIN IMMEDIATE`.
  - A failed read of the message in the extension command was silent (medium): the command now tries three times and then throws, so pi shows an extension error. The server cannot know it (it got the answer of pi before). See the follow-ups.
- Not done: no live test with a real pi, no client code (WI-144), no audit view of `workspace_messages`.

### Checks

- `scripts/check-all.sh` on macOS: see the last commit of this item for the result.

### Orchestrator checks after the merge

- WI-143 and WI-144 together (merge commit `a8966ed6`): `scripts/check-all.sh` on Linux (11 steps) and Windows (10 steps) ok; macOS ok on the branch (the same code).
- Deployed as `0.0.2-dev.14`: the server and both workspace containers run it; `GET /workspaces/{ws}/links` answers 200.
- Open: the live test with two workspaces (a message both ways, a running target, a stopped target).

## Follow-ups

- Live test with a real pi (`PERRY_PI_BIN`): a message to an idle, a running (follow-up and steer) and a stopped target must give one `perry-workspace-message` custom message and no extra user message.
- Close the race of link removal and workspace archive with a send in flight: one shared lock (or a counter) for the delivery, `DELETE .../links/{id}` and the archive of a workspace.
- Acknowledge the delivery: the extension command could report to the runner that `pi.sendMessage` ran, and the server could then release the record of a message that pi did not get.
- An old target runner shows `/perry-workspace-message <id>` as a plain prompt. A check of the runner version before the send would stop this.
- A view of `workspace_messages` for an audit.

