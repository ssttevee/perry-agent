# WI-046: Chats (sessions without a project)

- Status: todo
- Wave: 11
- Depends on: —
- Path: `crates/perry-runner`, `crates/perry-protocol`, `crates/perry-server`, `crates/perry-client-core`, `ui/perry-ui`, `ui/fixture`
- Branch:

## Goal

Let a user start a session that has no project. See `docs/design-v3.md` section 4.

## Scope

- Migration `0007`: `sessions.project_id` nullable (keep the data; follow the WI-035 note about SQLite migrations in a transaction).
- Protocol: `Session.project_id: Option<ProjectId>`; the create body for chats.
- Runner: the chat directory `/ws/chats/<slug>/` (make, keep on archive, remove on delete).
- Server: `POST /workspaces/{ws}/sessions` with the same idempotency and `prompt_error` rules as the project create; all code that reads `project_id` handles none (rights, lists, files API, terminals, scheduler, delegates of a chat).
- Client core and the UI fixture.
- UI: "No project (chat)" in the draft project picker, the chat card in the sidebar, the "Chats" row of the project filter, the Files tab without "Changes" for a chat.
- Docs: `docs/design.md` sections 5, 11 and 14, and the protocol README.

## Acceptance criteria

- Server tests: create a chat, idempotent create, rights, list, archive keeps the directory, delete removes it, files and terminal on a chat, a delegate of a chat.
- Migration test with data from before.
- GPUI tests: start a chat from the draft, the card, the filter row.
- Root and `ui/` pass fmt, clippy and tests.

## Log
