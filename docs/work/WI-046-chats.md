# WI-046: Chats (sessions without a project)

- Status: done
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

### Plan (codex gpt-6.1-terra, effort high)

The planner gave this plan. I checked its audit against the code and did the remaining audit myself (`grep project_id` in `crates` and `ui`).

- A chat is a normal session with `project_id = null`. Rights come from `sessions.workspace_id`. The runner owns the directory.
- Wire: `POST /workspaces/{ws}/sessions` with the fields of the project create; runner requests `chat_dir` (`create`, `remove`) that take a validated slug, never a path. Both are idempotent.
- Server: allocate the directory first, insert the row, start pi, send the first steps with the `prompt_error` rules. Roll back the row and the directory on a failed start. Delete: children in the runner, then the directory, then the rows; a failure keeps the row for a retry. A delegate never removes the shared directory.
- Steps: (1) migration 0007 and the database types, (2) protocol, (3) runner, (4) server, (5) client core, (6) UI and fixture, (7) docs.
- Risks: a leaked directory on a create race, the delete of a delegate that shares the directory, and an authorization path that still looks for a project.
- Change to the plan: the directory slug is a random slug (`s-xxxxxxxx`, as for worktrees), not the session ID. The server reads the slug back from `cwd` at delete time.

Audit of `project_id` (all sites):

- Database: `NewSession` (new `workspace_id`, `project_id: Option`), `create_session`, `create_delegate_session` (inherits), `set_session_schedule_run`, `update_schedule_run` (both read the session project for `check_run_matches`), `Session` row. Worktrees, schedules and projects keep a required or own project.
- API: `mapping::session`, `create` (shared with the new `create_chat`), `replay`, archive (worktree only), restore (a worktree session always has a project), delete. All other session endpoints (files, terminals, delegates, marks, prompts, worktree-status, ws topics) use `session_access`, which reads `sessions.workspace_id`. They needed no change.
- Scheduler: needs a project already (`launcher.rs`), no change.
- Client core: no read of `project_id` in the sources.
- UI: mailbox rows and filter, `Snapshot::locate`, the title bar, the draft (`open_draft_now` read `session.project_id`), the Files tab.

### Review (codex gpt-6.1-terra, effort high)

- High, fixed: the slug had 32 random bits, so two chats could share a directory. The slug is now `c-` and 32 hex digits (128 random bits).
- High, fixed: delete ignored runner errors and listed only live children. Now `delete_chat_dir` lists live and archived children, stops each (and the chat) in the runner, and stops the delete on any error except `unknown_session` and `not_running`. The row and the directory stay, so a retry works. A test covers it.
- Not changed: the migration does not check in SQL that the replace took effect. The migration test checks the stored schema text, and inserts a chat row on four pooled connections, so a no-op replace fails the test. The text is the one of migration 0001.

### Done

- Migration `0007`, `Session.project_id: Option<ProjectId>`, `CreateChatRequest`, `POST /workspaces/{ws}/sessions`, runner request `chat_dir`, chat directories `/ws/chats/<slug>/` (made on create, kept on archive, removed on delete after the children), client core `create_chat`, fixture route.
- UI: "No project (chat)" in the draft list (no mode and no base branch for a chat), the chat card (icon and "Chat"), the "Chats" row and badge of the project filter, the Files tab without "Changes", the draft of an open chat starts a chat.
- Tests: migration test with old data (prompts, marks, schedule runs, delegates, `foreign_key_check`, `integrity_check`, four pooled connections), 10 API tests (`tests/chats.rs`), runner and wire tests, client core, GPUI tests (draft, card, filter row, Files tab).
- `scripts/check-all.sh` and `ui/web/build-web.sh release`: see the last line of this log.

### Not done

- The migration test `migrations_0003_and_0004_keep_existing_data` lists versions `1..7`. WI-049 (0009) and WI-047 (0008) must extend that list when they merge.
- The reserved filter ID `chats_id()` shares the stored `ProjectFilterSetting` with project IDs. A separate setting would be cleaner if the filter grows more entry kinds.
- The Lucide `message-circle` path is the classic one; compare with lucide-static v1.83.0 if a pixel-exact icon is needed.
- No Chrome check of the UI (the orchestrator does that after the merge).

## Follow-ups

- Chats in the "Recent" or search views show the label "Chat"; a title from the first prompt is not made (a chat has no title until the user sets one).
- WI-047: side chats of a chat share its directory; the delete order of `delete_chat_dir` already lists children (live and archived).

