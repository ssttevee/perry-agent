# WI-046: Chats (sessions without a project)

- Status: in-progress
- Wave: 12
- Depends on: WI-044
- Path: `crates/perry-runner`, `crates/perry-protocol`, `crates/perry-server`, `crates/perry-client-core`, `ui/perry-ui`, `ui/fixture`
- Branch: ssttevee/add-unassigned-chat-sessions

## Goal

Let a user start a session that has no project. See `docs/design-v3.md` section 4.

## Scope

- Migration `0007`: `sessions.project_id` nullable with the `writable_schema` method of `0004`; a test with prompts, marks, schedule runs and delegates in the old schema, then `PRAGMA foreign_key_check` and `integrity_check`.
- Protocol: `Session.project_id: Option<ProjectId>`; the create body for chats.
- Runner: the chat directory `/ws/chats/<slug>/` (make, keep on archive, remove on delete).
- Server: `POST /workspaces/{ws}/sessions` with the same idempotency and `prompt_error` rules as the project create (this item owns the create endpoints); all code that reads `project_id` handles none (rights from `sessions.workspace_id`, lists, files API, terminals, scheduler, delegates of a chat). Delete of a chat deletes its children first, then the directory.
- Client core and the UI fixture.
- UI: "No project (chat)" in the draft project picker, the chat card in the sidebar, the "Chats" row of the project filter, the Files tab without "Changes" for a chat.
- Docs: `docs/design.md` sections 5, 11 and 14, and the protocol README.

## Acceptance criteria

- Server tests: create a chat, idempotent create, rights, list, archive keeps the directory, delete removes it, files and terminal on a chat, a delegate of a chat.
- Migration test with data from before.
- GPUI tests: start a chat from the draft, the card, the filter row.
- Root and `ui/` pass fmt, clippy and tests.

## Log
