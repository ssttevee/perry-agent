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

### 7.1 How a tool item adds an action (WI-158)

WI-158 made the core. The core has one door: `RunnerRequest::AgentAction {session_id, tool, action, args}`. The server code is in `crates/perry-server/src/api/agent_actions/`. Each tool item (WI-159, WI-160, WI-161) owns one file in it and does not touch the other files.

| Item | Tool | File to change |
|---|---|---|
| WI-159 | `perry_session` | `agent_actions/session.rs` |
| WI-160 | `perry_config` | `agent_actions/config.rs` |
| WI-161 | `perry_schedule` | `agent_actions/schedule.rs` |

Each file has a struct `Tool` with two functions of the trait `AgentTool`. The stub of WI-158 answers `unsupported` for each call. Replace the body of both functions.

- `plan(ctx, action, args) -> ApiResult<Plan>`: check the arguments and the target, and change nothing. Return a `Plan` with these fields.
  - `target`: a short safe name (an id, a path or a secret name). It goes to the record. Never put a secret value or the raw arguments in it.
  - `title` and `message`: the text of the dialog for the user. It says what changes. For a config file, give the path and a short diff. For a secret, give the name only.
  - `data`: what `plan` resolved (ids, the state that it saw). `execute` gets it back.
- `execute(ctx, action, args, plan) -> ApiResult<Value>`: do the action. Call the same function that the REST route calls, so the checks of the route apply. Do not copy the route code. Use `ctx.user` (an `AuthenticatedUser`) and `ctx.st` for the checks of the route, for example `ctx.st.session_access(&ctx.user, ...)`. The answer is the JSON that the tool gives to the model.

What the core does for you, before `plan` and `execute`:

1. It checks that the session is in the workspace of the runner.
2. It finds the user (section 3). A shared session without a person gives an error.
3. It finds the row of the level table. A call with no row is refused.
4. It refuses the level `no` and a missing right. It writes the record `refused`.
5. It asks the user in the app for the level `confirm`, waits at most 10 minutes, and checks all again after the answer.
6. It writes the record `started` before `execute` and `done` or `failed` after it. A read (`writes: false`) has no record.

`execute` must check its own target again. The core does not know the target. If the target changed since `plan` (for example a config file has other content), `execute` must fail with a conflict, so the action does what the user saw.

Do not do these steps again in a tool. Do not add a way to skip them (an argument, a flag). A tool cannot change its own level.

The level table is `agent_actions/levels.rs`. WI-158 filled it with all the rows of section 4.1, in three blocks (`SESSION`, `CONFIG`, `SCHEDULE`). So a tool item usually does not change the table. A tool item changes the table only in its own block, for one of these reasons:

- A row has the wrong right (`right`). Use the right of the REST route that the action calls.
- An action that the design names is missing. Add a row with the level that this document gives. A new level is a decision of the user.
- A row has `writes: true` for an action that changes nothing, or the other way.

The key of a row is `tool` and `action`. For `perry_config`, the key is `<scope>.<area>.<action>`, for example `workspace.env.set`. The extension joins the three fields with dots and gives `tool: "perry_config"` and this `action` to the runner route. The test `each_row_has_the_level_that_the_user_decided` in `levels.rs` has the table of section 4.1 once more. A row that you add needs a line there.

The runner route is `POST /agent-actions` with the body `{tool, action, args?}`. The session is the session of the token. The answer is `{result}`, or an error with one of these codes: `forbidden` (403), `denied` (403, the user said no), `confirm_timeout` (408), `cancelled` (409, the session ended), `not_found`, `conflict`, `invalid_input`, `unsupported` (501). The route waits at most 11 minutes. The `fetch` of the extension must wait as long (no 30 second limit). Each tool text must tell the model that a `confirm` action can take minutes.

Tests: the tool item writes its tests in `agent_actions/` next to its file or in `crates/perry-server/tests/`. The core tests (`agent_actions/tests.rs`) use the test tool `perry_test`, which exists only in a test build. A tool test calls `AppState::handle` with `RunnerRequest::AgentAction`, as the runner does. For a confirmation, a test finds the dialog with `agent_confirms.open_ids` (test build) and answers it with `POST /sessions/{s}/ui-response`.

### 7.2 Decisions of the implementation (WI-158)

User (section 3): `acting_user` in `agent_actions/mod.rs`.

- A private session (or a private root) gives `created_by` of the root. A shared session gives `Db::last_prompt_user`. The system user does not count. No person gives 403 and no row in the record, because `agent_actions.user_id` is not null.
- A child (a delegate or a side chat) uses the user of its root session. The prompt of a delegate names the owner of the parent (`created_by`), not the person who steered the parent. So the prompts of a child do not name the right person.
- The user must still see the session (`visible_to`), have `View` in the workspace and have the right of the row. An instance admin has all rights, as for the REST routes. The workspace must not be archived for a change.
- A new `AuthMethod::Agent` marks the `AuthenticatedUser` that the core builds for the REST code of the tools.

Levels: one `const` table in `levels.rs`, with a row for each action of section 4.1 and section 6, a `shared` and a `private` level, the right, and `writes`. The instance rows (`instance.*`) have `no` in a shared session. In a private session, a read is `free` and a change is `confirm`. The right is `EditGlobalConfig` (admin). A read of a workspace config area has the right `ManageWorkspaceConfig`. This is stricter than `View`, because the files can hold private text. WI-160 can correct a right if its REST route allows more. Section 4.1 does not name the instance read actions. The table makes them `free` in a private session and `no` in a shared one. This follows the rule for the instance rows.

Confirmation (section 5): `agent_actions/confirm.rs`.

- The server makes the id `perry-confirm-<uuid v7>`, keeps a waiter with the user and a one-shot channel, adds the request to the hub (marked as a server request) and sends `ui_request` with `method: "confirm"`, `title` and `message`. The session goes to `waiting_ui`.
- `POST /sessions/{s}/ui-response` asks `Confirmations::answer` before it looks at the runner. The check of the user and the claim are one step under one lock. A wrong user gets 403 and the request stays open. A second answer gets 409 `ui_not_pending`. An id with the prefix never goes to the runner. A `value` answer to a server request gives 400. Only `confirmed` and `cancelled` count. `confirmed: true` is yes. All other answers are no.
- The wait ends with `Allow`, `Deny`, `Timeout` or `Cancelled`. Only `Allow` runs the action. A session that ends its turn (`idle`, `stopped`, `error`), a lost process and a lost runner connection cancel the wait. A dropped call (the task ends) removes the dialog too. A restart of the server loses the waiters, so no call of the old process runs.
- The status event of the runner does not end a server dialog. `drop_pending_ui` leaves the server requests. While a server dialog is open, a `running` event of the runner becomes `waiting_ui`. The session goes back to `running` when no dialog of pi or of the server is open.
- After the answer, the core checks all again: the session, the user (it must be the same user), the level and the right. A change in the wait can refuse the action. Each confirmation has its own id and its own time limit.

Record (section 4.2): migration `0158_agent_actions.sql`, `db/agent_actions.rs`. The columns are as in section 4.2, with the indexes `(workspace_id, created_at)` and `(session_id, created_at)`. There are no foreign keys, so a row stays when a session is deleted. The `result` is `started`, `done`, `failed`, `refused`, `denied`, `timeout` or `cancelled`. A change adds the row `started` before `execute`. If the write fails, nothing changes (the call fails). After `execute`, the row gets `done` or `failed`. A row `started` that stays shows a crash. A refusal, a deny, a timeout and a cancel add one row with the target of the plan (`-` for a refusal before the plan). A read adds no row. A call with an unknown action adds no row (it has no level). `confirmed_by` is the user who said yes. The target never holds a secret value or the raw arguments.

Runner and protocol: `RunnerRequest::AgentAction` and `RunnerResponse::AgentActionResult` (additive). The loopback route `POST /agent-actions` takes `{tool, action, args?}` and refuses other fields (for example `session_id` and `confirmed`). It waits at most 11 minutes for the server. An old server cannot decode the request and does not answer.

Not done: no tool action (WI-159 to WI-161), no page for the record, no extension code. The extension must not cut the call at 30 seconds (section 7.1).

Review of WI-158 (Codex, focus on bypasses). Fixed:

- A free action is checked again right before the change. If the level became stricter in the meantime (a private session became shared), the call fails with a conflict and the agent can call again.
- A cancel (end of the turn, loss of the runner connection) that comes after an `Allow` and before the change still wins.

Known limits, for a follow-up:

- The user of a shared session is the user of the last prompt in the database (section 3). A prompt that waits in the queue of a running turn counts at once. So a person with more rights can change the user of a turn that another person started. The fix needs the runner to say which prompt the running turn works for. A confirmation shows the dialog to the new user, but a `free` action does not ask. The risk is for the `free` actions of shared sessions only, and the rights of the user still apply.
- `restore_status` reads `waiting_ui` and then writes `running`. A runner event in between can set another status, and the write replaces it. The window is a few milliseconds, and the next runner event corrects the status.
- The core does not check the target of a confirmed plan (section 7.1). Each tool must do it.

### 7.3 Decisions of the implementation (WI-159)

`perry_session`: `agent_actions/session.rs`. The extension part is `docker/runner/pi/perry/session-tool.ts`. The level table did not change.

Actions: each action calls the function of the REST route with `ctx.user`, so the checks of the route apply. The functions are `sessions::list`, `get`, `create`, `create_chat`, `set_model`, `update`, `abort` and `delete`, `pi_parity::compact`, `fork::fork` and `children::create_side_chat`. Each action takes only the keys that it names. An unknown key gives `invalid_input`.

- `session`: the target. Without it, the target is the own session. The target must be in the workspace of the calling session.
- A shared session cannot reach a private session, also not one of its own user (`Session::open_to_session`). The answer is `not_found`. A list for a shared session leaves private sessions out. The tool never gives `hidden_private`. A list gives a short record for each session. `get` gives the full record.
- `create`: with `project`, a session in the project (`mode` is `worktree` by default). Without it, a chat. The new session gets `private` from the calling session. The tool gives no `client_request_id` and no attachments to `create`.
- `update`: `title`, `archived` (only `true`), and `provider` with `model_id` (and `thinking`). A thinking level needs a model, because the route `set_model` sets both. The routes are separate: the model comes first and the title and the archive after it. If a later step fails, the error says that the model change is done. The tool cannot undo it.
- `fork` and `side_chat`: the new session takes `private` from its target. So a private session cannot use them on a shared target (`invalid_input`). The route reads the privacy under its own lock, and the owner can make the target shared at the same time without that lock. The tool cannot take the lock (it is not reentrant). So the tool checks the new session after the route. It archives a shared result of a private caller and fails. A prompt of a side chat can be sent before this check.
- `delete`: the route needs an archived session, so the tool archives it first. The dialog says this. The tool never sets `force`. A session cannot delete itself or one of its parents (`invalid_input`).
- `abort`, `compact` and `update` of the own session are allowed. They can end or change the running turn.
- `plan` stores the identity of the target (id, workspace, privacy, owner). `execute` finds the target again and fails with a conflict when it differs. The revision is not part of it, because a running session changes it all the time.

Extension: the `fetch` waits 11 minutes. The tool text lists the actions, says that `delete` needs a confirmation in a shared session and that this can take minutes. The errors `denied`, `confirm_timeout` and `cancelled` give a text that says "nothing changed".

Tests: `agent_actions/session_tests.rs` (own harness, so the shared test file stays as it is) and `session-tool.test.mjs`. Two shared test files changed by one line each: `tests.rs` (the stub test no longer lists `perry_session`) and the tool lists of `index.test.mjs` and `side-chat.test.mjs`.

Review (Codex, `gpt-6.1-terra`): two findings, both fixed as above (the check after a fork or a side chat, and the error text of a partial update).

Known limits, for a follow-up:

- The check of the privacy of a fork and a side chat must be in the route, under its lock. Then the window is closed.
- An `update` that changes the model and the title is not atomic.
- Not tested with a real pi: `compact`, `set_model` and `abort` of the own session while its tool call runs.

### 7.4 Decisions of the implementation (WI-160, `perry_config`)

Code: `agent_actions/config.rs` (tests in `config/tests.rs`) and the extension part `docker/runner/pi/perry/config-tool.ts`. Each action calls the handler of its REST route with the user of the call, so the checks of the route apply. The code does not copy a route.

Actions: the key is `<scope>.<area>.<action>`. The areas and actions are as in section 6. The arguments are typed and unknown fields are refused. A parse error has a fixed text, because the text of a serde error can show a value, and the value can be a secret.

- `files`: `list` (paths, revisions, sizes), `read` (`path`), `write` (`path`, `content`), `delete` (`path`).
- `pi_settings`: `schema` (a short list of the keys that have an effect, or the full schema of one `key`), `get` (the redacted values, or one `key`), `set` (`key`, `value`; `null` removes the key). `set` checks the key against the pi schema. It refuses a key that Perry hides or forces and a key with a sensitive name. It checks the JSON type of the value. It writes `settings.json` with sorted keys, as pi does. The instance schema uses the runner of the own workspace.
- `providers`: a provider is an entry of `models.json` of the layer, and the key is the secret `provider.<id>` of the same layer. `list` (without keys), `set` (`id`, `provider`, `api_key` optional), `delete` (`id`), `discover` (`base_url`, `api_key` optional). The providers that discover their models (`perry-providers.json`, WI-141) are the area `discovery_providers` (WI-162, below).
- `discovery_providers` (WI-162): `list`, `set` (`id`, `provider`, `api_key` optional), `delete` (`id`), `refresh` (`id`), in the scopes `workspace` and `instance`. Its own area, not a `kind` argument of `providers`, because the file, the entry format and `refresh` differ, and the calls of `providers` stay the same. `plan_entry_set`, `plan_entry_delete` and their `run_` functions are the one code for both files (`models.json` and `perry-providers.json`). They write with the same REST handlers as the settings page (the config file route with `If-Match`, the secret route). Rules:
  - An entry has no key: `key` is absent or `"none"`, `baseUrl` is a valid http or https URL with no user name, no password, no query and no fragment (a key can hide in any query name; the path is shown, so a key must not be in it), and the types of `name`, `api`, `include`, `exclude`, `defaults`, `overrides` and `headers` are checked. The key goes to the secret `provider.<id>`, as for `providers`.
  - An id is in `models.json` or in `perry-providers.json` of the same layer, not in both (the page checks this too). Both `set` actions refuse a clash. The other layer is not checked, because a workspace entry can replace an instance entry by design.
  - `set` and `delete` keep the revision of the file, the revision of the other file (set only) and the `updated_at` of the key in `Plan.data`. `execute` checks them all before the first write. A change gives `conflict`. The file write and the key write are not one transaction: the limit of `providers` (below) applies.
  - `refresh` needs a provider that is in the file (else `not_found`). It calls the handler of `GET /workspaces/{ws}/models`. The short pi process of that route loads the Perry extension, which reads the key in the container and fetches the models again. The server never reads the key, and the key is not in the answer. The answer has the models of this provider. The extension can give its last good list when the endpoint fails, so the answer does not prove a live fetch. A running session keeps its old list until it restarts. For the instance scope the list is the one of the workspace of the session. The dialog has the id and the host only.
  - The dialog of `set` shows the id, the base URL, the key secret name and a short diff of the file. The target is `<scope>:discovery_provider:<id>`.
  - `perry-providers.json` is a key file now: `files.read`, the dialogs and `list` hide `key`, `apiKey`, key headers, URLs with credentials and each `baseUrl` with a query or a fragment, a file that is not valid JSON is not shown, and a write of invalid JSON is refused.
  - Levels: as the `providers` rows. `list` is free. `set`, `delete` and `refresh` are `confirm` in a shared session and free in a private one. The instance rows are `no` in a shared session and `confirm` in a private session (`list` is free).
  - Review of WI-162 (Codex, focus on key leaks). Fixed: a `baseUrl` with a query name that Perry does not know (for example `sig`) showed in the dialog, `files.read` and `list` (now no query and no fragment, and a hand-written one is hidden); two sets of one id in the two areas at the same time could both pass the collision check (one lock for the sets of this tool). Not a defect: the report said that `delete` can remove the key of an entry of the other area. It cannot, because the entry must be in the file (`not_found`), and a test checks it. Not fixed, for a follow-up: a writer that is not this tool (the settings page) can still write the other file in the window between the check and the write. A conditional write over two files needs the database layer.
- `env`: `get`, `set` (`name`, `value`), `unset` (`name`). A workspace `unset` writes an unset row, so it hides an instance variable. An instance `unset` removes the row. The dialog names the variable and the size of the value. It does not show the value, because a value can hold a key.
- `secrets`: `list` (names), `set`, `delete`. A value is never read.
- `projects` (workspace only): `list`, `branches`, `add` (a git URL is required), `update`, `archive`, `delete`. The route `DELETE` archives the project, so `delete` does that, and the dialog says that the files stay. A project is found by id or slug in the own workspace.
- `links` (workspace only): `list`, `create` (`workspace` is an id or slug), `remove`. `plan` checks the rights for both workspaces before the question.

Rights (section 7.2, checked against the routes). Changed rows of the `CONFIG` block: `workspace.files.list`, `workspace.files.read`, `workspace.pi_settings.schema` and `workspace.providers.list` now have `View`, because their REST routes need only `View`. `workspace.links.remove` now has `View`, because the route needs `ManageMembers` in one of the two workspaces, and the route checks it (and `plan` checks it before the question). All other rows were right. A change of providers with a key also needs `ManageSecrets` (workspace). `plan` checks it, so an editor gets `forbidden` and not a half change. `providers.delete` removes the key only if the user has this right. `providers.discover` has `writes: true` although it changes no setting: it reaches hosts that the container can reach, so it asks and it has a record.

Dialog and record:

- A file change shows `<Scope> file: <path> (new file | change | delete)` and a short diff: two lines of context, at most 40 lines and 3000 bytes, lines cut at 160 characters on a character border, and a note when the diff is cut. The diff is a prefix and suffix trim, not a full diff.
- The keys are hidden in the dialog, in `files.read` and in `providers.list`: the sensitive names of `settings.json`, an `apiKey` that is not `"none"`, the headers that can hold a key, and each URL with a user name, a password or a key in the query. A read of such a file that was hidden has `redacted: true` and a note not to write it back. A file of these two names that is not valid JSON is not shown (Codex review). A write of invalid JSON to these two names is refused. Other files show as they are, because the user must see what an agent writes.
- A provider entry cannot hold a key: `apiKey` must be absent or `"none"`, no header can hold a key, and no URL has credentials. The key goes in `api_key` to the secret.
- The `target` of the record is a path, a name or a host (`workspace:AGENTS.md`, `instance:env:NAME`, `workspace:provider:<id>`, `discover:<scheme>://<host>[:port]`). The dialog of `discover` has the host only.
- A secret value is only in `args`. It is not in `Plan`, a dialog, a record, an error, a result or a log. Tests check each of these.

Target checks (`execute` after the question):

- Files: `write` sends `If-Match: <revision>` (or `If-None-Match: *` for a new file) to the route, which checks it in the write. `pi_settings.set` and the providers do the same with the revision of `settings.json` or `models.json`. `delete` takes the layer lock, compares the revision and calls the route (the route does not take this lock).
- Env: the revision of the list. The route gives 409, and the tool answers `conflict`.
- Secrets: the `updated_at` of the secret (or its absence). Providers: the revision of `models.json` and the `updated_at` of the key, both checked before the first write.
- Projects: a snapshot (id, name, default branch, archived). Links: the ids of the link and of its two workspaces.
- A failed condition is `conflict`. The agent reads the target again and calls again.

The extension waits with `node:http` and its own timer of 11 minutes and 15 seconds. The `fetch` of Node stops after 5 minutes without headers, and the server can wait 10 minutes for the user. The extension sends only the known fields (no session, no confirmation flag). The tool text lists the actions, says which ones need a confirmation (shared session: all changes except projects `add`, `update` and `archive`; private session: only instance changes), says that a confirmation can take minutes, and says that a secret value in the chat or in the call stays in the transcript. The test files `index.test.mjs` and `side-chat.test.mjs` list the tools of a session, so they have the new name.

Review of WI-160 (Codex, focus on secret leaks and target checks). Fixed: a `files.read` of `models.json` or `settings.json` showed stored keys; a URL with credentials in a provider entry; invalid JSON that skipped the redaction of a dialog. Not fixed, for a follow-up (they need conditional operations in the database layer or in the routes, which this item may not change):

- A secret `set` or `delete` reads the metadata and then calls the route, which writes without a condition. A writer in this window wins or is overwritten. The `updated_at` is a time stamp, not a unique revision. A conditional write (by a revision) in `put_secret` and `delete_secret` would close this.
- A provider `set` or `delete` writes the file and then the secret. If the second write fails, the file has changed. The error says so and names the secret to fix. A transaction over both would close this.
- A file `delete` is conditional only against the writers that take the layer lock. The route `DELETE` has no revision. Another delete and a new write between the check and the delete are possible. A conditional delete by revision in the database layer would close this.
- A project (`update`, `archive`, `delete`) and a link (`remove`) have a short window between the snapshot check and the route. A conditional update by the snapshot would close this.
- The size of a pi setting value is checked by the JSON type only, not by the full schema.
- The order of the keys of `models.json` is sorted after a change made by the tool. The content stays.

WI-168 adds the areas `ssh_keys` and `dotfiles` (design-v11 section 5). The code is in the same files (`config.rs`, the `CONFIG` block of `levels.rs`, `config-tool.ts`).

- `ssh_keys`: `list`, `generate` (`name`), `delete` (`name`). The scopes are `workspace`, `instance` and `user`. The level is the scope, so there is no `level` argument. Each action calls the handler of its REST route (`list_*`, `generate_*`, `delete_*`) with the user of the call. There is no `import` row and no `passphrase` or private key argument: the argument parser refuses them with a fixed text. A generated key has no passphrase. The answer, the dialog and the record have the public data only (name, type, fingerprint, public key). The target of the record is `<scope>:ssh_key:<name>`.
- Levels of `ssh_keys`: as the `secrets` rows. The workspace rows have the right `ManageSecrets` (also for `list`, which is stricter than the route). A change is `confirm` in a shared session and free in a private one. The instance rows are `no` in a shared session and `confirm` for a change in a private session. The `user` rows (`user.ssh_keys.*`) are `no` in a shared session and free in a private session. The user is the owner of the session, and the key belongs to this user. The right is `View`. The test of the rules of the table knows the new scope: it allows `user.` rows only for `ssh_keys` and only with `no` in a shared session.
- The `user` scope has a second lock. The core refuses the shared level. `plan` and `execute` also refuse when `ctx.session.private` is false. The REST handler uses `ctx.user`, which is the owner of the private root session (section 7.2), so a call can never reach the keys of another user. A shared child of a private root has the level `shared` and gets `no`.
- Conflict checks of `ssh_keys`: `generate` refuses an existing name in `plan` (Perry never replaces a key) and checks it again in `execute`. `delete` keeps the fingerprint and the `updated_at` of the key in `Plan.data`. `execute` compares them and answers `conflict` if the key is another key. The delete route has no condition, so a key that was replaced between this check and the delete is still possible (as for the secrets).
- `dotfiles`: `list`, `read` (`path`), `write` (`path`, `content`), `delete` (`path`), in the scopes `workspace` and `instance`. They call the handlers of WI-166. The rights are `ManageDotfiles` (workspace, for reads too, as the route) and the instance admin. The levels are as for `files`: a workspace change is `confirm` in a shared session and free in a private one. The instance rows are `no` in a shared session and `confirm` in a private one (`list` and `read` are free). The tool has no `unset` argument: an entry that hides an instance file stays a follow-up.
- A `write` sends `If-Match: <revision>` (or `If-None-Match: *` for a new file) to the route. A failed condition is `conflict`. A path that differs from a stored path only in case is refused in `plan` (the storage ignores case, so the route would fail), and the text names the stored spelling. A `delete` takes the revision in `plan`, compares it in `execute` and calls the route with the stored spelling. The route has no condition and takes the dotfile lock itself, so the tool cannot make the check and the delete one step. This is a short window, and it is a follow-up (a conditional delete in the database layer).
- Hiding of keys and tokens. The tool never shows the content of a dotfile that can hold a token or a key. A file is hidden when its path matches (without case): a base name in a list (`.npmrc`, `.yarnrc`, `.netrc`, `_netrc`, `.git-credentials`, `.pypirc`, `.pgpass`, `credentials`, `hosts.yml` and similar), a folder in a list (`.aws`, `.gnupg`, `.kube`, `.docker`, `.config/gh`, `.config/gcloud`, `.pip`, `.m2`, and others), a key suffix (`.pem`, `.key`, `.p12`, `.pfx`), or a file in `.ssh/` except `config`, `known_hosts`, `authorized_keys` and `*.pub`. A folder of the list counts at any depth. A file is also hidden, at any path, when its content has a private key block or a word that shows a credential (`token`, `password`, `secret`, `authorization`, `bearer`, `api_key` and similar). This is a safe guess: it can hide a file that has no credential. A hidden file has no diff: the dialog shows the sizes of the old and the new content. `read` gives `redacted: true`, the size and a note, and no content. The `list` has paths, revisions and sizes. It never has a content, also not in `inherited` and `effective`. For all other files the tool masks the user part of each URL (`scheme://user:pass@host` becomes `scheme://<redacted>@host`) in the dialog and in `read`, and `read` then has `redacted: true`. A `write` whose content has the text `<redacted>` is refused, so that a hidden value is not written back by mistake.
- Limits. The hiding is by path and by two content rules. A credential that has none of the words (for example a long random value after a name that Perry does not know) is shown in a `read` and in a dialog, because Perry cannot find all formats. A read of a dotfile in a shared session puts the shown text in the transcript, which all members of the session can read, although the route is for owners only. The user of the call must have `ManageDotfiles`, but the other members do not. This is a known limit. The extension drops the fields that are not in its list, so a `passphrase` or `private_key` field of a model call never reaches the server.

Review of WI-168 (Codex, focus on key and token leaks). Fixed: a secret folder (`.aws`, `.config/gh`, `.ssh`) was matched only at the start of the path, so `backup/.aws/...` was shown (now at any depth); a credential in an ordinary file (`extraheader = Authorization: Bearer ...` in `.gitconfig`) passed the URL filter (now the credential words hide the file). No leak of a private key or a passphrase was found in the SSH key paths.

### 7.5 Decisions of the implementation (WI-161)

`perry_schedule`: `agent_actions/schedule.rs`, with the tests in `schedule_tests.rs`. The extension part is `docker/runner/pi/perry/schedule-tool.ts`. The level table did not change. The rights of the rows match the REST routes: `View` for `list`, `get` and `runs`, and `ManageSchedules` for the other four. All seven actions are `free` in both kinds of session.

Actions: each action calls the function of the REST route with `ctx.user` (`schedules::list`, `get`, `create`, `update`, `delete`, `run_now` and `runs`), so the checks of the route apply. Each action takes only the keys that it names. An unknown key gives `invalid_input`.

- `schedule`: the target of `get`, `update`, `delete`, `run` and `runs`. It is required. A session has no default schedule.
- `create`: `name`, `project`, `cron`, `timezone` and `prompt` are required. `worktree_mode` is `fresh_worktree`, `overlap` and `catch_up` are `skip`, and `enabled` is `true` by default. The tool names the project `project`, as `perry_session` does. `project_id` is not an argument.
- `update`: the same fields, all optional, and at least one. `null` clears `model` and `branch`. The other fields (also `project`) refuse `null`. The extension sends each `null` of an `update`, so the server can refuse it. A refused field does not pass without a sign.
- `delete` gives `{deleted: <id>}`. `run` gives the run. It follows the `overlap` rule of the route: with `skip` or `queue`, a run that is not finished gives a conflict.

Privacy:

- The tool sets `private` from the calling session. The argument list has no `private` key, so the model cannot choose it. A private session makes a private schedule, and its runs are private sessions of the owner (WI-156).
- A shared session never reaches a private schedule, also not one of its own user. A target gives `not_found`. A list leaves private schedules out. A private session reaches the shared schedules of the workspace and the private schedules of its owner.
- The target must be in the workspace of the calling session.

Plan and execute: `plan` stores the identity of the target (id, workspace, privacy, owner) and the revision (`edit_revision`). `execute` finds the target again and fails with a conflict when the identity differs. `update` sends the revision of the plan as `If-Match`, so the SQL update of the route refuses an edit that came in between. The route has no revision test for `delete` and `run`. The identity check is all that the tool can add.

Extension: the `fetch` waits 11 minutes. The tool text lists the actions, the project rule and the privacy rule. It says that all actions run at once, and that a confirmation (if a later version needs one) can take minutes.

Tests: `schedule_tests.rs` (own harness, as WI-159) and `schedule-tool.test.mjs`. Shared files that changed by one line each: `index.ts`, `index.test.mjs`, `side-chat.test.mjs` and `tests.rs` (the stub test no longer lists `perry_schedule`).

Review (Codex, `gpt-6.1-terra`): no bypass. Two minor findings, both fixed: the extension dropped a `null` of `project` in an update, and the plan checks had no test.

Known limits, for a follow-up:

- `delete` and `run` have no revision precondition in the route. A change between the check and the call is possible.
- The tool does not limit the length of `name` and `prompt`, as the route does not. Only the text of a dialog is short.
- A run that fails to start leaves a failed run record (route behaviour).
- A private schedule of a user who left cannot be removed by an owner of the workspace (see WI-156).
