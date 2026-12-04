# Perry design, iteration 10: private sessions and agent control

Status: plan (2026-12-04). This file adds to `docs/design.md` and `docs/design-v2.md` to `docs/design-v9.md`.

## 1. Goal

The user wants to configure Perry from a session as much as possible, without the settings pages. Today an agent reaches the server only through the tools of the Perry pi extension (`delegate`, `read_thread`, `read_main_session`, `list_runners`, `run_on`, `list_linked_sessions`, `message_session`, `perry_update`). All other settings need the app.

More power for agents has one risk: in a shared session, more than one person prompts the same context, so a person with few rights can steer an agent that acts for a person with more rights. Private sessions remove this risk: only the owner prompts them, so they can act with all the rights of the owner.

### Decisions of the user (2026-12-04)

| Question | Decision |
|---|---|
| Private sessions? | Yes. Only the owner can see and prompt a private session. Its agent has the rights of the owner. |
| What can a shared session change? | A small set without a question (section 4.1). The other workspace settings only after the user confirms a dialog in the app. |
| Instance settings from a private session of an admin? | Yes, each change with a dialog. |
| Messages into a private session? | Only from a private session of the same owner (also from a linked workspace). |
| Tool shape? | Three tools: `perry_session`, `perry_config`, `perry_schedule`. |

## 2. Private sessions

### 2.1 Data

Migration `0156_private_sessions.sql` (additive): `sessions.private INTEGER NOT NULL DEFAULT 0`, and `schedules.private INTEGER NOT NULL DEFAULT 0`. The owner of a session is `sessions.created_by`. An old server ignores the column, so a rollback shows private sessions to all members for the time of the rollback. This is accepted.

### 2.2 Rules

- A person sets `private` when they create a session (top-level session or chat). The default is shared.
- A private session is visible only to its owner: the session lists, `GET /sessions/{s}`, the entries, the files, the terminals, the events on the WebSocket, the marks and all other routes of the session. Another user gets 404, as for a session that does not exist.
- An instance admin who is not the owner cannot open it. The admin can delete it (`DELETE /sessions/{s}` with `?force=true`), for example after a user leaves. The list of an admin shows only a count of the private sessions of other users in each workspace.
- Only the owner can prompt it, answer its dialogs, abort it and change it.
- Children: a delegate, a side chat and a fork of a private session are private and have the same owner. A schedule that a private session creates is private. The runs of a private schedule are private sessions of the owner of the schedule.
- `read_thread`: a shared session cannot read or search a private session (404, and a search skips it). A private session can read and search the private sessions of the same owner, also in a linked workspace.
- `message_session` and thread links: a private session gets a message only from a private session of the same owner. Other senders get 404. `list_linked_sessions` lists a private session only for a private session of the same owner.
- `PATCH /sessions/{s}` `{private: false}` makes a private session shared. Only the owner can do it. The other way is not possible, because a shared context can hold the input of other people. Children follow the change of the parent.
- Limit: this is privacy in the API and the app, not isolation. The sessions of a workspace share one container, so a shell in a shared session can read the files of a private session. The docs say this.

### 2.3 Clients

- The new session dialog and the new chat action have a "Private" switch.
- A private session shows a lock icon in the sidebar and in the header.
- The session menu has "Make shared" with a warning.

### 2.4 Decisions of the implementation (WI-156)

Wire (all additive, `serde(default)`): `Session.private` (omitted when false), `Schedule.private`, `CreateSessionRequest.private`, `CreateChatRequest.private`, `CreateScheduleRequest.private`, `UpdateSessionRequest.private` (`Option<bool>`), and `SessionList {items, hidden_private}` for `GET /workspaces/{ws}/sessions` (the JSON of `List` plus `hidden_private`, omitted when 0). An old client ignores the fields and sees a private session as a shared one only when it is the owner.

The rule is in two functions of the database model (`db/models.rs`):

- `Session::visible_to(user_id)`: shared, or the user is `created_by`. It is used for users.
- `Session::open_to_session(source)`: shared, or the source is private with the same `created_by`. It is used for agents (a session that acts on another session).

Users:

- `AppState::session_access` applies `visible_to` after the workspace check. It gives 404 `session not found`, the same answer as for a missing session. The rule runs before the check of the workspace right, so a user without the right (for example a viewer who tries a write) gets 404 and not 403, which would show that the session exists. `schedule_access` does the same for a private schedule. All routes of a session already used it, and so do the WebSocket subscriptions and the resync (`authorize_topic`), the terminals (`authorize_view`, `authorize_edit`) and the panel tabs. `session_access_any` skips the rule. Only `DELETE /sessions/{s}` uses it.
- Lists: `SessionFilter.viewer` and `ScheduleFilter.viewer` add `private = 0 OR created_by = viewer` to the SQL, so the limit applies after the filter. A list for a user always sets it. Code of the server itself (recovery, cleanup, the scheduler) leaves it empty and sees all rows. The lists of children and delegates, and the title check of a fork, set it too.
- Admin: `hidden_private` counts the private sessions of other users that match the query of the list (`Db::count_hidden_private`). The admin gets no id, title or time. `DELETE /sessions/{s}?force=true` by an admin who is not the owner archives the session first (the normal clean-up of an archive: stop, terminals, worktree), and then deletes it. Without `force`, or by a user who is not an admin, the answer is 404. The `force` flag has no effect on a session that the caller can see.
- Events: `AppState::publish_for_session` sends to all subscribers for a shared session and with `Hub::publish_to_user` (the owner only) for a private one. `session_updated`, `panel_tabs` and `schedule_run` use it. The other session events (`session_event`, `ui_request`, `ui_resolved`, `gap`, terminal messages) go to the topic of the session or the terminal. A user can subscribe to such a topic only after `session_access`, so the owner is the only possible subscriber of a private session. `session_marks` already goes to one user.
- `PATCH {private: false}`: only the owner reaches it (`session_access`). `Db::make_session_shared` changes the session and its children (`parent_session_id`) in one transaction and raises `rev`. The server sends `session_updated` for each child. A fork and a session that this session started are other top-level sessions: they keep their own state. `{private: true}` on a shared session gives 409 `private_final`. A `private: true` on a private session is accepted and changes nothing.

Children and schedules:

- `create_delegate_session` and `create_side_chat_session` copy `private` from the parent in the same transaction as the insert. A delegate has the owner of the parent. A side chat has the user who made it, and only the owner can reach the parent, so this is the owner. A fork takes `private` from its source. A new session from `message_session` takes it from the sender (the user is the user of the last prompt of the sender, which is the owner of a private session). An imported session is always shared.
- `schedules.private` is set at the create. The routes of a private schedule (`schedule_access`, the list, the runs) give 404 to every user but its owner. The scheduler gives `private` of the schedule to `create_session_core`, and `created_by` is already the owner of the schedule. The `schedule_run` event of a private schedule goes only to its owner. The `perry_schedule` tool (a later item) must send `private: true` from a private session.

Agents:

- `read_thread` read (`read_linked_thread`) and `named_thread` (search of one thread, and the file reads of a thread) answer 404 `thread not found` when `open_to_session` is false. A broad search leaves the session out of the files that it sends to the runner (`list_linked_sessions` filters in SQL with `private_owner`). The file read of a project (`project`) reads the main checkout, which is not a session, so the rule does not apply to it.
- `message_session` with `session` gives 404 `target session not found`. `deliver` checks `visible_to(user)` again before it prompts. `list_linked_sessions` lists the private sessions of the owner for a private asking session only.
- Thread links: `check_links` gets the privacy of the session that links. A private target needs a private source (400 `private_link` for the owner who tries it from a shared session; 404 for any other user). `readable_threads` and `links_view` leave out a private target for a shared session, so a session that became shared does not show the title of an old private link.
- A private session can send a message to a shared session of a linked workspace. This is the choice of its owner and agent: the message names the title and the id of the sender.

Not done and limits:

- The attachments of a workspace are not tied to a session. The id of an attachment is the only way to use it. Nobody gets this id from a private session.
- A workspace owner cannot delete or change a private schedule of another user. The same holds for a user who left the workspace: an admin must remove the schedule in the database or the owner must come back. Follow-up.
- Rollback to an old server shows the private sessions to all members for the time of the rollback (section 2.1). Accepted.
- A private session is not isolated in the container (section 2.2).

## 3. The user of an agent action

The user of a tool call:

- A private session: its owner.
- A shared session: the user who sent the last prompt (as `docs/design-v9.md` section 9.3).

The user must have the right of the action (`db/access.rs`, `Action`). The agent never gets more rights than this user.

## 4. What an agent can change

The three tools work in the own workspace only. A linked workspace stays limited to `docs/design-v9.md`.

### 4.1 Levels

| Area | Shared session | Private session |
|---|---|---|
| Own session: title, model, thinking level, compact, fork, side chat, archive | free | free |
| Other sessions of the workspace: list, create in a project or as a chat, title, model, archive, abort | free | free |
| Schedules: list, create, update, run now, runs, delete | free | free |
| Projects: list, add (git URL), branches, default branch, archive | free | free |
| Delete a session or a project | confirm | free |
| Workspace config files (`AGENTS.md`, prompts, skills, extensions, `models.json`), pi settings, provider model discovery | confirm | free |
| Workspace env | confirm | free |
| Workspace secrets: set and delete (never read) | confirm | free |
| Workspace links: list | free | free |
| Workspace links: create and remove | confirm | free |
| Instance config files, instance env, instance secrets (admins) | no | confirm |

- `free`: the tool does it at once.
- `confirm`: the server asks the user of section 3 in the app first (section 5).
- `no`: the tool refuses.

Never available to an agent: members and roles, executor enrollment and revoke, the image and CPU settings of a workspace, recreate, imports, terminals, panel tabs, attachments, marks, and the settings of the app.

A secret value that the user types into the chat stays in the transcript. The tool text tells the model to say this to the user.

### 4.2 Record

Migration `0158_agent_actions.sql`: `agent_actions(id, workspace_id, session_id, user_id, tool, action, target, level, confirmed_by NULL, result, created_at)`. Each change that a tool makes adds a row, also a refused or denied one. A later settings page can show it.

## 5. The confirmation

- The server makes a dialog with the same messages as a pi dialog (`docs/design.md` section on `extension_ui_request`): `ui_request` with the method `confirm`, a title, and a text that says what changes (for a config file: the path and a short diff; for a secret: the name only). The session goes to `waiting_ui`.
- Only the user of section 3 can answer. The answer comes through `POST /sessions/{s}/ui-response`. The server answers it itself; it does not go to the runner.
- The tool call waits for the answer, at most 10 minutes. Deny or no answer: the tool gives an error that says so, and nothing changes.
- The confirmation is in the server, not in the extension. So a call that goes around the extension (for example `curl` to the runner loopback) also needs the confirmation.
- An old client shows the dialog as a normal pi dialog.

## 6. The tools

The tools go through the runner loopback to the server, as the other Perry tools do (`RunnerRequest`). The runner adds the session id. The server finds the user, checks the level, asks for a confirmation if needed, does the action through the same code as the REST route, and writes the record.

- `perry_session {action, session?, ...}`: actions `list`, `get`, `create`, `update` (title, model, thinking level, archived), `compact`, `fork`, `side_chat`, `abort`, `delete`. Without `session`, the action is on the own session.
- `perry_config {scope: "workspace" | "instance", area, action, ...}`: areas `files` (list, read, write, delete), `pi_settings` (schema, get, set), `providers` (list, set, delete, discover; `models.json` and the key secret), `env` (get, set, unset), `secrets` (list names, set, delete), `projects` (list, add, update, archive, delete, branches), `links` (list, create, remove).
- `perry_schedule {action, schedule?, ...}`: `list`, `get`, `create`, `update`, `delete`, `run`, `runs`.

Each tool text lists the actions and says which ones need a confirmation in a shared session.

## 7. Work items

| Item | Content | Depends on |
|---|---|---|
| WI-156 | Private sessions: server (section 2.1, 2.2, the rules for `read_thread`, `message_session`, links, schedules) | – |
| WI-157 | Private sessions: clients (section 2.3) | the API of WI-156 |
| WI-158 | Agent action core: the user (section 3), the levels (4.1), the confirmation (5), the record (4.2), and the runner request | 156 |
| WI-159 | `perry_session` | 158 |
| WI-160 | `perry_config` | 158 |
| WI-161 | `perry_schedule` | 158 |
